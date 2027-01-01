//! Shared grouped chat transcript renderer used by both Agent Conversations and Bots.
//!
//! Follows `ConversationTranscript.vue` and `TranscriptProjection.ts`: tool calls and the
//! thinking between them fold into one "Used …" group (even a single call), a lone thought
//! stays bare, subagents, plan handoffs and `notify_user` requests break out, and quiet
//! memory reads are hidden. User turns Patterm typed for someone else render as compact
//! Patterm rows or left-hand agent messages (`ConversationAgentMessage.vue`).

use std::collections::{HashMap, HashSet};

use patterm_protocol::conversation::{MessageKind, NoticeLevel, Role, Task, TaskStatus};
use patterm_protocol::settings::ConversationBreakout;
use patterm_protocol::tool_family::ToolFamily;
use rune::{
    Align, Color, Cx, El, GrowthSpec, IntersectionSpec, LoopSpec, PillStyle, ScrollSpec, Span,
    SurfaceFit, TextHighlight, TextStyle, col, el, icon, rich, row, spacer, text,
};
use rune_kit::MarkdownStyle;
use rune_kit::diff as kdiff;
use rune_kit::syntax::{self, Paint};

use crate::ds::{self, icons, r};
use crate::motion;
use crate::state::conversation::send_unconfirmed;
use crate::state::images::{MediaItem, MediaStatus};
use crate::state::patterm_tool_view::ToolSection;
use crate::state::types::{AttachmentKind, ChatAttachment, RowSender};
use crate::state::{AppState, ChatRow};
use crate::views::message_text::{self, with_code_copy};

/// Key of the conversation transcript's scroll viewport, for the jump-to-end button and for
/// loading images as they come near it.
pub const TRANSCRIPT_SCROLL: &str = "conv-transcript-scroll";

/// Delivery status of a single transcript row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendDelivery<'a> {
    Sent,
    Pending,
    Failed(&'a str),
    /// Waiting in the agent's own queue, or joining the running turn.
    Queued {
        steering: bool,
        can_edit: bool,
    },
    /// The agent took the prompt, but it left the queue without being read.
    Undelivered {
        files: bool,
        can_resend: bool,
        can_dismiss: bool,
    },
}

/// Borrowed view of one row fed into [`render_grouped`].
pub struct TranscriptItem<'a> {
    pub row: &'a ChatRow,
    pub send: SendDelivery<'a>,
}

/// Caller callbacks & key prefix separating Agent and Bot transcripts.
#[derive(Clone, Copy)]
pub struct TranscriptHooks<'a> {
    /// Tool row IDs are local to the thread whose transcript is being drawn.
    pub native_owner: Option<&'a str>,
    pub copied_key: Option<&'a str>,
    pub media: Option<(&'a AppState, &'a [MediaItem])>,
    /// Window context for interactive surfaces embedded in replies, such as
    /// native Rune figures. Absent in secondary/read-only transcript panes.
    pub cx: Option<&'a Cx<AppState>>,
    pub key_prefix: &'static str,
    /// Kept for callers; Vue shows no extra "Working…" row under a streaming reply.
    pub show_working_dot: bool,
    pub bot_bubbles: bool,
    /// Name the skills and MCP tools in a collapsed group (Appearance › Tool names).
    pub tool_names: bool,
    /// Show what other agents sent (Settings › Conversations › Agent messages).
    pub agent_messages: bool,
    /// Wide tables and media (Appearance › Wide tables and media).
    pub breakout: ConversationBreakout,
    /// The prose column when the caller lays rows out in a wider breakout column. Rows keep
    /// to it, centred; tables and tool images use the whole column.
    pub prose_width: Option<f32>,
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

thread_local! {
    /// The conversation text size of the transcript being built (Appearance › Text size).
    static EM: std::cell::Cell<f32> = const { std::cell::Cell::new(14.0) };
}

/// Sets the transcript's text size while one transcript is built and puts the previous one
/// back afterwards, so no other surface inherits it.
struct EmScope(f32);

impl EmScope {
    fn set(size: f32) -> Self {
        Self(EM.with(|e| e.replace(size)))
    }
}

impl Drop for EmScope {
    fn drop(&mut self) {
        EM.with(|e| e.set(self.0));
    }
}

/// `px` at the 14px default, scaled to the conversation text size as Vue's `em` units are.
fn em(px: f32) -> f32 {
    px * EM.with(std::cell::Cell::get) / 14.0
}

/// `.transcript-tool-text`: 0.93 of the conversation size at line-height 1.5.
fn tool_text() -> TextStyle {
    TextStyle::new(em(13.0), 400.0).lh(em(19.5))
}
fn tool_text_440() -> TextStyle {
    TextStyle::new(em(13.0), 440.0).lh(em(19.5))
}
/// `.tool-row-meta` / `.tool-row-duration`: 0.86em.
fn tool_meta() -> TextStyle {
    TextStyle::new(em(11.2), 400.0).lh(em(16.0))
}
/// `text-xs` rows (notices, footers).
fn xs() -> TextStyle {
    TextStyle::new(12.0, 400.0).lh(16.0)
}
/// User bubble text: the conversation size at `leading-relaxed`.
fn bubble_text() -> TextStyle {
    TextStyle::new(em(14.0), 400.0).lh(em(22.75))
}
/// `.tool-output`: mono 0.93em at line-height 1.65.
fn tool_mono() -> TextStyle {
    TextStyle::new(em(12.5), 400.0).mono().lh(em(20.6))
}

struct Ctx<'a> {
    expanded: &'a HashSet<String>,
    md_style: &'a MarkdownStyle,
    mobile: bool,
    hooks: TranscriptHooks<'a>,
    thought_ms: HashMap<String, i64>,
    turn_ms: HashMap<String, i64>,
    working: bool,
    last_id: Option<String>,
    native: NativeIndex,
    session_id: Option<String>,
}

impl Ctx<'_> {
    /// A phone, or a larger touch screen.
    fn touch(&self) -> bool {
        self.mobile || self.hooks.cx.is_some_and(|cx| cx.touch_controls())
    }
}

/// One native child as the parent transcript needs it: identity for links, label for the
/// compact delegation row, and the spawn rows that anchor its copied output.
#[derive(Clone, Debug)]
struct NativeAgentEntry {
    id: String,
    label: String,
    status: TaskStatus,
    tool_ids: Vec<String>,
    readable: bool,
}

#[derive(Default)]
struct NativeIndex {
    entries: Vec<NativeAgentEntry>,
    /// Tool rows whose readable child output must stay out of the parent transcript.
    readable_by_tool: HashMap<String, usize>,
    /// Every native child tool row, including unreadable ones, for fallback labels.
    by_tool: HashMap<String, usize>,
}

impl NativeIndex {
    fn new(entries: Vec<NativeAgentEntry>, linked: bool) -> Self {
        let mut readable_by_tool = HashMap::new();
        let mut by_tool: HashMap<String, usize> = HashMap::new();
        for (i, entry) in entries.iter().enumerate() {
            for tool in &entry.tool_ids {
                let replace = match by_tool.get(tool) {
                    None => true,
                    Some(&old) => !entries[old].readable && entry.readable,
                };
                if replace {
                    by_tool.insert(tool.clone(), i);
                }
                if linked && entry.readable {
                    readable_by_tool.entry(tool.clone()).or_insert(i);
                }
            }
        }
        Self {
            entries,
            readable_by_tool,
            by_tool,
        }
    }

    fn entry(&self, i: usize) -> &NativeAgentEntry {
        &self.entries[i]
    }

    fn readable_for_tool(&self, tool: &str) -> Option<&NativeAgentEntry> {
        self.readable_by_tool.get(tool).map(|&i| &self.entries[i])
    }

    fn native_for_tool(&self, tool: &str) -> Option<&NativeAgentEntry> {
        self.by_tool.get(tool).map(|&i| &self.entries[i])
    }
}

fn native_entry(task: &Task, owner: Option<&str>) -> Option<NativeAgentEntry> {
    let native = task.native_agent.as_ref()?;
    if native.parent_native_id.as_deref() != owner {
        return None;
    }
    let label = tool_summary(task.label.trim());
    Some(NativeAgentEntry {
        id: task.id.clone(),
        label: if label.is_empty() {
            "Subagent".to_owned()
        } else {
            label
        },
        status: task.status,
        tool_ids: native.tool_ids.clone(),
        readable: native.readable,
    })
}

fn native_index_from_state(state: &AppState, owner: Option<&str>) -> NativeIndex {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    // The conversation snapshot has the freshest status for live children; the workbench's
    // session list keeps completed and older children reachable after they leave it.
    for task in state.conversation.tasks() {
        if let Some(entry) = native_entry(task, owner)
            && seen.insert(entry.id.clone())
        {
            entries.push(entry);
        }
    }
    if let Some(session) = state.active_session() {
        for task in &session.native_agents {
            if let Some(entry) = native_entry(task, owner)
                && seen.insert(entry.id.clone())
            {
                entries.push(entry);
            }
        }
    }
    NativeIndex::new(entries, state.active_session().is_some())
}

/// One top-level transcript entry after nesting. Native children that cannot be shown
/// inline are either a compact link to their readable conversation or a labelled fallback
/// detail, never parent prose.
enum TopEntry<'a, 'b> {
    Node(Node<'a, 'b>),
    OrphanLink {
        entry: usize,
        anchor: String,
    },
    Fallback {
        key: String,
        label: String,
        nodes: Vec<Node<'a, 'b>>,
    },
}

/// One row with its nested subagent rows.
struct Node<'a, 'b> {
    item: &'b TranscriptItem<'a>,
    children: Vec<Node<'a, 'b>>,
}

/// Render a list of transcript items, grouping consecutive Tool/Reasoning rows into
/// collapsible accordions while keeping text, notices, and optimistic sends top-level.
pub fn render_grouped(
    items: &[TranscriptItem<'_>],
    expanded: &HashSet<String>,
    md_style: &MarkdownStyle,
    mobile: bool,
    hooks: TranscriptHooks<'_>,
) -> Vec<El> {
    let _em = EmScope::set(md_style.body_text_style().size);
    let state = hooks.media.map(|(state, _)| state);
    let session_id = state.and_then(|s| s.active_session().map(|s| s.id.clone()));
    let native = state
        .map(|s| native_index_from_state(s, hooks.native_owner))
        .unwrap_or_default();
    let entries = layout_entries(items, &native);
    let rows: Vec<&ChatRow> = entries
        .iter()
        .filter_map(|entry| match entry {
            TopEntry::Node(node) => Some(node.item.row),
            _ => None,
        })
        .collect();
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
        native,
        session_id,
    };

    // `ConversationTranscript.vue:28`: rows with a footer end `pb-[0.85em]`, the rest
    // `pb-[1.45em]`. Bot bubbles keep their own column gap.
    let rhythm = |el: El, footed: bool| -> El {
        if ctx.hooks.bot_bubbles {
            el
        } else {
            el.pb(em(if footed { ROW_PB_FOOTED } else { ROW_PB_BARE }))
        }
    };
    // Collect figure IDs explicitly placed in assistant reply text so MCP Apps
    // produced by external tool calls are rendered automatically once without
    // duplicating explicitly placed `[patterm_figure:id]` tokens.
    let mut placed_figures: HashSet<String> = HashSet::new();
    for item in items {
        if item.row.role == Role::Assistant && item.row.text.contains("[patterm_figure:") {
            for part in crate::views::figures::split_figure_tokens(&item.row.text) {
                if let crate::views::figures::ReplyFigurePart::Figure { id } = part {
                    placed_figures.insert(id);
                }
            }
        }
    }
    let mut shown_auto_apps: HashSet<String> = HashSet::new();
    let push_auto_apps = |rows: &[&ChatRow], out: &mut Vec<El>, shown: &mut HashSet<String>| {
        let Some(state) = ctx.hooks.media.map(|(state, _)| state) else {
            return;
        };
        if ctx.hooks.bot_bubbles {
            return;
        }
        for row in rows {
            for entry in &row.execute_figures {
                if entry.kind != crate::state::types::FigureKind::McpApp {
                    continue;
                }
                if placed_figures.contains(&entry.id) || !shown.insert(entry.id.clone()) {
                    continue;
                }
                let card = crate::views::figures::mcp_app_auto_card(
                    state,
                    &entry.sha256,
                    &entry.id,
                    ctx.hooks.key_prefix,
                    ctx.expanded,
                    ctx.hooks.on_toggle_expand,
                );
                out.push(rhythm(prose(card, &ctx), false));
            }
        }
    };

    let mut out = Vec::new();
    let mut group: Vec<&Node<'_, '_>> = Vec::new();
    let flush = |group: &mut Vec<&Node<'_, '_>>, out: &mut Vec<El>, shown: &mut HashSet<String>| {
        let group_rows: Vec<&ChatRow> = group.iter().map(|n| n.item.row).collect();
        match group.as_slice() {
            [] => {}
            // Keyed as the group it becomes once a tool follows it.
            [only] if only.item.row.kind != MessageKind::Tool => {
                let key = format!("{}grp-{}", ctx.hooks.key_prefix, only.item.row.id);
                let thought = render_thought(only.item.row, &ctx).key(key);
                out.push(rhythm(prose(thought, &ctx), false));
            }
            _ => {
                out.push(rhythm(render_tool_group(group, &ctx), false));
                push_auto_apps(&group_rows, out, shown);
            }
        }
        group.clear();
    };

    for entry in &entries {
        match entry {
            TopEntry::Node(node) => {
                let m = node.item.row;
                if hidden(m, ctx.hooks.agent_messages) {
                    continue;
                }
                let linked = ctx.native.readable_for_tool(&m.id).is_some();
                if node.item.send == SendDelivery::Sent
                    && groupable(m, !node.children.is_empty(), linked)
                {
                    group.push(node);
                    continue;
                }
                flush(&mut group, &mut out, &mut shown_auto_apps);
                let row = render_top_row(node, &ctx);
                // Replies and tool calls keep their own text to the prose column so their
                // tables and images can use the breakout column.
                let row = if spans_breakout(m) {
                    row
                } else {
                    prose(row, &ctx)
                };
                out.push(rhythm(row, has_footer(node.item, ctx.hooks.agent_messages)));
                push_auto_apps(&[m], &mut out, &mut shown_auto_apps);
            }
            TopEntry::Fallback { key, label, nodes } => {
                if nodes.iter().all(|n| hidden(n.item.row, ctx.hooks.agent_messages)) {
                    continue;
                }
                flush(&mut group, &mut out, &mut shown_auto_apps);
                let detail = render_fallback(key, label, nodes, &ctx);
                out.push(rhythm(prose(detail, &ctx), false));
            }
            TopEntry::OrphanLink { entry, anchor } => {
                flush(&mut group, &mut out, &mut shown_auto_apps);
                let task = ctx.native.entry(*entry);
                let key = format!("{}native-link-{}", ctx.hooks.key_prefix, anchor);
                if let Some(link) = render_native_link(task, key, &ctx) {
                    out.push(rhythm(prose(link, &ctx), false));
                }
            }
        }
    }
    flush(&mut group, &mut out, &mut shown_auto_apps);
    out
}

/// Height of a message's time/copy footer.
const FOOTER_H: f32 = 24.0;
/// Padding above and below a prompt's text in its bubble.
const BUBBLE_PY: f32 = 9.1;
/// Bottom padding after a row that ends in a time/copy footer (`0.85em` of 14px).
const ROW_PB_FOOTED: f32 = 12.0;
/// Bottom padding after any other row (`1.45em` of 14px).
const ROW_PB_BARE: f32 = 20.0;

/// `hasFooter`: prompts and replies with text get a hover footer; Patterm messages, tools,
/// thoughts, notices and unsent prompts do not.
fn has_footer(item: &TranscriptItem<'_>, agent_messages: bool) -> bool {
    let m = item.row;
    if m.kind != MessageKind::Text || m.text.trim().is_empty() {
        return false;
    }
    match m.role {
        Role::User => {
            let shows_message = match m.sender {
                RowSender::User => true,
                RowSender::Patterm { .. } => false,
                RowSender::Agent { .. } => agent_messages,
            };
            shows_message && item.send == SendDelivery::Sent
        }
        _ => true,
    }
}

/// Reasoning, and tool calls that are not a subagent, a handoff or a request to the user.
fn groupable(m: &ChatRow, has_children: bool, linked: bool) -> bool {
    match m.kind {
        MessageKind::Reasoning => true,
        MessageKind::Tool => {
            !has_children
                && !linked
                && !m.is_subagent
                && m.tool_family != Some(ToolFamily::Handoff)
                && !m.is_notify_user
        }
        _ => false,
    }
}

/// Empty or redacted assistant blocks and quiet memory checks are not shown, nor what other
/// agents sent unless `agent_messages` is on. A timer that came with it still shows.
fn hidden(m: &ChatRow, agent_messages: bool) -> bool {
    if m.handoff.is_some() {
        return false;
    }
    match m.kind {
        MessageKind::Tool => m.is_quiet_memory,
        _ if m.role == Role::User => {
            !agent_messages && matches!(m.sender, RowSender::Agent { timer: None, .. })
        }
        _ => m.role == Role::Assistant && m.text.trim().is_empty(),
    }
}

/// A group is keyed by its first row, so an earlier page that ends in tool calls renames the
/// group the thread started with. The old and new keys, when `added` rows before it do that.
pub fn renamed_group(
    rows: &[&ChatRow],
    added: usize,
    agent_messages: bool,
) -> Option<(String, String)> {
    let shown = |m: &&&ChatRow| !hidden(m, agent_messages);
    let joins = |m: &&&ChatRow| groupable(m, false, false);
    let old = rows[added..].iter().find(shown).filter(joins)?;
    let new = rows[..added].iter().rev().filter(shown).take_while(joins).last()?;
    Some((format!("grp-{}", old.id), format!("grp-{}", new.id)))
}

fn build_node<'a, 'b>(
    i: usize,
    items: &'b [TranscriptItem<'a>],
    children: &HashMap<usize, Vec<usize>>,
) -> Node<'a, 'b> {
    Node {
        item: &items[i],
        children: children
            .get(&i)
            .map(|list| list.iter().map(|&child| build_node(child, items, children)).collect())
            .unwrap_or_default(),
    }
}

/// Nest subagent rows recursively under the row that spawned them. Readable native
/// children stay out of the parent transcript behind a link; unresolved or unreadable rows
/// fall into a labelled fallback detail instead of appearing as parent prose.
fn layout_entries<'a, 'b>(
    items: &'b [TranscriptItem<'a>],
    native: &NativeIndex,
) -> Vec<TopEntry<'a, 'b>> {
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }
    let mut ids: HashMap<&str, usize> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        ids.entry(item.row.id.as_str()).or_insert(i);
    }

    // Rows copied from a readable native child are isolated, including everything nested
    // under them, so their tool calls and prose never join the parent's own transcript.
    let mut isolated = vec![false; n];
    for (i, item) in items.iter().enumerate() {
        if let Some(parent) = item.row.parent_id.as_deref()
            && native.readable_by_tool.contains_key(parent)
        {
            isolated[i] = true;
        }
    }
    loop {
        let mut changed = false;
        for i in 0..n {
            if isolated[i] {
                continue;
            }
            if let Some(parent) = items[i].row.parent_id.as_deref()
                && let Some(&p) = ids.get(parent)
                && isolated[p]
            {
                isolated[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut parent_link: Vec<Option<usize>> = vec![None; n];
    for i in 0..n {
        if isolated[i] {
            continue;
        }
        if let Some(parent) = items[i].row.parent_id.as_deref()
            && let Some(&p) = ids.get(parent)
            && p != i
            && !isolated[p]
        {
            parent_link[i] = Some(p);
        }
    }
    // Break parent cycles so a malformed window can never drop or duplicate a row.
    let mut state = vec![0u8; n];
    for start in 0..n {
        if isolated[start] || state[start] != 0 {
            continue;
        }
        let mut path = Vec::new();
        let mut current = Some(start);
        while let Some(i) = current {
            if isolated[i] {
                break;
            }
            if state[i] == 1 {
                if let Some(pos) = path.iter().position(|&x| x == i) {
                    parent_link[path[pos]] = None;
                }
                break;
            }
            if state[i] == 2 {
                break;
            }
            state[i] = 1;
            path.push(i);
            current = parent_link[i];
        }
        for i in path {
            state[i] = 2;
        }
    }

    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for i in 0..n {
        if isolated[i] {
            continue;
        }
        match parent_link[i] {
            Some(parent) => children.entry(parent).or_default().push(i),
            None => roots.push(i),
        }
    }

    // A readable child whose spawn rows are outside the window still gets one compact
    // link; a task whose anchor is already shown links from that row instead.
    let anchored: HashSet<usize> = native
        .readable_by_tool
        .iter()
        .filter(|(tool, _)| ids.contains_key(tool.as_str()))
        .map(|(_, &task)| task)
        .collect();
    let mut orphan_links: Vec<(usize, usize)> = Vec::new();
    let mut linked_tasks = HashSet::new();
    for (i, item) in items.iter().enumerate() {
        if !isolated[i] {
            continue;
        }
        let Some(parent) = item.row.parent_id.as_deref() else {
            continue;
        };
        if ids.contains_key(parent) {
            continue;
        }
        let Some(&task) = native.readable_by_tool.get(parent) else {
            continue;
        };
        if anchored.contains(&task) {
            continue;
        }
        if linked_tasks.insert(task) {
            orphan_links.push((i, task));
        }
    }

    let mut ordered: Vec<(usize, TopEntry<'a, 'b>)> = Vec::new();
    let mut pos = 0;
    while pos < roots.len() {
        let i = roots[pos];
        if items[i].row.parent_id.is_none() {
            ordered.push((i, TopEntry::Node(build_node(i, items, &children))));
            pos += 1;
        } else {
            let parent = items[i].row.parent_id.clone();
            let first = i;
            let mut nodes = Vec::new();
            while pos < roots.len() && items[roots[pos]].row.parent_id == parent {
                nodes.push(build_node(roots[pos], items, &children));
                pos += 1;
            }
            let label = match parent.as_deref().and_then(|p| native.native_for_tool(p)) {
                Some(entry) => format!(
                    "Subagent output · {} ({})",
                    entry.label,
                    crate::state::conversation::task_status_label(entry.status)
                ),
                None => "Subagent output · parent step not in view".to_owned(),
            };
            ordered.push((
                first,
                TopEntry::Fallback {
                    key: format!("subagent-fallback-{}", items[first].row.id),
                    label,
                    nodes,
                },
            ));
        }
    }
    for (i, task) in orphan_links {
        let anchor = format!("orphan-{}", native.entry(task).id);
        ordered.push((
            i,
            TopEntry::OrphanLink {
                entry: task,
                anchor,
            },
        ));
    }
    ordered.sort_by_key(|(i, _)| *i);
    ordered.into_iter().map(|(_, entry)| entry).collect()
}

/// Rows `render_top_row` draws across the breakout column: tool calls and replies.
fn spans_breakout(m: &ChatRow) -> bool {
    match m.kind {
        MessageKind::Tool => !m.is_notify_user,
        MessageKind::Reasoning | MessageKind::Notice => false,
        _ => m.role != Role::User,
    }
}

fn render_top_row(node: &Node<'_, '_>, ctx: &Ctx<'_>) -> El {
    let m = node.item.row;
    if let Some(info) = &m.handoff {
        return render_handoff_divider(m, info, ctx);
    }
    match m.kind {
        MessageKind::Tool if m.is_notify_user => render_notify_card(m, ctx),
        MessageKind::Tool => render_tool_row(m, &node.children, true, ctx),
        MessageKind::Reasoning => render_thought(m, ctx),
        MessageKind::Notice => render_notice(m, ctx),
        _ if m.role == Role::User => match &m.sender {
            RowSender::User => render_user(node.item, ctx),
            RowSender::Patterm {
                label,
                summary,
                body,
            } => render_patterm_message(m, label, summary, body, ctx),
            RowSender::Agent {
                timer: Some((summary, body)),
                ..
            } if !ctx.hooks.agent_messages => {
                render_patterm_message(m, "Timer", summary, body, ctx)
            }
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
    el.on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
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
        .color(ds::c().text_muted)
        .looping(LoopSpec::rotation(1.1))
}

// ── Group (`ConversationTranscript.vue:101-126`) ───────────────────────────

/// The muted one-line header of a collapsed tool group or Patterm message.
fn summary_header(key: String) -> El {
    row()
        .key(key)
        .role("button")
        .w_fit()
        .max_w_full()
        .min_w(0.0)
        .py(4.0)
        .pr(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .hover_group()
}

fn summary_text(summary: String) -> El {
    text(summary)
        .font(tool_text_440())
        .color(ds::c().primary)
        .shrink()
        .min_w(0.0)
        .truncate()
}

fn summary_chevron(key: String, open: bool) -> El {
    quiet(
        icon(&icons::CHEVRON_DOWN, 14.0)
            .key(key)
            .color(ds::c().text_muted)
            .rotate(if open { std::f32::consts::PI } else { 0.0 })
            .rotate_motion(motion::ACCORDION),
        !open,
    )
}

fn render_tool_group(rows: &[&Node<'_, '_>], ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let first = rows[0].item.row;
    let group_key = format!("{p}grp-{}", first.id);
    let open = ctx.expanded.contains(&group_key);

    let tools: Vec<&ChatRow> = rows
        .iter()
        .map(|n| n.item.row)
        .filter(|m| m.kind == MessageKind::Tool)
        .collect();
    let running = rows.iter().any(|n| n.item.row.tool_running || is_thinking(n.item.row, ctx));

    let hdr_key = format!("{p}hdr-{group_key}");
    let mut header = summary_header(hdr_key.clone()).focusable(true);

    let label;
    if tools.is_empty() {
        let total: i64 = rows.iter().filter_map(|n| ctx.thought_ms.get(&n.item.row.id)).sum();
        let word = if running { "Thinking" } else { "Thought" };
        label = word.to_owned();
        header = header.child(quiet(
            text(word).font(tool_text_440()).color(c.primary).single_line(),
            !open,
        ));
        if !running && total >= 1_000 {
            header = header.child(quiet(
                text(elapsed_label(total)).font(tool_text()).color(c.text_muted).single_line(),
                !open,
            ));
        }
    } else {
        let (summary, full, failed) = group_summary(&tools, ctx.hooks.tool_names);
        label = format!("{} {full}", if running { "Using" } else { "Used" });
        header = header
            .child(quiet(
                text(if running { "Using" } else { "Used" })
                    .font(tool_text())
                    .color(c.text_muted)
                    .single_line(),
                !open,
            ))
            .child(quiet(summary_text(summary).help(full), !open));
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
    header = header.label(label).child(summary_chevron(format!("{p}chev-{group_key}"), open));
    let header = toggle_press(header, ctx, group_key.clone(), hdr_key);

    let steps_key = format!("{p}steps-{group_key}");
    let images_key = format!("{p}grp-images-{}", first.id);
    let mut container = motion::apply_accordion(
        col()
            .key(group_key)
            .w_full()
            .min_w(0.0)
            .child(prose(col().w_full().min_w(0.0).child(header), ctx)),
    );
    // A collapsed group still shows the images its tools returned (`groupImages`).
    if !open {
        let mut seen = HashSet::new();
        let images: Vec<MediaItem> = tools
            .iter()
            .flat_map(|m| {
                m.tool_images.iter().map(|image| MediaItem {
                    name: image.name.clone().or_else(|| m.tool_target.clone()),
                    ..image.clone()
                })
            })
            .filter(|image| seen.insert(image.sha256.clone()))
            .take(8)
            .collect();
        container = container.children(breakout_images(images_key, &images, true, ctx));
    }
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
                .max_w(ctx.hooks.prose_width.unwrap_or(f32::MAX))
                .self_center()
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

/// `transcriptToolGroupSummary`: each title once in first-seen order with its count, and
/// the skills and MCP tools it named. Returns the label as shown, which carries those names
/// only when `names` is on (`.transcript-tool-names`), the full label for the tooltip, and
/// the number of failed calls.
fn group_summary(tools: &[&ChatRow], names: bool) -> (String, String, usize) {
    let mut order: Vec<(String, usize, Vec<String>)> = Vec::new();
    let mut failed = 0;
    for m in tools {
        if m.tool_failed {
            failed += 1;
        }
        let title = tool_title(m);
        let at = match order.iter().position(|(t, _, _)| *t == title) {
            Some(at) => at,
            None => {
                order.push((title, 0, Vec::new()));
                order.len() - 1
            }
        };
        let entry = &mut order[at];
        entry.1 += 1;
        if let Some(name) = group_name(m)
            && !entry.2.contains(&name)
        {
            entry.2.push(name);
        }
    }
    let label = |with_names: bool| {
        order
            .iter()
            .map(|(t, n, named)| {
                let mut part = if *n > 1 {
                    format!("{n} {t}")
                } else {
                    t.clone()
                };
                if with_names && !named.is_empty() {
                    part.push_str(&format!(" ({})", named.join(", ")));
                }
                part
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    (label(names), label(true), failed)
}

/// `groupName`: a skill's target, or an external MCP tool's without its `server:` prefix.
/// Patterm's own tools are already named by their titles.
fn group_name(m: &ChatRow) -> Option<String> {
    let target = m.tool_target.as_deref()?.trim();
    let name = match m.tool_family? {
        ToolFamily::Skill => target,
        ToolFamily::Mcp if m.title.as_deref() == Some(ToolFamily::Mcp.title()) => {
            target.split_once(':').map_or(target, |(_, rest)| rest.trim_start())
        }
        _ => return None,
    };
    (!name.is_empty()).then(|| name.to_owned())
}

fn tool_title(m: &ChatRow) -> String {
    let raw = m.title.clone().or_else(|| m.tool_name.clone()).unwrap_or_else(|| "Tool".into());
    tool_summary(&raw)
}

/// Collapse line breaks, control characters and repeated whitespace into one line, as CSS
/// `white-space: nowrap` does, so Rune's text ellipsis cuts the whole summary. Only display
/// strings are summarised: the row's original target/command stay intact for expanded detail
/// and copying.
fn tool_summary(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_thinking(m: &ChatRow, ctx: &Ctx<'_>) -> bool {
    m.kind == MessageKind::Reasoning
        && (m.streaming
            || (ctx.working && m.completed_at.is_none() && ctx.last_id.as_deref() == Some(&m.id)))
}

// ── Thought (`ConversationThoughtRow.vue`) ─────────────────────────────────

fn render_thought(m: &ChatRow, ctx: &Ctx<'_>) -> El {
    let c = ds::c();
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
            text(word).font(tool_text_440()).color(c.primary).single_line(),
            !open,
        ))
        .children(
            duration
                .map(|d| quiet(text(d).font(tool_text()).color(c.text_muted).single_line(), !open)),
        )
        .child({
            let chevron = icon(&icons::CHEVRON_RIGHT, 14.0)
                .key(format!("{p}chev-{}", m.id))
                .color(c.text_muted)
                .rotate(if open {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.0
                })
                .rotate_motion(motion::ACCORDION);
            if open || ctx.mobile {
                chevron
            } else {
                chevron.group_opacity(0.0, 1.0)
            }
        });
    let header = toggle_press(header, ctx, m.id.clone(), hdr_key);

    let mut block = motion::apply_accordion(
        col().key(format!("{p}row-{}", m.id)).w_full().min_w(0.0).child(header),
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
                    message_text::markdown(&m.text, ctx.mobile)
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

fn render_tool_row(m: &ChatRow, children: &[Node<'_, '_>], breakout: bool, ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let open = ctx.expanded.contains(&m.id);
    let title = tool_title(m);
    let steps = m.tool_steps.max(children.len());
    let expandable = !children.is_empty()
        || match &m.tool_view {
            Some(view) if !m.tool_failed => !view.is_empty(),
            _ => {
                m.tool_command.is_some()
                    || !m.text.trim().is_empty()
                    || m.tool_patch.is_some()
                    || m.tool_error.is_some()
                    || m.tool_plan.is_some()
                    || m.tool_args_json.is_some()
            }
        };
    let (target, tooltip) = display_target(m);
    let target = named(&target, ctx);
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
        header = header.child(quiet(icon(&icons::ARROW_RIGHT, 12.5).color(c.primary), rest_quiet));
    }
    header = header.child(quiet(
        text(title)
            .key(format!("{p}tool-title-{}", m.id))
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
            .key(format!("{p}tool-target-{}", m.id))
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
    if !children.is_empty()
        && !open
        && let Some(latest) = subagent_summary(children)
    {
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

    let mut meta = row().gap(8.0).pl(12.0).center_y().min_w(0.0).shrink();
    let mut has_meta = false;
    if steps > 0 {
        has_meta = true;
        meta = meta.child(
            text(format!("{steps} {}", if steps == 1 { "step" } else { "steps" }))
                .font(tool_meta())
                .color(c.text_muted)
                .single_line(),
        );
    }
    // A phone has no room beside the message for who it went to; the opened row says.
    let args = if ctx.mobile && m.tool_view.is_some() {
        &[][..]
    } else {
        &m.tool_args[..]
    };
    for (i, arg) in args.iter().enumerate() {
        has_meta = true;
        meta = meta.child(
            text(named(&tool_summary(arg), ctx))
                .key(format!("{p}tool-arg-{}-{i}", m.id))
                .font(tool_meta())
                .color(c.text_muted)
                .min_w(0.0)
                .truncate(),
        );
    }
    let adds = m.tool_diff_add.unwrap_or(0);
    let dels = m.tool_diff_del.unwrap_or(0);
    if adds > 0 || dels > 0 {
        has_meta = true;
        let mut diff = row().gap(4.0).center_y().label("Diff changes");
        if adds > 0 {
            diff = diff
                .child(text(format!("+{adds}")).font(tool_meta()).color(c.success).single_line());
        }
        if dels > 0 {
            diff = diff.child(
                text(format!("−{dels}")).font(tool_meta()).color(c.diff_remove).single_line(),
            );
        }
        meta = meta.child(diff);
    }
    if let Some(code) = m.tool_exit_code {
        has_meta = true;
        meta = meta
            .child(text(format!("exit {code}")).font(tool_meta()).color(c.danger).single_line());
    } else if m.tool_failed {
        has_meta = true;
        meta = meta.child(text("Failed").font(tool_meta()).color(c.danger).single_line());
    }
    if has_meta {
        header = header.child(quiet(meta, rest_quiet));
    }
    if expandable {
        header = toggle_press(header, ctx, m.id.clone(), hdr_key);
    }

    // A top-level row spans the breakout column; its header and output keep to the prose
    // column. Rows inside a group already sit in it.
    let narrow = |el: El| if breakout { prose(el, ctx) } else { el };
    let native_link = ctx
        .native
        .readable_for_tool(&m.id)
        .and_then(|entry| render_native_link(entry, format!("{p}native-link-{}", m.id), ctx));
    let mut header_column = col().w_full().min_w(0.0).child(header);
    if let Some(link) = native_link {
        // The native child's copied rows are isolated behind this compact parent link.
        header_column =
            header_column.child(row().w_full().min_w(0.0).pl(TOOL_ROW_BLEED).pb(2.0).child(link));
    }
    let mut container = motion::apply_accordion(
        col()
            .key(format!("{p}row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .child(narrow(header_column)),
    );
    // ConversationToolRow.vue shows thumbnails with the call, outside its output disclosure.
    container = container.children(breakout_images(
        format!("{p}tool-image-{}", m.id),
        &m.tool_images,
        breakout,
        ctx,
    ));
    if open && expandable {
        container = container.child(narrow(render_tool_detail(m, children, ctx)));
    }
    container
}

/// File tools show the file name with the full path as its tooltip. Every display target is
/// collapsed to one line; a multiline shell command stays whole in its tooltip, expanded
/// command block and Copy action.
fn display_target(m: &ChatRow) -> (String, Option<String>) {
    let Some(target) = m.tool_target.clone() else {
        return (String::new(), None);
    };
    let shown = tool_summary(&target);
    if let Some(full) = &m.tool_full_path {
        return (shown, Some(full.clone()));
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
        if let Some(base) = trimmed.rsplit(['/', '\\']).next().filter(|b| !b.is_empty())
            && base != target
        {
            return (tool_summary(base), Some(target.clone()));
        }
    }
    let tip = (shown != target || shown.chars().count() > 48).then(|| target.clone());
    (shown, tip)
}

/// One-line summary of a subagent's latest step (`subagentSummary`).
fn subagent_summary(children: &[Node<'_, '_>]) -> Option<String> {
    children.iter().rev().find_map(|node| {
        let child = node.item.row;
        match child.kind {
            MessageKind::Tool => Some(tool_summary(&match &child.tool_target {
                Some(t) => format!("{} {t}", tool_title(child)),
                None => tool_title(child),
            })),
            MessageKind::Text if child.role == Role::Assistant && !child.text.trim().is_empty() => {
                child.text.trim().lines().next().map(tool_summary)
            }
            _ => None,
        }
    })
}

/// Compact link from a parent delegation row to a readable native child conversation.
fn render_native_link(entry: &NativeAgentEntry, key: String, ctx: &Ctx<'_>) -> Option<El> {
    let session_id = ctx.session_id.clone()?;
    let task_id = entry.id.clone();
    let c = ds::c();
    let status = crate::state::conversation::task_status_label(entry.status);
    let label = format!("Open subagent {} ({status})", entry.label);
    Some(
        row()
            .key(key)
            .role("button")
            .label(label)
            .help(format!("Open {} · {status}", entry.label))
            .focusable(true)
            .w_fit()
            .min_w(0.0)
            .gap(6.0)
            .px(6.0)
            .py(3.0)
            .radius(r::MD)
            .center_y()
            .fill(c.muted)
            .hover_fill(c.row_hover)
            .press_fill(c.chip_active)
            .hover_group()
            .on_press(move |st: &mut AppState, _tx: &mut rune::Tx| {
                st.open_native_agent(&session_id, &task_id);
            })
            .child(icon(&icons::ARROW_RIGHT, 12.5).color(c.primary))
            .child(text("Subagent").font(tool_meta()).color(c.text_muted).single_line())
            .child(
                text(entry.label.clone())
                    .font(tool_text_440())
                    .color(c.primary)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(text(status).font(tool_meta()).color(c.text_muted).single_line()),
    )
}

/// A subagent's rows when the spawning row is outside the loaded window or the child cannot
/// be opened. Styled as a labelled detail, never as parent prose.
fn render_fallback(key: &str, label: &str, nodes: &[Node<'_, '_>], ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let visible: Vec<&Node<'_, '_>> = nodes
        .iter()
        .filter(|node| !hidden(node.item.row, ctx.hooks.agent_messages))
        .collect();
    col()
        .key(format!("{p}{key}"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .pl(10.0)
        .py(4.0)
        .border_sides([0.0, 0.0, 0.0, 2.0], c.border_shell)
        .label(label.to_owned())
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(icon(&icons::ARROW_RIGHT, 12.0).color(c.text_muted))
                .child(
                    text(label.to_owned())
                        .font(tool_meta())
                        .color(c.text_muted)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(
            col()
                .key(format!("{p}{key}-body"))
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .children(visible.into_iter().map(|node| render_nested_node(node, ctx))),
        )
}

/// Render a nested subagent row with its own children; depth is not capped because the
/// parent transcript keeps copying deeper native descendants for older clients.
fn render_nested_node(node: &Node<'_, '_>, ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let child = node.item.row;
    if child.kind == MessageKind::Tool {
        return render_tool_row(child, &node.children, false, ctx);
    }
    let base = match child.kind {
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
    };
    let visible: Vec<&Node<'_, '_>> = node
        .children
        .iter()
        .filter(|nested| !hidden(nested.item.row, ctx.hooks.agent_messages))
        .collect();
    if visible.is_empty() {
        return base;
    }
    col().w_full().min_w(0.0).child(base).child(
        col()
            .key(format!("{p}subagent-children-{}", child.id))
            .w_full()
            .min_w(0.0)
            .pl(12.0)
            .gap(2.0)
            .label("Subagent steps")
            .children(visible.into_iter().map(|nested| render_nested_node(nested, ctx))),
    )
}

fn render_tool_detail(m: &ChatRow, children: &[Node<'_, '_>], ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    // Patterm's own tools show what was said and what came back; a failure keeps its output.
    let view = m.tool_view.as_deref().filter(|view| !view.is_empty());
    // Its whole reply is one press away, unless it was only an acknowledgement.
    let reply_key = format!("{p}full-{}", m.id);
    let reply = m.text.trim().trim_matches('"');
    let summed_up = view.is_some() && !m.tool_failed && !matches!(reply, "" | "ok");
    let full_reply = summed_up && ctx.expanded.contains(&reply_key);
    let has_output =
        !m.text.trim().is_empty() && (m.tool_view.is_none() || m.tool_failed || full_reply);
    let has_plan = m.tool_plan.is_some();
    let has_patch = m.tool_patch.is_some();
    let show_args = m.tool_command.is_none()
        && !has_output
        && !has_patch
        && !has_plan
        && children.is_empty()
        && view.is_none()
        && m.tool_args_json.is_some();
    let has_block = m.tool_command.is_some()
        || view.is_some()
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
        let label = match ctx.native.native_for_tool(&m.id) {
            Some(entry) => format!(
                "Subagent steps · {} ({})",
                entry.label,
                crate::state::conversation::task_status_label(entry.status)
            ),
            None => "Subagent steps".to_owned(),
        };
        detail = detail.child(
            col()
                .key(format!("{p}subagent-{}", m.id))
                .w_full()
                .min_w(0.0)
                .pl(12.0)
                .gap(2.0)
                .label(label)
                .children(
                    children
                        .iter()
                        .filter(|node| !hidden(node.item.row, ctx.hooks.agent_messages))
                        .map(|node| render_nested_node(node, ctx)),
                ),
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
    for (i, part) in view.into_iter().flatten().enumerate() {
        sections.push(patterm_section(&format!("{p}tool-view-{}-{i}", m.id), part, ctx));
    }
    if let Some(cmd) = &m.tool_command {
        sections.push(
            section(format!("{p}tool-cmd-{}", m.id))
                .fill(c.tool_cmd_bg)
                .items_start()
                .child(text("$").pl(12.0).pt(8.0).font(tool_mono()).color(c.success).single_line())
                .child(
                    // `<ToolCode lang="shellscript">`: the command in shell colours, capped at
                    // `max-height: 12rem`.
                    col().grow(1.0).min_w(0.0).max_h(192.0).scroll(ScrollSpec::default()).child(
                        rich(cmd.clone(), shell_spans(cmd))
                            .px(8.0)
                            .py(8.0)
                            .w_full()
                            .min_w(0.0)
                            .font(tool_mono())
                            .color(c.tool_code)
                            .wrap_anywhere()
                            .selectable(true),
                    ),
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
        let style = ctx.md_style.clone().body_font(xs()).paragraph_margin(6.0, 6.0);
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
                            message_text::markdown(plan, ctx.mobile)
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
        // `ConversationToolRow.vue:89-95`: the diff, with Split/Unified and Copy floating
        // over it. Phones keep the unified view; two halves don't fit 390px.
        let split_key = format!("{p}split-{}", m.id);
        let split = !ctx.mobile && ctx.expanded.contains(&split_key);
        let path = m.tool_full_path.as_deref().or(m.tool_target.as_deref());
        let mut actions = row().gap(2.0).center_y();
        if !ctx.mobile {
            let btn_key = format!("{p}split-btn-{}", m.id);
            actions = actions.child(toggle_press(
                text_action(btn_key.clone(), if split { "Unified" } else { "Split" }),
                ctx,
                split_key,
                btn_key,
            ));
        }
        actions = actions.child(copy_button(
            ctx,
            format!("{p}copy-patch-{}", m.id),
            patch.clone(),
            "Copy diff",
        ));
        sections.push(
            section(format!("{p}tool-patch-{}", m.id))
                .items_start()
                .child(patch_view(format!("{p}patch-{}", m.id), patch, path, split))
                .child(
                    // Floats over the diff (`.tool-section-actions`) so its rows run full width.
                    section_actions(
                        actions
                            .padding(2.0)
                            .radius(r::SM)
                            .fill(c.popover.alpha(0.92))
                            .border(1.0, c.border_shell),
                        ctx,
                    )
                    .pin(None, Some(0.8), Some(0.8), None),
                ),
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
            let lang = code_lang(m.tool_full_path.as_deref().or(m.tool_target.as_deref()));
            numbered_view(format!("{p}tool-lines-{}", m.id), &lines, lang)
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
            let mut body = col().grow(1.0).min_w(0.0).max_h(320.0).scroll(ScrollSpec::default());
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
    if summed_up {
        let btn_key = format!("{p}full-btn-{}", m.id);
        let label = if full_reply {
            "Hide full reply"
        } else {
            "Show full reply"
        };
        sections.push(section(format!("{p}tool-full-{}", m.id)).px(4.0).py(2.0).child(
            toggle_press(text_action(btn_key.clone(), label), ctx, reply_key, btn_key),
        ));
    }
    if show_args {
        let args = m.tool_args_json.clone().unwrap_or_default();
        sections.push(
            section(format!("{p}tool-args-{}", m.id))
                .items_start()
                .child(
                    col().grow(1.0).min_w(0.0).max_h(320.0).scroll(ScrollSpec::default()).child(
                        // Structured input is JSON (`lang="json"`); a raw string is plain.
                        rich(args.clone(), json_spans(&args))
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

/// `value` with each process ID it mentions replaced by that process's name.
fn named(value: &str, ctx: &Ctx<'_>) -> String {
    match ctx.hooks.media {
        Some((state, _)) => state.mention_display(value).text,
        None => value.to_owned(),
    }
}

/// One part of a call to a Patterm tool (`PattermToolDetail.vue`).
fn patterm_section(key: &str, part: &ToolSection, ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let caption = |label: &str| text(label.to_owned()).font(tool_meta()).color(c.text_muted);
    let body = |label: &Option<String>| {
        col()
            .grow(1.0)
            .min_w(0.0)
            .max_h(384.0)
            .scroll(ScrollSpec::default())
            .px(12.0)
            .py(8.0)
            .gap(4.0)
            .children(label.as_deref().map(caption))
    };
    let base = section(key.to_owned()).items_start();
    match part {
        ToolSection::Fields(fields) => {
            base.child(body(&None).children(fields.iter().map(|(label, value)| {
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(12.0)
                    .items_start()
                    .child(caption(label).w(112.0).wrap().pt(1.5))
                    .child(
                        text(named(value, ctx))
                            .font(tool_text())
                            .color(c.tool_target)
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap_anywhere()
                            .selectable(true),
                    )
            })))
        }
        ToolSection::Prose { label, text } => {
            let style = ctx.md_style.clone().body_font(tool_text()).paragraph_margin(6.0, 6.0);
            let state = ctx.hooks.media.map(|(state, _)| state);
            base.child(
                body(label).child(
                    with_mentions(message_text::markdown(text, ctx.mobile), text, state)
                        .selectable(true)
                        .wrap_anywhere(true)
                        .render(&style),
                ),
            )
            .child(copy_action(format!("{key}-copy"), text.clone(), "Copy text", ctx))
        }
        ToolSection::Code { label, text } => base
            .child(
                body(label).child(
                    rune::text(text.clone())
                        .w_full()
                        .min_w(0.0)
                        .font(tool_mono())
                        .color(c.tool_target)
                        .wrap_anywhere()
                        .selectable(true),
                ),
            )
            .child(copy_action(format!("{key}-copy"), text.clone(), "Copy output", ctx)),
        ToolSection::List { label, items, more } => base.child(
            body(label)
                .children(items.iter().map(|item| {
                    let line = |value: &str, color| {
                        text(tool_summary(&named(value, ctx))).color(color).min_w(0.0).truncate()
                    };
                    col()
                        .w_full()
                        .min_w(0.0)
                        .child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .gap(8.0)
                                .center_y()
                                .child(line(&item.title, c.primary).font(tool_text()).grow(1.0))
                                .children(item.meta.as_deref().map(caption)),
                        )
                        .children(
                            item.detail
                                .as_deref()
                                .map(|detail| line(detail, c.text_muted).font(tool_meta())),
                        )
                }))
                .children((*more > 0).then(|| caption(&format!("{more} more not shown")))),
        ),
        ToolSection::Notice(notice) => base.child(body(&None).child(caption(notice))),
    }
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
        .color(ds::c().tool_target)
        .wrap_anywhere()
        .selectable(true)
}

fn diff_line_color(line: &str) -> Color {
    let c = ds::c();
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

/// Read output with a line-number gutter (`<ToolCode numbered :lang-file>`): a right-aligned
/// `4.5ch` number column, a `0.75rem` gap, then the file's lines in its language's colours.
fn numbered_view(key: String, lines: &[(Option<u64>, String)], lang: Option<&str>) -> El {
    let c = ds::c();
    let shown = &lines[..lines.len().min(NUMBERED_MAX_LINES)];
    let digits = shown.iter().filter_map(|(n, _)| *n).max().map_or(1, |n| n.to_string().len());
    let gutter = (digits as f32).max(4.5) * MONO_CH;
    // Notices (`(truncated)`) are not code; only numbered lines are highlighted together.
    let code: Vec<&str> =
        shown.iter().filter(|(n, _)| n.is_some()).map(|(_, l)| l.as_str()).collect();
    let mut spans = line_spans(&code, lang).into_iter();
    col()
        .key(key.clone())
        .grow(1.0)
        .min_w(0.0)
        .max_h(320.0)
        .scroll(ScrollSpec::default())
        .py(8.0)
        .children(shown.iter().enumerate().map(|(i, (n, line))| {
            let line_spans = if n.is_some() {
                spans.next().unwrap_or_default()
            } else {
                Vec::new()
            };
            row()
                .key(format!("{key}-{i}"))
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .gap(12.0)
                .items_start()
                .child(
                    text(n.map(|n| n.to_string()).unwrap_or_default())
                        .w(gutter)
                        .align(Align::End)
                        .font(tool_mono())
                        .color(c.line_num)
                        .single_line(),
                )
                .child(
                    rich(line.clone(), line_spans)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(tool_mono())
                        .color(if n.is_some() {
                            c.tool_code
                        } else {
                            c.text_muted
                        })
                        .wrap_anywhere()
                        .selectable(true),
                )
        }))
}

// ── Highlighted code & inline diffs (`ToolCode.vue`, `DiffPatchView.vue`) ──────────────

/// One `ch` of [`tool_mono`] (12.5px mono).
const MONO_CH: f32 = 7.5;
/// Read output shows at most this many lines.
const NUMBERED_MAX_LINES: usize = 800;
/// Lines longer than this draw plain (minified bundles, base64 blobs).
const HIGHLIGHT_MAX_LINE: usize = 4_000;
/// An inline diff draws at most this many lines; the rest are counted below it.
const PATCH_MAX_ROWS: usize = 1_500;

/// The language a file's code is coloured as, from its name, as Desktop's file views pick it.
fn code_lang(path: Option<&str>) -> Option<&'static str> {
    let path = path?.trim();
    syntax::lang_for_path(path).filter(|l| syntax::known(l))
}

/// Shell colours for a command line (`lang="shellscript"`).
fn shell_spans(cmd: &str) -> Vec<Span> {
    if cmd.len() > HIGHLIGHT_MAX_LINE * 4 {
        return Vec::new();
    }
    ds::kit::patterm_syntax_theme()
        .spans(&syntax::Highlighter::builtin().highlight(Some("bash"), cmd), 0)
}

/// JSON colours for pretty-printed tool arguments.
fn json_spans(args: &str) -> Vec<Span> {
    if !args.trim_start().starts_with(['{', '[']) {
        return Vec::new();
    }
    ds::kit::patterm_syntax_theme()
        .spans(&syntax::Highlighter::builtin().highlight(Some("json"), args), 0)
}

/// Syntax spans for each of `lines`, relative to its own start. The lines are highlighted as
/// one text so strings and comments spanning lines colour as they do in the file. Lines with
/// no known language, or too long to colour, get none.
fn line_spans<S: AsRef<str>>(lines: &[S], lang: Option<&str>) -> Vec<Vec<Span>> {
    let mut out = vec![Vec::new(); lines.len()];
    // Rune now guesses a lexer for any non-empty tag. Keep raw tool output
    // uncoloured unless the language has a dedicated lexer.
    let Some(lang) = lang.filter(|l| {
        rune_highlights::Lang::from_name(l).is_some_and(|kind| kind != rune_highlights::Lang::PLAIN)
    }) else {
        return out;
    };
    let mut code = String::new();
    let mut starts = Vec::with_capacity(lines.len());
    for l in lines {
        starts.push(code.len());
        code.push_str(l.as_ref());
        code.push('\n');
    }
    let theme = ds::kit::patterm_syntax_theme();
    let found = syntax::Highlighter::builtin().highlight(Some(lang), &code);
    let mut li = 0;
    for (range, paint) in found.iter() {
        while li + 1 < starts.len() && starts[li + 1] <= range.start {
            li += 1;
        }
        let mut j = li;
        let mut from = range.start;
        while j < lines.len() && from < range.end {
            let len = lines[j].as_ref().len();
            let (ls, le) = (starts[j], starts[j] + len);
            let to = range.end.min(le);
            if to > from && len <= HIGHLIGHT_MAX_LINE {
                let mut sp = Span::new(from - ls, to - ls);
                sp.color = Some(theme.paint(*paint));
                if let Paint::Kind(k) = paint {
                    sp.weight = theme.weight(*k);
                }
                out[j].push(sp);
            }
            j += 1;
            match starts.get(j) {
                Some(&s) => from = from.max(s),
                None => break,
            }
        }
    }
    out
}

/// A hunk of an inline diff: `numbered` when its `@@` header gave line numbers (Codex's
/// `apply_patch` bodies and bare `+`/`-` lines don't, so their numbers are hidden).
struct PatchHunk {
    hunk: kdiff::Hunk,
    numbered: bool,
    /// Syntax spans per line of `hunk.lines`.
    spans: Vec<Vec<Span>>,
}

struct PatchFile {
    path: Option<String>,
    additions: usize,
    deletions: usize,
    hunks: Vec<PatchHunk>,
}

/// The files of a tool's patch, hunk by hunk, with word changes and syntax colours.
fn parse_patch(patch: &str, fallback_path: Option<&str>) -> Vec<PatchFile> {
    if patch.trim().is_empty() {
        return Vec::new();
    }
    let (normal, numbered) = normalise_patch(patch, fallback_path.unwrap_or("file"));
    let mut flags = numbered.into_iter();
    kdiff::parse(&normal)
        .into_iter()
        .filter(|f| !f.hunks.is_empty())
        .map(|f| {
            let path = f
                .new_path
                .clone()
                .or_else(|| f.old_path.clone())
                .or_else(|| fallback_path.map(str::to_owned));
            let lang = code_lang(path.as_deref());
            let (additions, deletions) = (f.additions(), f.deletions());
            let hunks = f
                .hunks
                .into_iter()
                .map(|hunk| PatchHunk {
                    numbered: flags.next().unwrap_or(true),
                    spans: Vec::new(),
                    hunk,
                })
                .collect();
            let mut file = PatchFile {
                path,
                additions,
                deletions,
                hunks,
            };
            highlight_file(&mut file, lang);
            file
        })
        .collect()
}

/// Colours a file's lines: the old side (context and removed lines) and the new side (context
/// and added lines) are each highlighted as one text, as Pierre highlights a diff.
fn highlight_file(file: &mut PatchFile, lang: Option<&str>) {
    let mut old: Vec<&str> = Vec::new();
    let mut new: Vec<&str> = Vec::new();
    let mut at: Vec<Vec<(Option<usize>, Option<usize>)>> = Vec::new();
    for h in &file.hunks {
        at.push(
            h.hunk
                .lines
                .iter()
                .map(|l| {
                    let o = (l.kind != kdiff::LineKind::Added).then(|| {
                        old.push(&l.text);
                        old.len() - 1
                    });
                    let n = (l.kind != kdiff::LineKind::Removed).then(|| {
                        new.push(&l.text);
                        new.len() - 1
                    });
                    (o, n)
                })
                .collect(),
        );
    }
    let mut old_spans = line_spans(&old, lang);
    let mut new_spans = line_spans(&new, lang);
    for (h, at) in file.hunks.iter_mut().zip(at) {
        h.spans = at
            .into_iter()
            .map(|(o, n)| match (n, o) {
                (Some(n), _) => std::mem::take(&mut new_spans[n]),
                (None, Some(o)) => std::mem::take(&mut old_spans[o]),
                (None, None) => Vec::new(),
            })
            .collect();
    }
}

/// Whether `l` is a hunk body line: context, removed, added, or `\ No newline at end of file`.
fn is_body_line(l: &str) -> bool {
    l.is_empty() || l.starts_with([' ', '+', '-', '\\'])
}

/// The old and new start lines of a numbered `@@ -a,b +c,d @@` header, and its section text.
fn hunk_starts(l: &str) -> (Option<(u32, u32)>, &str) {
    let section = l
        .strip_prefix("@@")
        .and_then(|r| r.split_once("@@"))
        .map_or("", |(_, s)| s.trim());
    let starts = (|| {
        let rest = l.strip_prefix("@@ -")?;
        let (ranges, _) = rest.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        let start = |r: &str| r.split(',').next()?.parse::<u32>().ok();
        Some((start(old)?, start(new)?))
    })();
    (starts, section)
}

/// Rewrites a tool's patch into one `rune_kit::diff::parse` reads whole: every hunk gets a
/// header whose counts match its body (agents' counts are often off, and Codex's `@@` has
/// none), bare change lines get a hunk of their own, and hunks with no file header get one
/// naming `fallback`. Returns whether each hunk, in order, was numbered.
fn normalise_patch(patch: &str, fallback: &str) -> (String, Vec<bool>) {
    let lines: Vec<&str> = patch
        .trim_end_matches(['\n', '\r'])
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let file_header = |i: usize| {
        lines[i].starts_with("--- ") && lines.get(i + 1).is_some_and(|n| n.starts_with("+++ "))
    };
    let mut out = String::new();
    let mut numbered = Vec::new();
    let mut have_file = false;
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if l.starts_with("diff --git ") {
            have_file = true;
            out.push_str(l);
            out.push('\n');
            i += 1;
            continue;
        }
        if file_header(i) {
            have_file = true;
            out.push_str(&format!("{}\n{}\n", lines[i], lines[i + 1]));
            i += 2;
            continue;
        }
        // Codex `apply_patch`: `*** Update File: path` starts a file.
        if let Some(path) = ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
            .iter()
            .find_map(|p| l.strip_prefix(p))
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            out.push_str(&format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n"));
            have_file = true;
            i += 1;
            continue;
        }
        let head = l.starts_with("@@");
        if !head && (l.is_empty() || !is_body_line(l)) {
            // A git header line (`index`, `new file mode`) or text around the diff.
            if !l.starts_with("***") {
                out.push_str(l);
                out.push('\n');
            }
            i += 1;
            continue;
        }
        let (starts, section) = if head { hunk_starts(l) } else { (None, "") };
        if head {
            i += 1;
        }
        let mut body: Vec<&str> = Vec::new();
        let (mut old, mut new) = (0u32, 0u32);
        while i < lines.len() {
            let b = lines[i];
            if b.starts_with("@@")
                || b.starts_with("diff --git ")
                || b.starts_with("*** ")
                || (file_header(i) && lines.get(i + 2).is_some_and(|n| n.starts_with("@@")))
            {
                break;
            }
            match b.as_bytes().first() {
                Some(b'+') => new += 1,
                Some(b'-') => old += 1,
                Some(b'\\') => {}
                Some(b' ') | None => {
                    old += 1;
                    new += 1;
                }
                _ => break,
            }
            body.push(if b.is_empty() { " " } else { b });
            i += 1;
        }
        if old == 0 && new == 0 {
            continue;
        }
        if !have_file {
            out.push_str(&format!(
                "diff --git a/{fallback} b/{fallback}\n--- a/{fallback}\n+++ b/{fallback}\n"
            ));
            have_file = true;
        }
        let (os, ns) = starts.unwrap_or((u32::from(old > 0), u32::from(new > 0)));
        numbered.push(starts.is_some());
        out.push_str(&format!("@@ -{os},{old} +{ns},{new} @@"));
        if !section.is_empty() {
            out.push(' ');
            out.push_str(section);
        }
        out.push('\n');
        for b in body {
            out.push_str(b);
            out.push('\n');
        }
    }
    (out, numbered)
}

/// A tool's patch drawn as Pierre draws it in a tool row (`DiffPatchView` with `bare`):
/// a file bar per file when there are several, a muted bar per hunk, tinted added and removed
/// rows with their old and new numbers, a `+`/`-` sign, syntax colours and word changes.
fn patch_view(key: String, patch: &str, path: Option<&str>, split: bool) -> El {
    let c = ds::c();
    let files = parse_patch(patch, path);
    let body = col()
        .key(key.clone())
        .grow(1.0)
        .min_w(0.0)
        .max_h(320.0)
        .scroll(ScrollSpec::default())
        .py(4.0);
    if files.is_empty() {
        if patch.trim().is_empty() {
            return body
                .child(output_text("No tracked patch to render.".into()).color(c.text_muted));
        }
        // Nothing placeable: the raw lines, coloured by their sign.
        return body
            .px(12.0)
            .py(8.0)
            .children(patch.lines().take(PATCH_MAX_ROWS).enumerate().map(|(i, line)| {
                text(line.to_owned())
                    .key(format!("{key}-raw-{i}"))
                    .font(tool_mono())
                    .color(diff_line_color(line))
                    .wrap_anywhere()
                    .selectable(true)
            }));
    }
    let many = files.len() > 1;
    let gutter = files
        .iter()
        .flat_map(|f| &f.hunks)
        .flat_map(|h| &h.hunk.lines)
        .flat_map(|l| [l.old, l.new])
        .flatten()
        .max()
        .map_or(1, |n| n.to_string().len())
        .max(2) as f32
        * MONO_CH
        + 16.0;
    let mut rows: Vec<El> = Vec::new();
    let mut drawn = 0usize;
    let total: usize = files.iter().flat_map(|f| &f.hunks).map(|h| h.hunk.lines.len()).sum();
    'files: for (fi, file) in files.iter().enumerate() {
        if many {
            rows.push(patch_file_bar(format!("{key}-file-{fi}"), file));
        }
        for (hi, h) in file.hunks.iter().enumerate() {
            if h.numbered || hi > 0 || !h.hunk.section.is_empty() {
                rows.push(hunk_bar(format!("{key}-hunk-{fi}-{hi}"), h));
            }
            let lk = |li: usize| format!("{key}-l-{fi}-{hi}-{li}");
            if split {
                for r in h.hunk.split_rows() {
                    if drawn >= PATCH_MAX_ROWS {
                        break 'files;
                    }
                    let (left, right, k) = match r {
                        kdiff::SplitRow::Line(i) => match h.hunk.lines[i].kind {
                            kdiff::LineKind::Context => (Some(i), Some(i), i),
                            kdiff::LineKind::Removed => (Some(i), None, i),
                            kdiff::LineKind::Added => (None, Some(i), i),
                        },
                        kdiff::SplitRow::Pair { del, add } => (Some(del), Some(add), del),
                    };
                    drawn +=
                        usize::from(left.is_some()) + usize::from(right.is_some() && left != right);
                    rows.push(
                        row()
                            .key(lk(k))
                            .w_full()
                            .min_w(0.0)
                            .items_stretch()
                            .child(split_half(h, left, kdiff::Side::Old, gutter))
                            .child(
                                split_half(h, right, kdiff::Side::New, gutter)
                                    .border_sides([0.0, 0.0, 0.0, 1.0], c.tool_section),
                            ),
                    );
                }
            } else {
                for (li, line) in h.hunk.lines.iter().enumerate() {
                    if drawn >= PATCH_MAX_ROWS {
                        break 'files;
                    }
                    drawn += 1;
                    rows.push(diff_line_row(lk(li), line, &h.spans[li], h.numbered, gutter));
                }
            }
        }
    }
    if drawn < total {
        let more = total - drawn;
        rows.push(
            text(format!("{more} more {}", if more == 1 { "line" } else { "lines" }))
                .key(format!("{key}-more"))
                .px(12.0)
                .py(4.0)
                .font(TextStyle::new(11.0, 400.0).mono().lh(16.0))
                .color(c.text_muted)
                .single_line(),
        );
    }
    body.children(rows)
}

/// `.tool-code-file`: the folder muted, the file name, then its `+N −N`.
fn patch_file_bar(key: String, file: &PatchFile) -> El {
    let c = ds::c();
    let path = file.path.clone().unwrap_or_else(|| "file".into());
    let (folder, base) = match path.rfind('/') {
        Some(i) => (path[..=i].to_owned(), path[i + 1..].to_owned()),
        None => (String::new(), path.clone()),
    };
    let mut bar = row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .pt(6.0)
        .pb(2.0)
        .gap(8.0)
        .center_y()
        .label(path.clone())
        .child(
            rich(
                format!("{folder}{base}"),
                vec![Span::new(0, folder.len()).color(c.text_muted)],
            )
            .font(tool_text())
            .color(c.tool_target)
            .shrink()
            .min_w(0.0)
            .truncate(),
        );
    if file.additions > 0 {
        bar = bar.child(
            text(format!("+{}", file.additions))
                .font(tool_meta())
                .color(c.success)
                .single_line(),
        );
    }
    if file.deletions > 0 {
        bar = bar.child(
            text(format!("−{}", file.deletions))
                .font(tool_meta())
                .color(c.diff_remove)
                .single_line(),
        );
    }
    bar
}

/// A hunk's `@@ -a,b +c,d @@ section` on a muted bar.
fn hunk_bar(key: String, h: &PatchHunk) -> El {
    let c = ds::c();
    let label = if h.numbered {
        h.hunk.header()
    } else {
        format!("@@ {}", h.hunk.section).trim_end().to_owned()
    };
    text(label)
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(2.0)
        .my(2.0)
        .fill(c.muted.alpha(0.35))
        .font(TextStyle::new(11.0, 400.0).mono().lh(16.0))
        .color(c.text_muted)
        .truncate()
}

/// Row tint, word-change tint and sign colour for a kind of line.
fn line_paint(kind: kdiff::LineKind) -> (Color, Color, Color, &'static str) {
    let d = ds::diff_c();
    match kind {
        kdiff::LineKind::Added => (d.add_bg, d.add_word, d.add_bar, "+"),
        kdiff::LineKind::Removed => (d.del_bg, d.del_word, d.del_bar, "-"),
        kdiff::LineKind::Context => (Color::TRANSPARENT, Color::TRANSPARENT, ds::c().line_num, " "),
    }
}

fn gutter_num(n: Option<u32>, numbered: bool, gutter: f32) -> El {
    text(if numbered {
        n.map(|n| n.to_string()).unwrap_or_default()
    } else {
        String::new()
    })
    .w(gutter)
    .pr(8.0)
    .align(Align::End)
    .font(tool_mono())
    .color(ds::c().line_num)
    .single_line()
}

/// A line's code: syntax colours with its word changes marked.
fn diff_code(line: &kdiff::Line, spans: &[Span], word: Color) -> El {
    let c = ds::c();
    let mut code = rich(line.text.clone(), spans.to_vec())
        .grow(1.0)
        .min_w(0.0)
        .pr(12.0)
        .font(tool_mono())
        .color(if line.kind == kdiff::LineKind::Context {
            c.tool_code.alpha(0.75)
        } else {
            c.tool_code
        })
        .wrap_anywhere()
        .selectable(true);
    for r in &line.changes {
        code =
            code.text_highlight(TextHighlight::new(r.clone(), word).radius(3.0).pad(1.0).vpad(0.0));
    }
    code
}

/// One unified row: old and new numbers, the sign, the code.
fn diff_line_row(
    key: String,
    line: &kdiff::Line,
    spans: &[Span],
    numbered: bool,
    gutter: f32,
) -> El {
    let (bg, word, sign_color, sign) = line_paint(line.kind);
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .items_start()
        .fill(bg)
        .child(gutter_num(line.old, numbered, gutter))
        .child(gutter_num(line.new, numbered, gutter))
        .child(text(sign).w(MONO_CH * 2.0).font(tool_mono()).color(sign_color).single_line())
        .child(diff_code(line, spans, word))
}

/// One half of a split row: its side's number, the sign, the code; empty beside an unpaired
/// change.
fn split_half(h: &PatchHunk, line: Option<usize>, side: kdiff::Side, gutter: f32) -> El {
    let half = row().grow(1.0).min_w(0.0).items_start();
    let Some(i) = line else {
        return half.fill(ds::c().muted.alpha(0.12));
    };
    let l = &h.hunk.lines[i];
    let (bg, word, sign_color, sign) = line_paint(l.kind);
    half.fill(bg)
        .child(gutter_num(l.number(side), h.numbered, gutter))
        .child(text(sign).w(MONO_CH * 2.0).font(tool_mono()).color(sign_color).single_line())
        .child(diff_code(l, &h.spans[i], word))
}

/// A section's floating actions (`.tool-section-actions`), shown on hover (always on phones).
fn section_actions(actions: El, ctx: &Ctx<'_>) -> El {
    let a = actions.mt(4.0).mr(4.0);
    if ctx.mobile {
        a
    } else {
        a.group_opacity(0.0, 1.0)
    }
}

/// `.tool-action-text`: a small text button, transparent until hovered.
fn text_action(key: String, label: &str) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .radius(r::MD)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted)
        .press_fill(c.chip_active)
        .hover_group()
        .child(
            text(label.to_owned())
                .font(TextStyle::new(11.2, 400.0).lh(16.0))
                .color(c.text_muted)
                .group_color(c.primary)
                .single_line(),
        )
}

/// Copy action that shows on its section's hover (always on touch screens).
fn copy_action(key: String, content: String, label: &str, ctx: &Ctx<'_>) -> El {
    let b = copy_button(ctx, key, content, label).mt(4.0).mr(4.0);
    if ctx.mobile {
        b
    } else {
        b.group_opacity(0.0, 1.0)
    }
}

// ── notify_user (`NotifyUserCard.vue`) ─────────────────────────────────────

fn render_notify_card(m: &ChatRow, ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let title = m.title.clone().unwrap_or_else(|| "Needs your input".into());
    let when = m.created_at.as_deref().map(message_time).filter(|t| !t.is_empty());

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

    let mut card = col().w_full().min_w(0.0).padding(16.0).radius(r::LG).fill(c.surface).border(
        1.0,
        if m.notify_urgent {
            c.warning.alpha(0.40)
        } else {
            c.border
        },
    );
    if !m.notify_message.trim().is_empty() {
        card = card.child(
            message_text::markdown(&m.notify_message, ctx.mobile)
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
                    text("Sent to the parent agent").font(xs()).color(c.text_muted).single_line(),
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

// ── Handoff divider ────────────────────────────────────────────────────────

fn handoff_provider_name(provider: &str) -> &'static str {
    match provider {
        "claude" => "Claude",
        "codex" => "Codex",
        "agy" => "Agy",
        "opencode" => "OpenCode",
        _ => "Agent",
    }
}

fn render_handoff_divider(
    m: &ChatRow,
    info: &patterm_protocol::conversation::HandoffInfo,
    ctx: &Ctx<'_>,
) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let toggle_key = format!("handoff:{}", m.id);
    let row_key = format!("{p}row-{}", m.id);
    let open = ctx.expanded.contains(&toggle_key);

    let summary = if info.turns_seeded > 0 {
        format!(
            "Handed off · {} {} + history",
            info.turns_seeded,
            if info.turns_seeded == 1 {
                "turn"
            } else {
                "turns"
            }
        )
    } else {
        "Handed off · history linked".to_owned()
    };

    let pill = toggle_press(
        row()
            .key(format!("{row_key}-pill"))
            .role("button")
            .label(format!(
                "{} to {}: {summary}",
                handoff_provider_name(&info.from_provider),
                handoff_provider_name(&info.to_provider)
            ))
            .focusable(true)
            .px(11.0)
            .py(5.0)
            .gap(6.0)
            .radius(r::FULL)
            .center_y()
            .fill(c.popover)
            .border(1.0, if open { c.border_strong } else { c.border })
            .hover_fill(c.row_hover)
            .child(icon(icons::harness_icon(&info.from_provider), 12.0).color(c.text_muted))
            .child(icon(&icons::CHEVRON_RIGHT, 11.0).color(c.text_muted.alpha(0.75)))
            .child(icon(icons::harness_icon(&info.to_provider), 12.0).color(c.primary))
            .child(
                text(summary)
                    .font(TextStyle::new(11.5, 500.0).lh(15.0))
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(
                icon(
                    if open {
                        &icons::CHEVRON_UP
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    11.0,
                )
                .color(c.text_muted.alpha(0.75)),
            ),
        ctx,
        toggle_key,
        row_key.clone(),
    );

    let line = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(el().grow(1.0).h(1.0).fill(c.border))
        .child(pill)
        .child(el().grow(1.0).h(1.0).fill(c.border));

    let mut out = col()
        .key(row_key)
        .w_full()
        .min_w(0.0)
        .py(8.0)
        .gap(8.0)
        .arrives_whole()
        .child(line);

    if open {
        let from_desc = match &info.from_model {
            Some(model) if !model.is_empty() => {
                format!("{} ({model})", handoff_provider_name(&info.from_provider))
            }
            _ => handoff_provider_name(&info.from_provider).to_owned(),
        };
        let to_desc = match &info.to_model {
            Some(model) if !model.is_empty() => {
                format!("{} ({model})", handoff_provider_name(&info.to_provider))
            }
            _ => handoff_provider_name(&info.to_provider).to_owned(),
        };
        let mut meta_parts = vec![format!("{from_desc} → {to_desc}")];
        if info.total_source_messages > 0 {
            meta_parts.push(format!("{} prior messages", info.total_source_messages));
        }
        if info.recap_included {
            meta_parts.push("Recap included".to_owned());
        }
        let mut card = col()
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(10.0)
            .gap(6.0)
            .radius(r::LG)
            .fill(c.tool_block_bg)
            .border(1.0, c.border)
            .child(text(meta_parts.join(" · ")).font(xs()).color(c.text_muted).wrap());
        if let Some(preview) = info.seed_preview.as_deref().filter(|s| !s.is_empty()) {
            card = card.child(
                text(preview.to_owned())
                    .font(tool_mono())
                    .color(c.text_soft)
                    .wrap_anywhere()
                    .selectable(true),
            );
        }
        out = out.child(card);
    }

    out
}

// ── Notices (`ConversationTranscript.vue:136-148`) ─────────────────────────

fn render_notice(m: &ChatRow, ctx: &Ctx<'_>) -> El {
    let c = ds::c();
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

/// `MentionChip.vue` as a pill: purple while it runs, grey once ended, orange to launch, led
/// by the harness's icon or, for a process, a terminal.
pub fn mention_pill_style(chip: &crate::state::conversation::MentionChip) -> PillStyle {
    let (bg, fg) = (style_bg(chip), style_fg(chip));
    let glyph = chip_glyph(chip);
    PillStyle::new()
        .bg(bg)
        .fg(fg)
        .icon(glyph)
        .radius(r::MD)
        .pad_x(6.0)
        .margin_x(1.0)
}

/// The chip `mention_pill_style` draws, as an element for an inline box: Markdown replies
/// place it in a slot sized to its label (`MentionChip.vue`: `px-1.5 gap-1`, `h-3.5` icon).
fn mention_chip_el(
    chip: &crate::state::conversation::MentionChip,
    font: TextStyle,
    key: String,
) -> (El, f32) {
    let font = TextStyle {
        weight: 500.0,
        ..font
    };
    let label_w = rune::text::measure(&chip.name, &[], font, None).0;
    let width = 6.0 * 2.0
        + 14.0
        + 4.0
        + if label_w.is_finite() {
            label_w.max(0.0)
        } else {
            0.0
        };
    let glyph = chip_glyph(chip);
    let (bg, fg) = (style_bg(chip), style_fg(chip));
    let mut el = row()
        .w(width.ceil())
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(r::MD)
        .fill(bg)
        .child(icon(glyph, 14.0).color(fg))
        .child(text(chip.name.clone()).font(font).color(fg).single_line());
    if let Some(target) = chip.link.clone() {
        el = el
            .key(key)
            .role("button")
            .label(chip.name.clone())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .hover_fill(style_hover_bg(chip))
            .press_scale(0.97)
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.open_mention(&target);
            });
    }
    (el, width.ceil())
}

/// A harness's icon for an agent or launcher, a terminal for a process.
fn chip_glyph(chip: &crate::state::conversation::MentionChip) -> &'static rune::Icon {
    match (&chip.harness, chip.agent) {
        (Some(harness), _) => ds::icons::harness_icon(harness),
        (None, true) => &ds::icons::ROCKET,
        (None, false) => &ds::icons::SQUARE_TERMINAL,
    }
}

fn style_bg(chip: &crate::state::conversation::MentionChip) -> Color {
    use crate::state::conversation::ChipTone;
    let c = ds::c();
    match chip.tone {
        ChipTone::Live => c.mention_bg,
        ChipTone::Ended => c.mention_ended_bg,
        ChipTone::Launch => c.mention_launch_bg,
    }
}

fn style_hover_bg(chip: &crate::state::conversation::MentionChip) -> Color {
    use crate::state::conversation::ChipTone;
    let c = ds::c();
    match chip.tone {
        ChipTone::Live => c.mention_hover_bg,
        ChipTone::Ended => c.mention_ended_hover_bg,
        ChipTone::Launch => c.mention_launch_bg,
    }
}

fn style_fg(chip: &crate::state::conversation::MentionChip) -> Color {
    use crate::state::conversation::ChipTone;
    let c = ds::c();
    match chip.tone {
        ChipTone::Live => c.mention_fg,
        ChipTone::Ended => c.text_muted,
        ChipTone::Launch => c.mention_launch_fg,
    }
}

/// `markdown.ts` `mentions`: process IDs and launch tokens in a reply's prose become chips.
/// Text in links and code stays as written. While the reply streams, a process ID at the very
/// end of its text may still be gaining digits, so it waits (`holdTrailing`). Replies without
/// a known token keep Rune's plain, fully cached Markdown.
pub(crate) fn with_mentions(
    md: rune_kit::Markdown,
    body: &str,
    state: Option<&AppState>,
) -> rune_kit::Markdown {
    use crate::state::conversation::{MentionToken, find_mention_tokens};
    use std::hash::{Hash, Hasher};
    let Some(state) = state else { return md };
    let chips: HashMap<String, crate::state::conversation::MentionChip> = find_mention_tokens(body)
        .into_iter()
        .filter_map(|(range, _)| {
            let token = &body[range];
            let chip = state.mention_chip(token)?;
            Some((token.to_owned(), chip))
        })
        .collect();
    if chips.is_empty() {
        return md;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut keyed: Vec<_> = chips.iter().collect();
    keyed.sort_by(|a, b| a.0.cmp(b.0));
    for (token, chip) in keyed {
        token.hash(&mut hasher);
        chip.name.hash(&mut hasher);
        (chip.tone as u8).hash(&mut hasher);
        chip.harness.hash(&mut hasher);
        chip.link.hash(&mut hasher);
    }
    let key = hasher.finish();
    md.on_inline_text(move |ictx, content| {
        let mut out = rune_kit::InlineDecorations::new();
        for run in ictx.plain_runs() {
            for (range, token) in find_mention_tokens(&content[run.clone()]) {
                let range = run.start + range.start..run.start + range.end;
                let Some(chip) = chips.get(&content[range.clone()]) else {
                    continue;
                };
                let held = ictx.streaming()
                    && matches!(token, MentionToken::Process(_))
                    && range.end == content.len();
                if held {
                    continue;
                }
                let chip_key = format!("mention-chip-{}", range.start);
                let (el, width) = mention_chip_el(chip, ictx.font(), chip_key);
                let slot = rune::InlineBox::new(width, 20.0).align(rune::InlineAlign::Middle);
                // The chip's own text names it; copying keeps the token.
                out.push_inline_box(
                    rune_kit::InlineBoxItem::replace(range, slot, el).a11y_exclude_replaced(true),
                );
            }
        }
        out
    })
    .on_inline_text_key(key)
}

const MENTION_LINK_PREFIX: &str = "patterm-mention:";

/// A sent prompt's text with its process IDs and launch tokens as named pills (`MentionPart`).
/// Without the app state (bot and history views), the text shows as written.
fn mention_text(body: &str, ctx: &Ctx<'_>) -> El {
    let Some((state, _)) = ctx.hooks.media else {
        return message_text::message_text(body, ctx.mobile);
    };
    let display = state.mention_display(body);
    if display.chips.is_empty() {
        return message_text::message_text(&display.text, ctx.mobile);
    }
    let mut label = text(display.text.clone());
    let mut url_spans = Vec::new();
    for (range, url) in message_text::url_ranges(&display.text) {
        if display
            .chips
            .iter()
            .any(|(chip_range, _)| chip_range.start < range.end && range.start < chip_range.end)
        {
            continue;
        }
        label = label.link(rune::Link::new(range.clone(), url.to_owned()));
        url_spans.push(rune::Span::new(range.start, range.end).underline(ds::c().primary));
    }
    let has_urls = !url_spans.is_empty();
    if has_urls {
        label = label.spans(url_spans);
    }
    label = label.pills(
        display
            .chips
            .iter()
            .map(|(range, chip)| (range.clone(), mention_pill_style(chip))),
    );
    let mut targets = Vec::new();
    for (range, chip) in &display.chips {
        if let Some(target) = &chip.link {
            let id = format!("{MENTION_LINK_PREFIX}{}", targets.len());
            targets.push(target.clone());
            label = label.link(
                rune::Link::new(range.clone(), id)
                    .role("button")
                    .label(chip.name.clone())
                    .hover(rune::LinkPaint::new().bg(style_hover_bg(chip))),
            );
        }
    }
    if targets.is_empty() && !has_urls {
        return label;
    }
    label = label.on_link(move |st: &mut AppState, id, tx| {
        if let Some(index) =
            id.strip_prefix(MENTION_LINK_PREFIX).and_then(|raw| raw.parse::<usize>().ok())
        {
            if tx.button() == rune::PointerButton::Middle {
                return;
            }
            if let Some(target) = targets.get(index) {
                tx.instant();
                st.open_mention(target);
            }
            return;
        }
        message_text::open_link(st, id, tx);
    });
    if has_urls && (ctx.mobile || cfg!(target_os = "android")) {
        label = label.on_link_secondary(|st: &mut AppState, id, press, tx| {
            if !id.starts_with(MENTION_LINK_PREFIX) {
                message_text::show_link(st, id, press, tx);
            }
        });
    }
    label
}

fn render_user(item: &TranscriptItem<'_>, ctx: &Ctx<'_>) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let m = item.row;
    let max_w = if ctx.mobile {
        BUBBLE_MAX_W_MOBILE
    } else {
        BUBBLE_MAX_W
    };
    let pending = item.send == SendDelivery::Pending;
    let queued = matches!(
        item.send,
        SendDelivery::Queued { .. } | SendDelivery::Undelivered { .. }
    );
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
        .opacity_motion(rune::Curve::tween(0.16, rune::Easing::EASE_OUT))
        .opacity(if pending || queued {
            0.50
        } else if ctx.hooks.bot_bubbles && failure.is_some() {
            0.60
        } else {
            1.0
        });
    if pending {
        content = motion::reveal(content, 4.0);
    }
    if !m.attachments.is_empty() {
        // The conversation's gallery covers the loaded tail up to a limit. Images past it,
        // such as those on earlier pages, open with their own message's.
        let own: Vec<MediaItem> = m.attachments.iter().filter_map(attached_image).collect();
        content = content.child(
            row()
                .key(format!("{p}attachments-{}", m.id))
                .max_w(max_w)
                .min_w(0.0)
                .flex_wrap()
                .justify_end()
                .items_end()
                .gap(8.0)
                .children(m.attachments.iter().enumerate().map(|(i, a)| {
                    let key = format!("{p}attachment-{}-{i}", m.id);
                    if let Some((state, gallery)) = ctx.hooks.media
                        && let Some(image) = attached_image(a)
                        && let Some((items, index)) =
                            [gallery, own.as_slice()].into_iter().find_map(|items| {
                                let index =
                                    items.iter().position(|item| item.sha256 == image.sha256)?;
                                Some((items, index))
                            })
                    {
                        return media_tile(
                            key,
                            state,
                            &items[index],
                            index,
                            items,
                            ctx.mobile,
                            None,
                        );
                    }
                    // The server names the stored image once it has the prompt. Hold its place.
                    if pending && ctx.hooks.media.is_some() && a.kind == AttachmentKind::Image {
                        return pending_image(key, a, ctx.mobile);
                    }
                    attachment_chip(key, a)
                })),
        );
    }
    if !m.text.trim().is_empty() {
        let mut bubble = col()
            .min_w(0.0)
            .max_w(max_w)
            .px(em(13.3))
            .py(em(BUBBLE_PY))
            .fill(if ctx.hooks.bot_bubbles {
                c.bot_user_bubble
            } else {
                c.muted
            })
            .child(
                mention_text(&m.text, ctx)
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

    let mut stack = col().w_full().min_w(0.0).gap(8.0).items_end().child(content);

    if let Some(error) = failure {
        let unconfirmed = send_unconfirmed(&error);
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
                        .child(
                            text(if unconfirmed {
                                "Unconfirmed"
                            } else {
                                "Not sent"
                            })
                            .font(xs())
                            .color(c.danger)
                            .single_line(),
                        ),
                )
                .children((!error.is_empty()).then(|| {
                    text(error).font(xs()).color(c.danger).shrink().min_w(0.0).wrap_anywhere()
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
                .child(text("Sending…").font(xs()).color(c.text_muted).single_line()),
        );
    } else if queued {
        stack = stack.child(queued_status(item, p, max_w));
    } else if !m.text.trim().is_empty() {
        stack = stack.child(
            footer(
                ctx,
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

/// The line under a prompt the agent's own queue lists: what it waits for, and taking it back
/// or sending it again.
fn queued_status(item: &TranscriptItem<'_>, p: &str, max_w: f32) -> El {
    let c = ds::c();
    let id = &item.row.id;
    let line = row()
        .key(format!("{p}send-queued-{id}"))
        .max_w(max_w)
        .min_w(0.0)
        .wrap()
        .justify_end()
        .gap(8.0)
        .center_y();
    let action = |name: &str,
                  label: &'static str,
                  aria: &'static str,
                  color: Color,
                  enabled: bool,
                  run: fn(&mut AppState, &str)| {
        let id = id.clone();
        link_button(
            format!("{p}send-{name}-{id}"),
            label,
            aria,
            color,
            move |st: &mut AppState| run(st, &id),
        )
        .disabled(!enabled)
        .opacity(if enabled { 1.0 } else { 0.5 })
    };
    match item.send {
        SendDelivery::Undelivered {
            files,
            can_resend,
            can_dismiss,
        } => {
            let line = line
                .child(
                    row()
                        .role("status")
                        .gap(6.0)
                        .center_y()
                        .help(
                            "The agent accepted this message, but it left the queue without \
                         reaching the agent.",
                        )
                        .child(icon(&icons::ALERT_TRIANGLE, 12.0).color(c.danger))
                        .child(text("Not delivered").font(xs()).color(c.danger).single_line()),
                )
                .child(action(
                    "again",
                    "Send again",
                    "Send this message again",
                    c.danger,
                    can_resend,
                    AppState::resend_queued,
                ))
                .child(action(
                    "dismiss",
                    "Dismiss",
                    "Dismiss this message",
                    c.danger,
                    can_dismiss,
                    AppState::dismiss_queued,
                ));
            col()
                .max_w(max_w)
                .min_w(0.0)
                .items_end()
                .gap(4.0)
                .child(line)
                .children(files.then(|| {
                    text("Sending again sends the text only; attach its files again.")
                        .font(xs())
                        .color(c.danger)
                        .min_w(0.0)
                        .wrap_anywhere()
                }))
        }
        SendDelivery::Queued { steering, can_edit } => {
            let (label, help) = if steering {
                ("Steering", "Joins the running turn at its next step.")
            } else {
                ("Queued", "Sent when the running turn ends.")
            };
            line.child(
                text(label)
                    .font(xs())
                    .color(c.text_muted)
                    .single_line()
                    .role("status")
                    .help(help),
            )
            .child(
                action(
                    "edit",
                    "Edit",
                    "Take it back to the composer to edit",
                    c.text_muted,
                    can_edit,
                    AppState::edit_queued,
                )
                .help("Take it back to the composer to edit"),
            )
        }
        SendDelivery::Sent | SendDelivery::Pending | SendDelivery::Failed(_) => line,
    }
}

/// `TranscriptImage.vue`'s filled square: the stored image cropped to a tile, with a quiet
/// skeleton while it loads and `data-state="unavailable"` when it is gone.
/// Keeps `el` to the prose column, centred, when the transcript lays out a wider breakout
/// column. Otherwise the column already is the prose column.
fn prose(el: El, ctx: &Ctx<'_>) -> El {
    match ctx.hooks.prose_width {
        Some(width) => el.w_full().max_w(width).self_center(),
        None => el,
    }
}

/// `TranscriptImage.vue`'s `effectiveBounds`: the largest frame for a transcript image.
fn image_bounds(breakout: ConversationBreakout, single: bool) -> (f32, f32) {
    match (breakout, single) {
        (ConversationBreakout::Off, _) => (280.0, 160.0),
        (ConversationBreakout::Full, true) => (2400.0, 640.0),
        (ConversationBreakout::Full, false) => (520.0, 320.0),
        (ConversationBreakout::Wider, true) => (1120.0, 480.0),
        (ConversationBreakout::Wider, false) => (420.0, 260.0),
    }
}

/// A tool call's or a collapsed group's images (`.conversation-breakout-images`): with
/// breakout on they grow and, in a breakout column, centre across it.
fn breakout_images(key: String, images: &[MediaItem], breakout: bool, ctx: &Ctx<'_>) -> Option<El> {
    let (state, _) = ctx.hooks.media?;
    if images.is_empty() {
        return None;
    }
    let mode = if breakout {
        ctx.hooks.breakout
    } else {
        ConversationBreakout::Off
    };
    let bounds = image_bounds(mode, images.len() <= 1);
    let wide = breakout && ctx.hooks.prose_width.is_some();
    let mut strip = row()
        .key(key.clone())
        .w_full()
        .min_w(0.0)
        .mt(4.0)
        .gap(8.0)
        .flex_wrap()
        .children(images.iter().enumerate().map(|(index, image)| {
            media_tile(
                format!("{key}-{index}"),
                state,
                image,
                index,
                images,
                ctx.mobile,
                Some(bounds),
            )
        }));
    if wide {
        strip = strip.justify_center();
    } else if !breakout {
        strip = prose(strip, ctx);
    }
    Some(strip)
}

/// Side of the filled square a user's image attachment shows in, whatever its state.
fn attachment_size(mobile: bool) -> f32 {
    if mobile { 96.0 } else { 112.0 }
}

/// An image in a prompt still being sent.
fn pending_image(key: String, a: &ChatAttachment, mobile: bool) -> El {
    let c = ds::c();
    let size = attachment_size(mobile);
    el().key(key)
        .w(size)
        .h(size)
        .role("img")
        .label(a.name.clone())
        .help(a.name.clone())
        .radius(r::MD)
        .fill(c.muted.alpha(0.30))
        .border(1.0, c.border_60)
        .center()
        .child(icon(&icons::IMAGE, 16.0).color(c.text_muted.alpha(0.60)))
}

/// `TranscriptImage.vue`'s frame: the image's own shape within `bounds`, or 4:3 while its
/// size is unknown. Without bounds, the filled square attachments use.
fn media_size(
    s: &AppState,
    item: &MediaItem,
    bounds: Option<(f32, f32)>,
    mobile: bool,
) -> (f32, f32) {
    let Some((max_w, max_h)) = bounds else {
        let size = attachment_size(mobile);
        return (size, size);
    };
    let known = item
        .width
        .zip(item.height)
        .or_else(|| s.media_ready_size(&item.sha256).map(|[w, h]| (w, h)))
        .filter(|(w, h)| *w > 0 && *h > 0);
    match known {
        Some((w, h)) => {
            let (w, h) = (w as f32, h as f32);
            let scale = (max_h / h).min(max_w / w).min(1.0);
            ((w * scale).round().max(1.0), (h * scale).round().max(1.0))
        }
        None => ((max_h * 4.0 / 3.0).round(), max_h),
    }
}

/// The stored image behind an attachment, when the server kept one.
fn attached_image(a: &ChatAttachment) -> Option<MediaItem> {
    if a.kind != AttachmentKind::Image {
        return None;
    }
    MediaItem::new(a.sha256.as_deref()?, Some(a.name.clone()), None, None, None)
}

fn media_tile(
    key: String,
    s: &AppState,
    item: &MediaItem,
    index: usize,
    gallery: &[MediaItem],
    mobile: bool,
    bounds: Option<(f32, f32)>,
) -> El {
    media_tile_at(TRANSCRIPT_SCROLL, key, s, item, index, gallery, mobile, bounds)
}

/// An image tile in the scroller `root`, at most `bounds` in size when given.
#[allow(clippy::too_many_arguments)]
pub(super) fn media_tile_at(
    root: &'static str,
    key: String,
    s: &AppState,
    item: &MediaItem,
    index: usize,
    gallery: &[MediaItem],
    mobile: bool,
    bounds: Option<(f32, f32)>,
) -> El {
    let (w, h) = media_size(s, item, bounds, mobile);
    let tile = media_frame(root, key.clone(), s, item, index, gallery, (w, h), bounds.is_some());
    if bounds.is_none() {
        return tile;
    }
    // `max-width: 100%`: the frame keeps its shape and shrinks with a column narrower than
    // it. Its own column gives `aspect_fit` a definite width to fit.
    col().key(format!("{key}-slot")).w(w).shrink().min_w(0.0).child(tile)
}

/// How far outside the transcript's viewport a tile starts loading its image.
const MEDIA_LOOKAHEAD: f32 = 600.0;

#[allow(clippy::too_many_arguments)]
fn media_frame(
    root: &'static str,
    key: String,
    s: &AppState,
    item: &MediaItem,
    index: usize,
    gallery: &[MediaItem],
    (w, h): (f32, f32),
    fit: bool,
) -> El {
    let c = ds::c();
    let sized = |el: El| {
        if fit {
            el.aspect_fit(w / h).max_h(h)
        } else {
            el.w(w).h(h)
        }
    };
    // Hand the matched image to the lightbox without shifting the transcript.
    if s.viewing_image(&item.sha256) {
        return sized(el().key(format!("{key}-placeholder"))).a11y_hidden();
    }
    let label = item
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Image".to_owned());
    let image = s.transcript_tile_image(&key, item);
    let (tile, hash) = (key.clone(), item.sha256.clone());
    let mut frame = sized(el())
        .key(key)
        .on_intersection(
            IntersectionSpec::new().root(root).root_margin([
                MEDIA_LOOKAHEAD,
                0.0,
                MEDIA_LOOKAHEAD,
                0.0,
            ]),
            move |st: &mut AppState, entry, _| {
                st.media_tile_near(&tile, &hash, entry.is_intersecting);
            },
        )
        .role("button")
        .label(format!("View {label}"))
        .help(label.clone())
        .focusable(true)
        .radius(r::MD)
        .clip_rounded(r::MD)
        .fill(c.muted.alpha(0.30))
        .border(1.0, c.border_60);
    match image {
        Some(image) if image.error().is_none() => {
            let gallery = gallery.to_vec();
            frame
                .animated_changes()
                .matched(format!("media-{}", item.sha256))
                .matched_crop()
                .matched_motion(motion::ACCORDION)
                .pixels_fit(image.pixels(), SurfaceFit::Fill)
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.animated();
                    st.open_media_viewer(gallery.clone(), index);
                })
        }
        other => {
            let status = s.transcript_media_status(&item.sha256);
            let unavailable = other.is_some() || status == MediaStatus::Failed;
            let why = s.transcript_media_error(&item.sha256).unwrap_or_else(|| {
                if unavailable {
                    "No longer stored".to_owned()
                } else {
                    "Loading".to_owned()
                }
            });
            frame = frame.help(why.clone()).label(format!("{label}: {why}"));
            if unavailable {
                let hash = item.sha256.clone();
                frame
                    .label(format!("Retry {label}"))
                    .on_press(move |st: &mut AppState| st.retry_media(&hash))
                    .center()
                    .child(
                        col()
                            .center()
                            .gap(4.0)
                            .child(icon(&icons::IMAGE, 16.0).color(c.text_muted))
                            .child(
                                text("Retry")
                                    .font(ds::ty::caption())
                                    .color(c.text_muted)
                                    .single_line(),
                            ),
                    )
            } else {
                frame.center().child(icon(&icons::IMAGE, 16.0).color(c.text_muted.alpha(0.60)))
            }
        }
    }
}

fn attachment_chip(key: String, a: &ChatAttachment) -> El {
    let c = ds::c();
    let glyph = match a.kind {
        AttachmentKind::Image => &icons::IMAGE,
        AttachmentKind::Mention => &icons::BOT,
        AttachmentKind::File if a.video => &icons::VIDEO,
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
    ctx: &Ctx<'_>,
    key: String,
    copy_text: &str,
    created_at: Option<&str>,
    duration: Option<String>,
    end: bool,
) -> El {
    let c = ds::c();
    let time = created_at.map(message_time).filter(|t| !t.is_empty());
    let copy = copy_button(ctx, format!("{key}-copy"), copy_text.to_owned(), "Copy message");
    let mut bits: Vec<El> = Vec::new();
    if let Some(t) = time {
        bits.push(text(t).key(format!("{key}-time")).font(xs()).color(c.text_muted).single_line());
    }
    if let Some(d) = duration {
        bits.push(text("·").key(format!("{key}-dot")).font(xs()).color(c.text_muted).single_line());
        bits.push(text(d).key(format!("{key}-dur")).font(xs()).color(c.text_muted).single_line());
    }
    let mut f = row().key(key).h(FOOTER_H).gap(6.0).center_y().group_opacity(0.0, 1.0);
    if end {
        f = f.w_full().justify_end().children(bits).child(copy.mr(-4.0));
    } else {
        f = f.child(copy.ml(-4.0)).children(bits);
    }
    f
}

// ── Patterm & agent messages (`ConversationAgentMessage.vue`) ─────────────

/// A timer, notification digest or focus digest, dressed as a tool group's summary.
fn render_patterm_message(
    m: &ChatRow,
    label: &str,
    summary: &str,
    body: &str,
    ctx: &Ctx<'_>,
) -> El {
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let has_body = !body.trim().is_empty();
    let open = has_body && ctx.expanded.contains(&m.id);
    let hdr_key = format!("{p}patterm-hdr-{}", m.id);
    let mut header = summary_header(hdr_key.clone())
        .label(format!("{label} {summary}").trim_end().to_owned())
        .focusable(has_body)
        .child(quiet(
            text(label.to_owned()).font(tool_text()).color(c.text_muted).single_line(),
            !open,
        ));
    if !summary.is_empty() {
        header = header.child(quiet(summary_text(tool_summary(summary)), !open));
    }
    if has_body {
        header = header.child(summary_chevron(format!("{p}chev-{}", m.id), open));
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
                .px(22.0)
                .pb(4.0)
                .font(tool_text())
                .color(c.text_muted)
                .wrap_anywhere()
                .selectable(true),
        );
    }
    block
}

fn render_agent_message(
    m: &ChatRow,
    name: &str,
    harness: Option<&str>,
    status: Option<&str>,
    close_requested: bool,
    body: &str,
    ctx: &Ctx<'_>,
) -> El {
    let c = ds::c();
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
            Some(text(format!("reported {status}")).font(xs()).color(c.text_muted).single_line())
        } else if close_requested {
            Some(text("asked to close").font(xs()).color(c.text_muted).single_line())
        } else {
            None
        });

    let mut text_box = col().key(format!("{p}agent-body-{}", m.id)).w_full().min_w(0.0).child(
        with_code_copy(
            with_mentions(
                message_text::markdown(body, ctx.mobile),
                body,
                ctx.hooks.media.map(|(state, _)| state),
            ),
            body,
            format!("{p}agent-{}", m.id),
            ctx.hooks.copied_key,
            ctx.touch(),
        )
        .selectable(true)
        .wrap_anywhere(true)
        .render(ctx.md_style),
    );
    if clamped {
        text_box = text_box.max_h(AGENT_CLAMP_PX).clip_fade(0.0, 0.0, 0.0, 48.0);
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
                ctx,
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
    let c = ds::c();
    let p = ctx.hooks.key_prefix;
    let inline = ctx
        .hooks
        .media
        .filter(|_| p.is_empty() && !ctx.hooks.bot_bubbles && m.text.contains("!["));
    let tile = inline.map(|_| format!("reply-images-{}", m.id));
    let markdown_keyed =
        |source: &str, streaming: bool, part: usize, keys: Vec<(usize, String)>| {
            let md = with_mentions(
                message_text::markdown(source, ctx.mobile).block_keys(keys),
                source,
                ctx.hooks.media.map(|(state, _)| state),
            );
            let md = match (inline, &tile) {
                (Some((s, _)), Some(tile)) => s.reply_images(md, tile),
                _ => md,
            };
            let md = with_code_copy(
                md,
                source,
                format!("{p}reply-{}-{part}", m.id),
                ctx.hooks.copied_key,
                ctx.touch(),
            );
            md.streaming(streaming)
                .selectable(true)
                .scroll_wide(true)
                .wrap_anywhere(true)
                .render(ctx.md_style)
        };
    let figure_parts = match (ctx.hooks.cx, ctx.hooks.media) {
        (Some(_), Some(_)) if !ctx.hooks.bot_bubbles => {
            crate::views::figures::split_figure_tokens(&m.text)
        }
        _ => Vec::new(),
    };
    let md = if figure_parts
        .iter()
        .any(|part| matches!(part, crate::views::figures::ReplyFigurePart::Figure { .. }))
    {
        let cx = ctx.hooks.cx.expect("figure reply has a window context");
        let state = ctx.hooks.media.expect("figure reply has conversation state").0;
        let registry = state.figure_registry();
        let total = figure_parts.len();
        let mut figure_index = 0usize;
        let mut local_occurrences: HashMap<String, usize> = HashMap::new();
        let mut part_index = 0usize;
        let mut column =
            col().key(format!("{p}reply-figures-{}", m.id)).w_full().min_w(0.0).gap(10.0);
        for (index, part) in figure_parts.into_iter().enumerate() {
            match part {
                crate::views::figures::ReplyFigurePart::Text(source) => {
                    if source.trim().is_empty() {
                        continue;
                    }
                    let streaming = m.streaming && index + 1 == total;
                    let keys = std::iter::once(0)
                        .chain(source.match_indices('\n').map(|(at, _)| at + 1))
                        .map(|at| (at, format!("f{part_index}-{at}")))
                        .collect();
                    let part = markdown_keyed(&source, streaming, part_index, keys)
                        .key(format!("{p}reply-fig-text-{}-{part_index}", m.id))
                        .w_full()
                        .min_w(0.0);
                    column = column.child(prose(part, ctx));
                    part_index += 1;
                }
                crate::views::figures::ReplyFigurePart::Figure { id } => {
                    let token = format!("[patterm_figure:{id}]");
                    let local_occ = {
                        let count = local_occurrences.entry(id.clone()).or_insert(0);
                        let current = *count;
                        *count += 1;
                        current
                    };
                    let app_occurrence = state.mcp_app_placement_occurrence(&m.id, &id, local_occ);
                    let card = crate::views::figures::figure_ref(
                        state,
                        cx,
                        ctx.mobile,
                        registry.get(&id),
                        &id,
                        p,
                        ctx.expanded,
                        ctx.hooks.on_toggle_expand,
                        figure_index,
                        app_occurrence,
                        &token,
                    );
                    column = column.child(prose(card, ctx));
                    figure_index += 1;
                }
            }
        }
        column
    } else {
        // `Markdown.vue`'s `data-breakout`: top-level tables span the breakout column while the
        // prose between them keeps to the prose column.
        let parts = match ctx.hooks.prose_width {
            Some(_) if !ctx.hooks.bot_bubbles => breakout_parts(&m.text),
            _ => Vec::new(),
        };
        if parts.iter().any(|(_, wide)| *wide) {
            let last = parts.len() - 1;
            // One selection across the parts, as the unsplit reply is: each part gives up its own
            // group so Cmd+A, drags and copies span the whole reply.
            col()
                .key(format!("{p}reply-parts-{}", m.id))
                .w_full()
                .min_w(0.0)
                .selection_group(true)
                .children(parts.iter().enumerate().map(|(i, (source, wide))| {
                    // Selection tells texts apart by key, so each part names its blocks by part
                    // and line (`block_keys` ignores offsets no block starts at).
                    let keys = std::iter::once(0)
                        .chain(source.match_indices('\n').map(|(at, _)| at + 1))
                        .map(|at| (at, format!("p{i}-{at}")))
                        .collect();
                    let part = markdown_keyed(source, m.streaming && i == last, i, keys)
                        .selection_group(false)
                        .key(format!("{p}reply-part-{}-{i}", m.id));
                    if !*wide {
                        return prose(part.w_full(), ctx);
                    }
                    // Each part trims its outer margins; restore `.markdown-table`'s 1.5em
                    // where the table meets prose, as the unsplit document collapses them.
                    let gap = em(21.0);
                    part.w_full().mt(if i == 0 { 0.0 } else { gap }).mb(if i == last {
                        0.0
                    } else {
                        gap
                    })
                }))
        } else {
            let md = markdown_keyed(&m.text, m.streaming, 0, Vec::new());
            if ctx.hooks.bot_bubbles {
                md
            } else {
                prose(md, ctx)
            }
        }
    };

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
    if let Some(tile) = tile {
        body = body.on_intersection(
            IntersectionSpec::new().root(TRANSCRIPT_SCROLL).root_margin([
                MEDIA_LOOKAHEAD,
                0.0,
                MEDIA_LOOKAHEAD,
                0.0,
            ]),
            move |st: &mut AppState, entry, _| st.media_tile_near(&tile, "", entry.is_intersecting),
        );
    }
    if !m.streaming && m.kind == MessageKind::Text && !m.text.trim().is_empty() {
        let duration = ctx.turn_ms.get(&m.id).copied().filter(|ms| *ms >= 1_000).map(elapsed_label);
        body = body.child(prose(
            footer(
                ctx,
                format!("{p}footer-{}", m.id),
                &m.text,
                m.created_at.as_deref(),
                duration,
                false,
            ),
            ctx,
        ));
    }
    body
}

/// Splits a reply's source around its top-level tables, each part marked `true` for a
/// table. Tables in lists, quotes or code keep to the prose column, as Vue's
/// `.markdown-text > .markdown-table` selector does. Every part carries the reply's link
/// reference definitions, which draw nothing, so reference links resolve in any part.
/// Rune's Markdown has no footnotes.
fn breakout_parts(source: &str) -> Vec<(String, bool)> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    if !source.contains('|') {
        return Vec::new();
    }
    let mut tables = Vec::new();
    let mut depth = 0usize;
    // `rune_kit`'s block options.
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut events = Parser::new_ext(source, options).into_offset_iter();
    for (event, range) in events.by_ref() {
        match event {
            Event::Start(Tag::Table(_)) if depth == 0 => {
                tables.push(range);
                depth += 1;
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let definitions: String = events
        .reference_definitions()
        .iter()
        .map(|(_, def)| format!("{}\n\n", source[def.span.clone()].trim()))
        .collect();
    // Definitions go first: a part that ends inside an unclosed fence, as a streaming reply
    // can, would otherwise show them as code. A blank line ends each one before the part.
    let part = |range: std::ops::Range<usize>, wide: bool| {
        (format!("{definitions}{}", &source[range]), wide)
    };
    let mut parts = Vec::new();
    let mut at = 0;
    for table in tables {
        if !source[at..table.start].trim().is_empty() {
            parts.push(part(at..table.start, false));
        }
        parts.push(part(table.clone(), true));
        at = table.end;
    }
    if !parts.is_empty() && !source[at..].trim().is_empty() {
        parts.push(part(at..source.len(), false));
    }
    parts
}

fn copy_button(ctx: &Ctx<'_>, key: String, content: String, label: &str) -> El {
    copy_icon(ctx.hooks.copied_key == Some(key.as_str()), key, content, label)
}

/// A copy button that shows a tick while `copied`.
pub(super) fn copy_icon(copied: bool, key: String, content: String, label: &str) -> El {
    let c = ds::c();
    row()
        .key(key.clone())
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
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            st.shell.feedback = Some((crate::state::shell::Feedback::Copied(key.clone()), None));
            tx.copy(content.clone());
        })
        .child(if copied {
            motion::badge(icon(&icons::CHECK, 14.0).key("copied").color(c.primary))
        } else {
            icon(&icons::COPY, 14.0).color(c.text_muted)
        })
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
        let end = m
            .completed_at
            .as_deref()
            .and_then(iso_ms)
            .or_else(|| rows.get(i + 1).and_then(|n| n.created_at.as_deref()).and_then(iso_ms));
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
        if let Some(start) = prompt.and_then(|p| p.created_at.as_deref()).and_then(iso_ms)
            && end >= start
        {
            out.insert(reply.id.clone(), end - start);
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
        if let Some(f) = finished
            && end.is_none_or(|e| f > e)
        {
            end = Some(f);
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
    after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n')).unwrap_or(after)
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
        view_with(s, false)
    }

    fn phone_view(s: &AppState, _cx: &mut Cx<AppState>) -> El {
        view_with(s, true)
    }

    fn view_with(s: &AppState, mobile: bool) -> El {
        let items: Vec<TranscriptItem<'_>> = s
            .messages
            .iter()
            .map(|row| TranscriptItem {
                row,
                send: SendDelivery::Sent,
            })
            .collect();
        let style = ds::patterm_markdown_style(ds::patterm_kit());
        col().key("test-root").w_full().children(render_grouped(
            &items,
            &s.expanded_rows,
            &style,
            mobile,
            TranscriptHooks {
                native_owner: None,
                copied_key: s.shell.copied_key(),
                media: Some((s, &[])),
                cx: None,
                key_prefix: "",
                show_working_dot: true,
                bot_bubbles: false,
                tool_names: false,
                agent_messages: s.settings.appearance.conversation_agent_messages,
                breakout: ConversationBreakout::Off,
                prose_width: None,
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
        assert!(top(&rt, "reason-hdr-r1").is_some());
        assert!(top(&rt, "hdr-grp-r1").is_none());
    }

    #[test]
    fn an_acknowledged_message_opens_to_its_text_and_names_its_agent() {
        use patterm_protocol::conversation::{Message, Tool};
        let mut call = Tool::new("mcp__patterm__send_message");
        call.input = Some(serde_json::json!({
            "target_process_id": "process_7", "message": "Change of plan\n\nStop the badge work."
        }));
        call.state = Some(serde_json::json!({ "status": "completed" }));
        let message = Message {
            tool: Some(call),
            ..Message::new("m1", Role::Assistant, MessageKind::Tool, "\"ok\"")
        };
        let mut state = AppState::demo();
        state.sessions[1].process_id = "process_7".into();
        let name = state.sessions[1].title.clone();
        state.messages = vec![crate::state::chat_row::from_message(message, false)];
        state.expanded_rows.extend(["grp-m1".to_owned(), "m1".to_owned()]);
        let mut rt = Runtime::new(state, test_view, (1024.0, 4000.0), Env::new(true, 1.0));
        settle(&mut rt);
        let shows = |wanted: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains(wanted)))
        };
        assert!(shows("Stop the badge work."));
        assert!(shows(&format!("to {name}")));
        assert!(!shows("process_7"));
        assert!(!shows("\"ok\""));
    }

    #[test]
    fn a_summed_up_reply_can_be_read_in_full() {
        use patterm_protocol::conversation::{Message, Tool};
        let mut call = Tool::new("mcp__patterm__get_project_status");
        call.input = Some(serde_json::json!({}));
        call.state = Some(serde_json::json!({ "status": "completed" }));
        let reply = r#"{"current_process_id":"process_90","processes":[{"name":"Review"}]}"#;
        let message = Message {
            tool: Some(call),
            ..Message::new("s1", Role::Assistant, MessageKind::Tool, reply)
        };
        let mut rt = runtime(vec![crate::state::chat_row::from_message(message, false)]);
        rt.state.expanded_rows.extend(["grp-s1".to_owned(), "s1".to_owned()]);
        settle(&mut rt);
        let shows = |rt: &Runtime<AppState>, wanted: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains(wanted)))
        };
        assert!(shows(&rt, "Show full reply") && !shows(&rt, "process_90"));
        rt.state.toggle_row_expanded("full-s1");
        settle(&mut rt);
        assert!(shows(&rt, "Hide full reply") && shows(&rt, "process_90"));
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
    fn nested_subagents_render_every_generation() {
        let parent = ChatRow {
            tool_family: Some(ToolFamily::Task),
            is_subagent: true,
            ..tool("spawn", "Task")
        };
        let child = ChatRow {
            parent_id: Some("spawn".into()),
            tool_family: Some(ToolFamily::Read),
            tool_target: Some("deep.txt".into()),
            ..tool("child_tool", "Read")
        };
        let grandchild = ChatRow {
            id: "grandchild".into(),
            parent_id: Some("child_tool".into()),
            text: "deep child reply".into(),
            ..ChatRow::default()
        };
        let mut rt = runtime(vec![parent, child, grandchild]);
        assert!(top(&rt, "row-spawn").is_some());
        assert!(top(&rt, "row-child_tool").is_none());
        rt.update(|s, _| {
            s.toggle_row_expanded("spawn");
            s.toggle_row_expanded("child_tool");
        });
        settle(&mut rt);
        assert!(top(&rt, "subagent-spawn").is_some());
        assert!(top(&rt, "subagent-child_tool").is_some());
        let reply = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("sub-grandchild"))
            .expect("grandchild reply mounted");
        assert_eq!(reply.text.as_deref(), Some("deep child reply"));
    }

    #[test]
    fn orphan_child_output_is_labelled_fallback_not_parent_prose() {
        let orphan = ChatRow {
            id: "kid".into(),
            parent_id: Some("lost_spawn".into()),
            text: "private child output".into(),
            ..ChatRow::default()
        };
        let rt = runtime(vec![orphan]);
        assert!(top(&rt, "row-kid").is_none(), "child row is not parent prose");
        assert!(top(&rt, "subagent-fallback-kid").is_some(), "fallback detail mounted");
        let fallback_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("subagent-fallback-kid"))
            .unwrap();
        let label = fallback_el.label.unwrap_or_default();
        assert!(
            label.starts_with("Subagent output"),
            "fallback is labelled: {label:?}"
        );
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "private child output"));
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Subagent output") && t.contains("parent step not in view"))
        );
    }

    #[test]
    fn readable_native_child_is_isolated_behind_parent_link() {
        let mut state = AppState::demo();
        let session_id = state.selected_session_id.clone().unwrap();
        let session = state.sessions.iter_mut().find(|s| s.id == session_id).unwrap();
        session.native_agents = vec![Task {
            id: "child_1".into(),
            label: "Scout".into(),
            kind: Some("subagent".into()),
            status: TaskStatus::Running,
            detail: None,
            stoppable: false,
            stops_all: false,
            native_agent: Some(patterm_protocol::conversation::NativeAgent {
                parent_native_id: None,
                tool_ids: vec!["spawn".into()],
                readable: true,
            }),
        }];
        let mut grandchild = session.native_agents[0].clone();
        grandchild.id = "child_2".into();
        grandchild.native_agent.as_mut().unwrap().parent_native_id = Some("child_1".into());
        session.native_agents.insert(0, grandchild);
        let nested = native_index_from_state(&state, Some("child_1"));
        assert_eq!(nested.readable_for_tool("spawn").unwrap().id, "child_2");
        state.messages = vec![
            ChatRow {
                tool_family: Some(ToolFamily::Task),
                is_subagent: true,
                ..tool("spawn", "Task")
            },
            ChatRow {
                id: "child_row".into(),
                parent_id: Some("spawn".into()),
                text: "private child output".into(),
                ..ChatRow::default()
            },
        ];
        let mut rt = Runtime::new(state, test_view, (1024.0, 4000.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(top(&rt, "native-link-spawn").is_some());
        assert!(top(&rt, "row-child_row").is_none());
        let link = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("native-link-spawn"))
            .expect("parent link mounted");
        assert_eq!(link.label.as_deref(), Some("Open subagent Scout (Running)"));
        assert!(
            rt.elements().iter().all(|e| {
                !e.text.as_deref().is_some_and(|t| t.contains("private child output"))
            })
        );
        rt.click("native-link-spawn");
        settle(&mut rt);
        assert_eq!(rt.state.selected_native_agent(), Some("child_1"));
    }

    #[test]
    fn anchorless_readable_child_still_gets_one_parent_link() {
        let mut state = AppState::demo();
        let session_id = state.selected_session_id.clone().unwrap();
        let session = state.sessions.iter_mut().find(|s| s.id == session_id).unwrap();
        session.native_agents = vec![Task {
            id: "child_2".into(),
            label: "Reviewer".into(),
            kind: None,
            status: TaskStatus::Completed,
            detail: None,
            stoppable: false,
            stops_all: false,
            native_agent: Some(patterm_protocol::conversation::NativeAgent {
                parent_native_id: None,
                tool_ids: vec!["gone_spawn".into()],
                readable: true,
            }),
        }];
        state.messages = vec![
            ChatRow {
                id: "child_row".into(),
                parent_id: Some("gone_spawn".into()),
                text: "old child output".into(),
                ..ChatRow::default()
            },
            ChatRow {
                id: "child_row_2".into(),
                parent_id: Some("gone_spawn".into()),
                text: "more old child output".into(),
                ..ChatRow::default()
            },
        ];
        let mut rt = Runtime::new(state, test_view, (1024.0, 4000.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(top(&rt, "native-link-orphan-child_2").is_some());
        assert_eq!(
            rt.elements()
                .into_iter()
                .filter(|e| e.key.as_deref() == Some("native-link-orphan-child_2"))
                .count(),
            1
        );
        assert!(top(&rt, "row-child_row").is_none());
        assert!(top(&rt, "row-child_row_2").is_none());
        assert!(
            rt.elements()
                .iter()
                .all(|e| { !e.text.as_deref().is_some_and(|t| t.contains("old child output")) })
        );
        rt.click("native-link-orphan-child_2");
        settle(&mut rt);
        assert_eq!(rt.state.selected_native_agent(), Some("child_2"));
    }

    #[test]
    fn unreadable_native_child_keeps_labelled_fallback_detail() {
        let mut state = AppState::demo();
        let session_id = state.selected_session_id.clone().unwrap();
        let session = state.sessions.iter_mut().find(|s| s.id == session_id).unwrap();
        session.native_agents = vec![Task {
            id: "child_3".into(),
            label: "Local worker".into(),
            kind: None,
            status: TaskStatus::Failed,
            detail: None,
            stoppable: false,
            stops_all: false,
            native_agent: Some(patterm_protocol::conversation::NativeAgent {
                parent_native_id: None,
                tool_ids: vec!["spawn".into()],
                readable: false,
            }),
        }];
        state.messages = vec![
            ChatRow {
                tool_family: Some(ToolFamily::Task),
                is_subagent: true,
                ..tool("spawn", "Task")
            },
            ChatRow {
                id: "child_row".into(),
                parent_id: Some("spawn".into()),
                text: "unreadable child output".into(),
                ..ChatRow::default()
            },
        ];
        let mut rt = Runtime::new(state, test_view, (1024.0, 4000.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(top(&rt, "native-link-spawn").is_none());
        assert!(top(&rt, "row-child_row").is_none());
        rt.update(|s, _| s.toggle_row_expanded("spawn"));
        settle(&mut rt);
        assert!(top(&rt, "subagent-spawn").is_some(), "fallback detail mounted");
        let detail_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("subagent-spawn"))
            .unwrap();
        assert_eq!(
            detail_el.label.as_deref(),
            Some("Subagent steps · Local worker (Failed)")
        );
        assert!(top(&rt, "sub-child_row").is_some());
    }

    #[test]
    fn opening_a_tool_row_shows_its_block() {
        let mut shell = tool("s1", "Bash");
        shell.tool_family = Some(ToolFamily::Shell);
        shell.tool_command = Some("cargo test".into());
        shell.text = (1..=30).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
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
    fn multiline_shell_targets_summarise_on_one_line_and_keep_full_command() {
        let script = [
            "cat <<'EOF' > /tmp/patterm-heredoc.txt",
            "first line",
            "second  spaced line",
            "  indented",
            "EOF",
            "printf 'done\\n'",
        ]
        .join("\n");
        let expected = "cat <<'EOF' > /tmp/patterm-heredoc.txt first line second spaced line indented EOF printf 'done\\n'";
        assert_eq!(tool_summary(&script), expected);
        assert_eq!(tool_summary("a\r\nb\u{2028}c\u{0085}d\t e"), "a b c d e");
        assert_eq!(tool_summary("Bash\nTool"), "Bash Tool");

        let shell = |id: &str| {
            let mut row = tool(id, "Bash");
            row.tool_family = Some(ToolFamily::Shell);
            row.tool_running = true;
            row.tool_target = Some(script.clone());
            row.tool_command = Some(script.clone());
            row.tool_args = vec![format!("note with\nbreak and {}", "x".repeat(80))];
            row
        };
        let (shown, tip) = display_target(&shell("probe"));
        assert_eq!(shown, expected);
        assert_eq!(tip.as_deref(), Some(script.as_str()), "tooltip keeps the full target");

        // Build each runtime with an isolated TextSystem carrying the shipped fonts, so real
        // metrics are used without mutating the process-wide font collection other tests share.
        let runtime_with_text = |rows: Vec<ChatRow>, mobile: bool| -> Runtime<AppState> {
            let fonts: &'static [&'static [u8]] = rune_theme_opencode::FONTS;
            let families = rune_theme_opencode::FAMILIES;
            let text = {
                let _scope = rune::text::with_fonts(fonts, families);
                rune::text::TextSystem::new(fonts, families)
            };
            let mut state = AppState::demo();
            state.messages = rows;
            let (view, size): (fn(&AppState, &mut Cx<AppState>) -> El, (f32, f32)) = if mobile {
                (phone_view, (390.0, 4000.0))
            } else {
                (test_view, (1024.0, 4000.0))
            };
            let mut rt = Runtime::with_text(state, view, size, Env::new(true, 1.0), text);
            settle(&mut rt);
            rt
        };
        let check_row = |rt: &mut Runtime<AppState>, id: &str, width: f32| {
            let element = |key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                    .unwrap_or_else(|| panic!("{key} mounted at {width}"))
            };
            let header = element(&format!("tool-hdr-{id}"));
            let title = element(&format!("tool-title-{id}"));
            let target = element(&format!("tool-target-{id}"));
            let arg = element(&format!("tool-arg-{id}-0"));
            assert_eq!(title.text.as_deref(), Some("Bash"));
            assert_eq!(target.text.as_deref(), Some(expected));
            assert_eq!(target.text.as_deref().unwrap().lines().count(), 1);
            assert!(
                target.text_cut,
                "long heredoc target ends with an ellipsis at {width}"
            );
            assert!(
                target.target[3] <= 20.5,
                "target is one line tall at {width}: {:?}",
                target.target
            );
            assert!(
                header.target[3] <= 30.0,
                "tool row stays compact at {width}: {:?}",
                header.target
            );
            let center = |r: [f32; 4]| r[1] + r[3] / 2.0;
            assert!(
                (center(title.target) - center(header.target)).abs() <= 0.8
                    && (center(target.target) - center(header.target)).abs() <= 0.8,
                "title, spinner and target share the header's centre at {width}"
            );
            assert_eq!(
                arg.text.as_deref().map(|text| text.lines().count()),
                Some(1),
                "meta argument stays on one line at {width}"
            );
            assert!(
                arg.target[3] <= 16.5,
                "argument one meta line tall at {width}: {:?}",
                arg.target
            );
            assert!(target.target[0] >= 0.0 && target.target[0] + target.target[2] <= width + 0.5);
        };

        // Standalone tool row: no group, opened directly to exercise command and copy.
        let standalone = shell("s1");
        let child = ChatRow {
            parent_id: Some("s1".into()),
            ..tool("c1", "Read")
        };
        for mobile in [false, true] {
            let mut rt = runtime_with_text(vec![standalone.clone(), child.clone()], mobile);
            let width = if mobile { 390.0 } else { 1024.0 };
            assert!(top(&rt, "tool-hdr-s1").is_some(), "standalone row mounted");
            check_row(&mut rt, "s1", width);

            rt.update(|s, _| s.toggle_row_expanded("s1"));
            settle(&mut rt);
            assert!(top(&rt, "tool-cmd-s1").is_some());
            assert!(
                rt.elements().into_iter().any(|e| {
                    e.text.as_deref().is_some_and(|text| {
                        text.contains("second  spaced line") && text.contains('\n')
                    })
                }),
                "expanded command shows the original multiline script at {width}"
            );
            let clipboard = rune::clipboard::memory();
            rt.use_clipboard(&clipboard);
            rt.click("copy-cmd-s1");
            settle(&mut rt);
            assert_eq!(
                clipboard.text().unwrap().as_str(),
                script.as_str(),
                "Copy command keeps the full multiline script"
            );
            assert_eq!(rt.state.messages[0].tool_command.as_deref(), Some(script.as_str()));
            assert_eq!(rt.state.messages[0].tool_target.as_deref(), Some(script.as_str()));
        }

        // Grouped: open "Using 2 Bash" and check its collapsed running Bash row.
        let second = {
            let mut row = tool("g2", "Bash");
            row.tool_family = Some(ToolFamily::Shell);
            row.tool_target = Some("echo second".into());
            row.tool_command = Some("echo second".into());
            row
        };
        for mobile in [false, true] {
            let mut rt = runtime_with_text(vec![shell("g1"), second.clone()], mobile);
            let width = if mobile { 390.0 } else { 1024.0 };
            rt.update(|s, _| s.toggle_row_expanded("grp-g1"));
            settle(&mut rt);
            assert!(top(&rt, "steps-grp-g1").is_some(), "group open at {width}");
            check_row(&mut rt, "g1", width);
            assert!(
                top(&rt, "tool-cmd-g1").is_none(),
                "the individual row stays collapsed"
            );
        }
    }

    #[test]
    fn group_summary_counts_titles_in_order() {
        let a = tool("a", "Read");
        let b = tool("b", "Read");
        let mut e = tool("e", "Edit");
        e.tool_failed = true;
        let c = tool("c", "Read");
        let (label, full, failed) = group_summary(&[&a, &b, &e, &c], false);
        assert_eq!(label, "3 Read, Edit");
        assert_eq!(full, label);
        assert_eq!(failed, 1);

        // Tool names: skills and MCP tools carry their names only when the setting is on;
        // the tooltip always names them (`transcriptToolGroupSummary`, `groupName`).
        let mut mcp = tool("m", "MCP");
        mcp.tool_family = Some(ToolFamily::Mcp);
        mcp.tool_target = Some("railway: list_projects".into());
        let mut mcp2 = mcp.clone();
        mcp2.tool_target = Some("erode: list_issues".into());
        let mut skill = tool("s", "Skill");
        skill.tool_family = Some(ToolFamily::Skill);
        skill.tool_target = Some("pr-writing".into());
        let mut spawn = tool("sa", "Spawn Agent");
        spawn.tool_family = Some(ToolFamily::Mcp);
        spawn.tool_target = Some("Reviewer: PR 1".into());
        let rows = [&mcp, &spawn, &mcp2, &skill, &a];
        let (off, full, _) = group_summary(&rows, false);
        assert_eq!(off, "2 MCP, Spawn Agent, Skill, Read");
        assert_eq!(
            full,
            "2 MCP (list_projects, list_issues), Spawn Agent, Skill (pr-writing), Read"
        );
        assert_eq!(group_summary(&rows, true).0, full);
    }

    #[test]
    fn breakout_splits_only_top_level_tables() {
        let src = "Intro\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nAfter\n\n- | x |\n";
        let parts = breakout_parts(src);
        let shown: Vec<_> = parts.iter().map(|(part, wide)| (part.trim(), *wide)).collect();
        assert_eq!(shown[0], ("Intro", false));
        assert!(shown[1].0.starts_with("| a | b |") && shown[1].1);
        assert!(shown[2].0.starts_with("After") && !shown[2].1);
        assert_eq!(shown.len(), 3);
        assert!(breakout_parts("No tables | here").is_empty());
        assert!(breakout_parts("```\n| a |\n|---|\n```").is_empty());
        // Code spans and fences around a table stay with their prose.
        let code = "Run `a | b`:\n\n```sh\nx | y\n```\n\n| a |\n|---|\n| 1 |\n";
        let parts = breakout_parts(code);
        assert_eq!(parts.len(), 2);
        assert!(parts[0].0.contains("```sh\nx | y\n```") && !parts[0].1);
        assert!(parts[1].1);
        // Reference links resolve in every part: each carries the definitions.
        let linked = "See [the docs][d].\n\n| a |\n|---|\n| [x][d] |\n\nMore [docs][d].\n\n[d]: https://example.com \"Docs\"\n";
        let parts = breakout_parts(linked);
        assert_eq!(
            parts.iter().map(|(_, wide)| *wide).collect::<Vec<_>>(),
            [false, true, false]
        );
        for (part, _) in &parts {
            use pulldown_cmark::{Event, Options, Parser, Tag};
            let linked = Parser::new_ext(part, Options::ENABLE_TABLES).any(|event| {
                matches!(event, Event::Start(Tag::Link { dest_url, .. }) if &*dest_url == "https://example.com")
            });
            assert!(linked, "{part:?}");
        }
        // A streaming reply's unclosed fence after a table keeps only its own text as code.
        let streaming =
            "[d]: https://example.com\n\n| a |\n|---|\n| [x][d] |\n\nAfter\n\n```sh\necho hi\n";
        let parts = breakout_parts(streaming);
        let tail = &parts.last().expect("the fence part").0;
        use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
        let (mut code, mut inside) = (String::new(), false);
        for event in Parser::new(tail) {
            match event {
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => inside = true,
                Event::End(TagEnd::CodeBlock) => inside = false,
                Event::Text(text) if inside => code.push_str(&text),
                _ => {}
            }
        }
        assert_eq!(code, "echo hi\n", "{tail:?}");
    }

    #[test]
    fn durations_and_output_helpers_match_vue() {
        assert_eq!(format_tool_duration(1_234), "1.2s");
        assert_eq!(format_tool_duration(65_000), "1m 5s");
        assert_eq!(elapsed_label(185_000), "3m 05s");
        assert_eq!(
            duration_ms(Some("2026-12-11T10:00:00.250Z"), Some("2026-12-11T10:00:01.750Z")),
            Some(1_500)
        );
        let out = (1..=20).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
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
                timer: None,
            },
            ..ChatRow::default()
        };
        let report = "[report from process_1: completed]\nDone\n\n[Patterm timer timer_0123456789ab (CI): condition met]\n- process_1";
        let with_timer = ChatRow {
            id: "t".into(),
            role: Role::User,
            text: report.into(),
            sender: crate::state::chat_row::sender_of(report),
            ..ChatRow::default()
        };
        let mut rt = runtime(vec![patterm, agent, with_timer]);
        assert!(top(&rt, "patterm-hdr-p").is_some());
        assert!(top(&rt, "agent-body-g").is_none(), "hidden unless the setting is on");
        assert!(top(&rt, "agent-body-t").is_none());
        assert!(top(&rt, "patterm-hdr-t").is_some(), "its timer still shows");
        rt.update(|s, _| s.settings.appearance.conversation_agent_messages = true);
        settle(&mut rt);
        assert!(top(&rt, "agent-body-t").is_some());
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
        assert!(has_footer(&items[0], true));
        assert!(has_footer(&items[1], true));
        assert!(!has_footer(&items[2], true));
    }

    // ── Highlighted code & inline diffs ──────────────────────────────────────

    #[test]
    fn languages_come_from_file_names() {
        let cases = [
            ("/repo/src/main.rs", Some("rust")),
            ("app.ts", Some("typescript")),
            ("lib/a.js", Some("javascript")),
            ("Comp.vue", Some("vue")),
            ("package.json", Some("json")),
            ("Cargo.toml", Some("toml")),
            ("ci.yaml", Some("yaml")),
            ("README.md", Some("markdown")),
            ("a.css", Some("css")),
            ("index.html", Some("html")),
            ("x.py", Some("python")),
            ("q.sql", Some("sql")),
            ("main.go", Some("go")),
            ("a.c", Some("c")),
            ("a.cpp", Some("cpp")),
        ];
        for (path, lang) in cases {
            assert_eq!(code_lang(Some(path)), lang, "{path}");
        }
        assert!(code_lang(Some("run.sh")).is_some());
        assert_eq!(code_lang(Some("notes.txt")), None);
        assert_eq!(code_lang(Some("LICENSE")), None);
        assert_eq!(code_lang(None), None);
    }

    #[test]
    fn line_spans_colour_each_line_and_carry_comments_across_lines() {
        let theme = ds::kit::patterm_syntax_theme();
        let lines = [
            "fn main() {",
            "    /* one",
            "    two */ let x = \"s\";",
            "}",
        ];
        let spans = line_spans(&lines, Some("rust"));
        assert_eq!(spans.len(), 4);
        let kw = spans[0]
            .iter()
            .find(|s| s.start == 0 && s.end >= 2)
            .unwrap_or_else(|| panic!("fn keyword: {spans:?}"));
        assert_eq!(kw.color, Some(theme.color(syntax::Syntax::Keyword)));
        // The comment opened on line 2 still colours line 3's first word.
        let comment = theme.color(syntax::Syntax::Comment);
        assert!(spans[1].iter().any(|s| s.color == Some(comment)));
        assert!(spans[2].iter().any(|s| s.start <= 4 && s.end >= 7 && s.color == Some(comment)));
        assert!(spans[2].iter().any(|s| s.color == Some(theme.color(syntax::Syntax::String))));
        // Every span stays inside its own line.
        for (line, s) in lines.iter().zip(&spans) {
            assert!(s.iter().all(|sp| (sp.end as usize) <= line.len() && sp.start < sp.end));
        }
        // Plain text, unknown languages and very long lines stay uncoloured.
        assert!(line_spans(&lines, None).iter().all(Vec::is_empty));
        assert!(line_spans(&lines, Some("no-such-lang")).iter().all(Vec::is_empty));
        let long = format!("let s = \"{}\";", "a".repeat(HIGHLIGHT_MAX_LINE));
        assert!(line_spans(&[long.as_str(), "let y = 1;"], Some("rust"))[0].is_empty());
        assert!(!shell_spans("cargo test --release | grep -c ok").is_empty());
        assert!(!json_spans("{\n  \"a\": 1\n}").is_empty());
        assert!(json_spans("plain words").is_empty());
    }

    #[test]
    fn unified_hunks_parse_with_recounted_headers() {
        // Counts are wrong (`,9`); the body decides them.
        let patch = "@@ -10,9 +10,9 @@ fn run()\n ctx\n-let n = 1;\n+let n = 2;\n+extra\n\\ No newline at end of file";
        let files = parse_patch(patch, Some("/repo/src/a.rs"));
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(f.path.as_deref(), Some("/repo/src/a.rs"));
        assert_eq!((f.additions, f.deletions), (2, 1));
        let h = &f.hunks[0];
        assert!(h.numbered);
        assert_eq!(h.hunk.section, "fn run()");
        assert_eq!(
            (h.hunk.old_start, h.hunk.old_count, h.hunk.new_start, h.hunk.new_count),
            (10, 2, 10, 3)
        );
        let kinds: Vec<_> = h.hunk.lines.iter().map(|l| l.kind).collect();
        use kdiff::LineKind::*;
        assert_eq!(kinds, [Context, Removed, Added, Added]);
        assert_eq!((h.hunk.lines[0].old, h.hunk.lines[0].new), (Some(10), Some(10)));
        assert_eq!((h.hunk.lines[1].old, h.hunk.lines[1].new), (Some(11), None));
        assert_eq!((h.hunk.lines[3].old, h.hunk.lines[3].new), (None, Some(12)));
        assert!(h.hunk.lines[3].no_newline);
        // Rust colours reach the hunk's lines.
        assert!(!h.spans[1].is_empty());

        assert!(parse_patch("", None).is_empty());
        assert!(parse_patch("\n\n", Some("a.rs")).is_empty());
    }

    #[test]
    fn unnumbered_and_bare_patches_still_parse() {
        // Codex `apply_patch`: a file line and `@@` with no numbers.
        let codex =
            "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-old()\n+new()\n*** End Patch";
        let files = parse_patch(codex, None);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path.as_deref(), Some("src/lib.rs"));
        assert!(!files[0].hunks[0].numbered);
        assert_eq!(files[0].hunks[0].hunk.lines.len(), 2);

        // Bare change lines with no header at all.
        let bare = "-a\n+b\n c";
        let files = parse_patch(bare, Some("x.txt"));
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].additions, files[0].deletions), (1, 1));
        assert!(!files[0].hunks[0].numbered);

        // Several files, each named by its git header.
        let multi = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b.ts b/b.ts\n--- a/b.ts\n+++ b/b.ts\n@@ -3,2 +3,1 @@\n-p\n-q\n+r";
        let files = parse_patch(multi, Some("ignored.md"));
        let names: Vec<_> = files.iter().map(|f| f.path.clone().unwrap()).collect();
        assert_eq!(names, ["a.rs", "b.ts"]);
        assert_eq!((files[1].additions, files[1].deletions), (1, 2));
    }

    #[test]
    fn paired_lines_mark_their_changed_words() {
        let files = parse_patch(
            "@@ -1 +1 @@\n-const MAX_RETRIES = 3;\n+const MAX_ATTEMPTS = 5;",
            Some("a.ts"),
        );
        let lines = &files[0].hunks[0].hunk.lines;
        let (old, new) = (&lines[0], &lines[1]);
        assert_eq!(old.pair, Some(1));
        assert_eq!(new.pair, Some(0));
        let changed = |l: &kdiff::Line| -> Vec<String> {
            l.changes.iter().map(|r| l.text[r.clone()].to_owned()).collect()
        };
        assert_eq!(changed(old), ["MAX_RETRIES = 3"]);
        assert_eq!(changed(new), ["MAX_ATTEMPTS = 5"]);
        // An unpaired added line marks nothing.
        let files = parse_patch("@@ -1,0 +1 @@\n+fresh", None);
        assert!(files[0].hunks[0].hunk.lines[0].changes.is_empty());
    }

    fn edit_row(id: &str) -> ChatRow {
        ChatRow {
            tool_family: Some(ToolFamily::Edit),
            tool_target: Some("lib.rs".into()),
            tool_full_path: Some("/repo/src/lib.rs".into()),
            tool_patch: Some(
                "@@ -1,3 +1,3 @@\n fn main() {\n-    let n = 1;\n+    let n = 2;\n }".into(),
            ),
            tool_diff_add: Some(1),
            tool_diff_del: Some(1),
            text: String::new(),
            ..tool(id, "Edit")
        }
    }

    fn open_rows(rt: &mut Runtime<AppState>, id: &str) {
        let (grp, id) = (format!("grp-{id}"), id.to_owned());
        rt.update(move |s, _| {
            s.toggle_row_expanded(&grp);
            s.toggle_row_expanded(&id);
        });
        settle(rt);
    }

    #[test]
    fn each_code_block_in_a_reply_copies_its_own_code() {
        let row = |text: &str| ChatRow {
            id: "r".into(),
            role: Role::Assistant,
            kind: MessageKind::Text,
            text: text.into(),
            ..ChatRow::default()
        };
        let mut rt = runtime(vec![row(
            "```sh\necho one\n```\n\n```sh\necho two\n```\n\n```diff\n-old\n+new\n```",
        )]);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        for (key, copied) in [
            ("reply-r-0-code-1", "echo two"),
            ("reply-r-0-diff-0", "-old\n+new"),
        ] {
            let [x, y, w, h] = rect(&rt, key);
            rt.pointer_down(x + w / 2.0, y + h / 2.0);
            rt.pointer_up(x + w / 2.0, y + h / 2.0);
            settle(&mut rt);
            assert_eq!(rt.state.shell.copied_key(), Some(key));
            assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(copied));
        }
    }

    #[test]
    fn edit_rows_draw_a_unified_diff_that_splits_on_desktop() {
        let mut rt = runtime(vec![edit_row("e1")]);
        open_rows(&mut rt, "e1");
        assert!(top(&rt, "tool-patch-e1").is_some());
        assert!(top(&rt, "patch-e1-hunk-0-0").is_some());
        let rows: Vec<f32> = (0..4)
            .map(|i| top(&rt, &format!("patch-e1-l-0-0-{i}")).unwrap_or_else(|| panic!("line {i}")))
            .collect();
        assert!(rows.windows(2).all(|w| w[0] < w[1]), "{rows:?}");
        // A lone file has no file bar; the row header names it.
        assert!(top(&rt, "patch-e1-file-0").is_none());
        assert!(top(&rt, "split-btn-e1").is_some());

        rt.update(|s, _| s.toggle_row_expanded("split-e1"));
        settle(&mut rt);
        // The removed and added lines now share one row, keyed by the removed line.
        let pair = top(&rt, "patch-e1-l-0-0-1").expect("paired row");
        assert!(top(&rt, "patch-e1-l-0-0-2").is_none());
        assert!(pair > top(&rt, "patch-e1-l-0-0-0").unwrap());
    }

    fn phone_runtime(rows: Vec<ChatRow>) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.messages = rows;
        let mut rt = Runtime::new(state, phone_view, (390.0, 4000.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn phone_diffs_stay_unified_and_inside_the_viewport() {
        let mut multi = edit_row("e2");
        multi.tool_patch = Some(
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b.ts b/b.ts\n--- a/b.ts\n+++ b/b.ts\n@@ -3 +3 @@\n-const a = 1;\n+const a = 2;".into(),
        );
        let mut rt = phone_runtime(vec![multi]);
        open_rows(&mut rt, "e2");
        rt.update(|s, _| s.toggle_row_expanded("split-e2"));
        settle(&mut rt);
        assert!(top(&rt, "split-btn-e2").is_none());
        // Two files: each gets its bar, and the rows stay unified despite the split flag.
        assert!(top(&rt, "patch-e2-file-0").is_some());
        assert!(top(&rt, "patch-e2-file-1").is_some());
        assert!(top(&rt, "patch-e2-l-1-0-1").is_some());
        for key in ["tool-patch-e2", "patch-e2-l-0-0-0", "patch-e2-l-1-0-1"] {
            let [x, _, w, _] = rect(&rt, key);
            assert!(x >= 0.0 && x + w <= 390.5, "{key} at {x}+{w}");
        }
    }

    #[test]
    fn read_output_and_commands_render_highlighted() {
        let mut read = tool("r1", "Read");
        read.tool_family = Some(ToolFamily::Read);
        read.tool_target = Some("main.rs".into());
        read.text = "1\tfn main() {\n2\t    println!(\"hi\");\n3\t}\n".into();
        let mut shell = tool("s1", "Bash");
        shell.tool_family = Some(ToolFamily::Shell);
        shell.tool_command = Some("cargo test -p patterm-ui 2>&1 | tail".into());
        for (mut rt, width) in [
            (runtime(vec![read.clone(), shell.clone()]), 1024.0),
            (phone_runtime(vec![read, shell]), 390.0),
        ] {
            open_rows(&mut rt, "r1");
            rt.update(|s, _| s.toggle_row_expanded("s1"));
            settle(&mut rt);
            assert!(top(&rt, "tool-lines-r1-2").is_some());
            assert!(top(&rt, "tool-cmd-s1").is_some());
            let [x, _, w, _] = rect(&rt, "tool-lines-r1-1");
            assert!(x + w <= width + 0.5);
        }
    }

    #[test]
    fn clicking_and_tapping_mention_chips_opens_agents_bots_and_running_terminals() {
        use crate::state::Tab;
        use crate::state::shell::MobileSection;
        use crate::state::types::{MobileScreen, ProcessEntry};
        use rune::TouchPhase;

        let setup = |state: &mut AppState| {
            let mut other_proj = state.projects[0].clone();
            other_proj.id = "proj_other".into();
            other_proj.name = "Other".into();
            state.projects.push(other_proj);

            let home_proj = state.projects[0].id.clone();
            state.selected_project_id = Some(home_proj.clone());
            state.selected_session_id = Some(state.sessions[0].id.clone());
            state.sessions[0].process_id = "process_1".into();

            let mut live_agent = state.sessions[1].clone();
            live_agent.id = "sess_live".into();
            live_agent.project_id = home_proj.clone();
            live_agent.process_id = "process_10".into();
            live_agent.title = "Live reviewer".into();
            live_agent.status = "running".into();

            let mut ended_agent = state.sessions[1].clone();
            ended_agent.id = "sess_ended".into();
            ended_agent.project_id = home_proj.clone();
            ended_agent.process_id = "process_11".into();
            ended_agent.title = "Ended reviewer".into();
            ended_agent.status = "exited".into();

            let mut other_agent = state.sessions[1].clone();
            other_agent.id = "sess_other".into();
            other_agent.project_id = "proj_other".into();
            other_agent.process_id = "process_12".into();
            other_agent.title = "Check https://example.com/pr/1".into();
            other_agent.status = "running".into();

            state.sessions.extend([live_agent, ended_agent, other_agent]);

            let bot = state
                .bots
                .bots
                .iter_mut()
                .find(|b| b.id == "assistant")
                .expect("demo assistant bot");
            bot.process_id = Some("process_13".into());

            state.processes.push(ProcessEntry {
                id: "process_14".into(),
                owner_process_id: None,
                project_id: "proj_other".into(),
                name: "dev-server".into(),
                command: "pnpm dev".into(),
                status: "running".into(),
                activity: crate::activity::AgentActivity::Working,
                pty_process_id: "pty_14".into(),
                worktree_id: None,
                host: None,
            });
            state.processes.push(ProcessEntry {
                id: "process_15".into(),
                owner_process_id: None,
                project_id: home_proj,
                name: "stopped-job".into(),
                command: "cargo test".into(),
                status: "exited".into(),
                activity: crate::activity::AgentActivity::Dead,
                pty_process_id: "pty_15".into(),
                worktree_id: None,
                host: None,
            });
        };

        let find_button = |rt: &Runtime<AppState>, label: &str| {
            rt.elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && e.role == "button"
                        && e.label.as_deref() == Some(label)
                        && e.rect[2] > 0.0
                })
                .map(|e| e.rect)
        };
        let click_rect = |rt: &mut Runtime<AppState>, r: [f32; 4]| {
            let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
            rt.pointer_move(cx, cy);
            rt.pointer_down(cx, cy);
            rt.pointer_up(cx, cy);
            settle(rt);
        };
        let tap_rect = |rt: &mut Runtime<AppState>, r: [f32; 4]| {
            let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
            rt.touch(1, TouchPhase::Started, cx, cy, 1.0);
            rt.frame(1.0 / 60.0);
            rt.touch(1, TouchPhase::Ended, cx, cy, 1.05);
            settle(rt);
        };

        let load_fonts = |rt: &mut Runtime<AppState>| {
            for &font in rune_theme_opencode::FONTS {
                rt.add_font(font);
            }
            let (sans, mono) = rune_theme_opencode::FAMILIES;
            rt.set_font_families(sans, mono);
        };

        let body = "Ask process_10, process_11, process_12, process_13, process_14, process_15, [patterm_preset:Opus deep] and https://example.com";

        let user_row = ChatRow {
            id: "u1".into(),
            role: Role::User,
            kind: MessageKind::Text,
            text: body.into(),
            ..ChatRow::default()
        };
        let reset = |rt: &mut Runtime<AppState>, row: &ChatRow| {
            let row = row.clone();
            rt.update(move |s, _| {
                s.tab = Tab::Conversation;
                s.selected_project_id = Some(s.projects[0].id.clone());
                s.selected_session_id = Some(s.sessions[0].id.clone());
                s.messages = vec![row];
            });
            settle(rt);
        };

        // 1. User message mention pills + URL links.
        let mut rt = runtime(vec![user_row.clone()]);
        load_fonts(&mut rt);
        rt.update(|s, _| setup(s));
        settle(&mut rt);

        assert!(
            find_button(&rt, "stopped-job").is_none(),
            "ended terminal is not a link"
        );
        assert!(find_button(&rt, "Opus deep").is_none(), "launch chip is not a link");

        let r_live = find_button(&rt, "Live reviewer").expect("live agent pill link");
        click_rect(&mut rt, r_live);
        assert_eq!(rt.state.tab, Tab::Conversation);
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_live"));

        reset(&mut rt, &user_row);
        let r_ended = find_button(&rt, "Ended reviewer").expect("ended agent pill link");
        click_rect(&mut rt, r_ended);
        assert_eq!(rt.state.tab, Tab::Conversation);
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_ended"));

        // Agent whose title contains an https:// URL stays a mention link, not an external URL.
        reset(&mut rt, &user_row);
        let r_other =
            find_button(&rt, "Check https://example.com/pr/1").expect("cross-project agent pill");
        click_rect(&mut rt, r_other);
        assert_eq!(rt.state.tab, Tab::Conversation);
        assert_eq!(rt.state.selected_project_id.as_deref(), Some("proj_other"));
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_other"));

        reset(&mut rt, &user_row);
        let r_bot = find_button(&rt, "Patterm Assistant").expect("bot pill link");
        click_rect(&mut rt, r_bot);
        assert_eq!(rt.state.tab, Tab::Bots);
        assert_eq!(rt.state.bots.selected_bot_id.as_deref(), Some("assistant"));

        reset(&mut rt, &user_row);
        let r_term = find_button(&rt, "dev-server").expect("running terminal pill link");
        click_rect(&mut rt, r_term);
        assert_eq!(rt.state.tab, Tab::Terminal);
        assert_eq!(rt.state.selected_project_id.as_deref(), Some("proj_other"));
        assert_eq!(rt.state.selected_pty_id.as_deref(), Some("pty_14"));

        // Mobile touch tap and secondary-press isolation for user pills vs external URLs.
        let mut phone = phone_runtime(vec![ChatRow {
            id: "u-phone".into(),
            role: Role::User,
            kind: MessageKind::Text,
            text: "Check process_10 and https://example.com".into(),
            ..ChatRow::default()
        }]);
        load_fonts(&mut phone);
        phone.update(|s, _| {
            setup(s);
            s.mobile_screen = MobileScreen::Detail;
        });
        settle(&mut phone);
        let r_mention = find_button(&phone, "Live reviewer").expect("mobile mention pill");
        let (mx, my) = (r_mention[0] + r_mention[2] * 0.5, r_mention[1] + r_mention[3] * 0.5);
        phone.secondary_down(mx, my);
        phone.secondary_up(mx, my);
        settle(&mut phone);
        assert_eq!(
            phone.state.link_menu, None,
            "mention pill must not open URL link sheet"
        );
        let r_url = phone
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting && e.role == "link" && e.key.as_deref() == Some("https://example.com")
            })
            .expect("standalone URL link")
            .rect;
        let (ux, uy) = (r_url[0] + r_url[2] * 0.5, r_url[1] + r_url[3] * 0.5);
        phone.secondary_down(ux, uy);
        phone.secondary_up(ux, uy);
        settle(&mut phone);
        assert_eq!(phone.state.link_menu.as_deref(), Some("https://example.com"));
        phone.update(|s, _| s.link_menu = None);
        settle(&mut phone);
        tap_rect(&mut phone, r_mention);
        assert_eq!(phone.state.selected_session_id.as_deref(), Some("sess_live"));
        assert_eq!(phone.state.mobile_screen, MobileScreen::Detail);
        assert_eq!(phone.state.shell.mobile_section, MobileSection::Threads);

        // 2. Assistant reply Markdown inline mention chips.
        let reply_row = ChatRow {
            id: "a1".into(),
            role: Role::Assistant,
            kind: MessageKind::Text,
            text: body.into(),
            ..ChatRow::default()
        };
        let mut rt = runtime(vec![reply_row.clone()]);
        load_fonts(&mut rt);
        rt.update(|s, _| setup(s));
        settle(&mut rt);

        assert!(
            find_button(&rt, "stopped-job").is_none(),
            "ended terminal chip is inert"
        );
        assert!(find_button(&rt, "Opus deep").is_none(), "launch chip is inert");

        let r_live = find_button(&rt, "Live reviewer").expect("reply live agent chip");
        click_rect(&mut rt, r_live);
        assert_eq!(rt.state.tab, Tab::Conversation);
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_live"));

        reset(&mut rt, &reply_row);
        let r_other =
            find_button(&rt, "Check https://example.com/pr/1").expect("reply other-project chip");
        click_rect(&mut rt, r_other);
        assert_eq!(rt.state.selected_project_id.as_deref(), Some("proj_other"));
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_other"));

        reset(&mut rt, &reply_row);
        let r_bot = find_button(&rt, "Patterm Assistant").expect("reply bot chip");
        click_rect(&mut rt, r_bot);
        assert_eq!(rt.state.tab, Tab::Bots);
        assert_eq!(rt.state.bots.selected_bot_id.as_deref(), Some("assistant"));

        reset(&mut rt, &reply_row);
        let r_term = find_button(&rt, "dev-server").expect("reply running terminal chip");
        click_rect(&mut rt, r_term);
        assert_eq!(rt.state.tab, Tab::Terminal);
        assert_eq!(rt.state.selected_project_id.as_deref(), Some("proj_other"));
        assert_eq!(rt.state.selected_pty_id.as_deref(), Some("pty_14"));

        // When a running terminal exits, Markdown cache key invalidates and the chip turns inert.
        reset(&mut rt, &reply_row);
        rt.update(|s, _| {
            if let Some(p) = s.processes.iter_mut().find(|p| p.id == "process_14") {
                p.status = "exited".into();
            }
        });
        settle(&mut rt);
        assert!(
            find_button(&rt, "dev-server").is_none(),
            "exited terminal must stop acting as a button"
        );

        // Mobile touch tap on an assistant reply mention chip.
        let mut phone = phone_runtime(vec![ChatRow {
            id: "a-phone".into(),
            role: Role::Assistant,
            kind: MessageKind::Text,
            text: "See process_10 for the diff.".into(),
            ..ChatRow::default()
        }]);
        load_fonts(&mut phone);
        phone.update(|s, _| {
            setup(s);
            s.mobile_screen = MobileScreen::Detail;
        });
        settle(&mut phone);
        let r_reply_chip = find_button(&phone, "Live reviewer").expect("mobile reply chip");
        tap_rect(&mut phone, r_reply_chip);
        assert_eq!(phone.state.selected_session_id.as_deref(), Some("sess_live"));
        assert_eq!(phone.state.mobile_screen, MobileScreen::Detail);
    }
}
