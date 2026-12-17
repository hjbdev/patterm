//! `IntegratedTaskDrawer.vue`: an `absolute inset-0` panel over the conversation (below its
//! context header) with an `h-11` bordered header — Back, the drill breadcrumbs, the status
//! icon, the `14/440` title, the muted kind and Stop — over the task's output: a paged
//! subagent transcript, a shell's text tail, a workflow run (`IntegratedWorkflowView.vue`) or
//! a swarm board (`IntegratedBoardView.vue`). State and reads live in `state::task_drawer`.

use patterm_protocol::conversation::TaskStatus;
use rune::{Color, El, LoopSpec, ScrollSpec, TextStyle, col, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components::transcript::{self, SendDelivery, TranscriptHooks, TranscriptItem};
use crate::ds::{r, sz, ty};
use crate::motion;
use crate::state::AppState;
use crate::state::task_drawer::{
    Board, BoardMember, DrillTarget, OutputFormat, Workflow, WorkflowAgent, format_duration,
    format_number, status_word,
};
use crate::state::types::ConnState;
use crate::theme::{self, icons};
use crate::views::conversation_cards::{Tone, button, task_preview, task_status_icon};

/// The `max-w-[var(--patterm-conversation-max-width)]` reading column.
fn column() -> El {
    col()
        .w_full()
        .min_w(0.0)
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .px(16.0)
}

/// The drawer's header icon: Vue spins while `active`, then X, a check or a small circle.
fn drawer_status_icon(active: bool, status: TaskStatus) -> El {
    let c = theme::c();
    if active {
        icon(&icons::LOADER_CIRCLE, 14.0)
            .color(c.primary)
            .looping(LoopSpec::rotation(1.1))
            .a11y_hidden()
    } else {
        match status {
            TaskStatus::Failed => icon(&icons::CLOSE, 14.0).color(c.danger).a11y_hidden(),
            TaskStatus::Completed => icon(&icons::CHECK, 14.0).color(c.text_muted).a11y_hidden(),
            _ => icon(&icons::CIRCLE, 10.0).color(c.text_muted).w(14.0).a11y_hidden(),
        }
    }
}

fn slash() -> El {
    text("/")
        .font(ty::caption())
        .color(theme::c().text_muted.alpha(0.60))
        .a11y_hidden()
}

/// A breadcrumb: `max-w-[10rem] truncate text-xs text-muted-foreground hover:text-foreground`.
fn crumb(key: String, label: &str, length: usize) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .focusable(true)
        .label(label.to_owned())
        .max_w(160.0)
        .min_w(0.0)
        .shrink()
        .center_y()
        .on_press(move |st: &mut AppState| st.task_drawer_drill_to(length))
        .child(
            text(task_preview(label))
                .font(ty::caption())
                .color(c.text_muted)
                .truncate(),
        )
}

/// A shadcn `Badge`: `outline` bordered, `secondary` on muted.
fn badge(label: impl Into<String>, outline: bool, h: f32) -> El {
    let c = theme::c();
    let b = row()
        .h(h)
        .px(6.0)
        .radius(r::MD)
        .center()
        .child(
            text(label.into())
                .font(TextStyle::new(if h > 16.0 { 11.0 } else { 10.0 }, 400.0).lh(h - 4.0))
                .color(c.primary)
                .single_line(),
        );
    if outline {
        b.border(1.0, c.border)
    } else {
        b.fill(c.muted)
    }
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A `rounded-lg border border-border/60 bg-background/60` section.
fn section(key: String) -> El {
    let c = theme::c();
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .radius(r::LG)
        .border(1.0, c.border_60)
        .fill(c.surface.alpha(0.60))
        .clip_rounded(r::LG)
}

/// A section's `border-b bg-muted/20 px-3 py-2` header row.
fn section_header() -> El {
    let c = theme::c();
    row()
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(c.muted.alpha(0.20))
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border.alpha(0.50))
}

fn muted(value: impl Into<String>) -> El {
    text(value.into())
        .font(ty::caption())
        .color(theme::c().text_muted)
        .single_line()
}

/// `py-4 text-center text-muted-foreground`.
fn centred_note(key: &'static str, note: &'static str) -> El {
    row()
        .w_full()
        .py(16.0)
        .center()
        .child(text(note).key(key).font(ty::caption()).color(theme::c().text_muted).wrap())
}

fn drill_press(target: DrillTarget) -> impl Fn(&mut AppState) + 'static {
    move |st: &mut AppState| st.task_drawer_drill(target.clone())
}

// ---------------------------------------------------------------------------
// Workflow (`IntegratedWorkflowView.vue`)
// ---------------------------------------------------------------------------

fn workflow_agent(agent: &WorkflowAgent) -> El {
    let c = theme::c();
    let drill = agent.drill();
    let mut stats = row().gap(8.0).center_y();
    if let Some(ms) = agent.duration_ms {
        stats = stats.child(text(format_duration(ms)).font(ty::meta_11()).color(c.text_muted));
    }
    if let Some(tokens) = agent.tokens {
        stats = stats.child(
            text(format!("{} tok", format_number(tokens)))
                .font(ty::meta_11())
                .color(c.text_muted),
        );
    }
    if let Some(calls) = agent.tool_calls {
        stats = stats.child(
            text(format!("{} tools", format_number(calls)))
                .font(ty::meta_11())
                .color(c.text_muted),
        );
    }
    let mut head = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .flex_wrap()
        .center_y()
        .child(
            text(agent.label.clone())
                .font(TextStyle::new(12.0, 440.0).lh(16.0))
                .color(c.primary)
                .single_line(),
        );
    if let Some(model) = &agent.model {
        head = head.child(badge(model.clone(), false, 16.0));
    }
    head = head.child(spacer()).child(stats);
    let mut body = col().grow(1.0).min_w(0.0).gap(4.0).child(head);
    if let Some(prompt) = agent.prompt.as_ref().filter(|p| !p.is_empty()) {
        body = body.child(
            text(prompt.clone())
                .font(ty::caption())
                .color(c.text_muted)
                .wrap()
                .max_lines(2),
        );
    }
    if let Some(result) = agent.result.as_ref().filter(|p| !p.is_empty()) {
        body = body.child(
            text(result.clone())
                .font(ty::caption())
                .color(c.primary.alpha(0.90))
                .wrap()
                .max_lines(3),
        );
    }
    let mut item = row()
        .key(format!("task-wf-agent-{}", agent.id))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .child(task_status_icon(status_word(&agent.state)).mt(1.0))
        .child(body);
    if let Some(target) = drill {
        item = item
            .role("button")
            .focusable(true)
            .label(format!("Open {}", agent.label))
            .hover_fill(c.muted.alpha(0.35))
            .on_press(drill_press(target))
            .child(
                icon(&icons::CHEVRON_RIGHT, 14.0)
                    .color(c.text_muted)
                    .mt(1.0)
                    .a11y_hidden(),
            );
    }
    item
}

fn workflow_view(s: &AppState, k: &Kit, workflow: &Workflow) -> El {
    let c = theme::c();
    let mut stats = row().gap(8.0).flex_wrap().center_y();
    if !workflow.agents.is_empty() {
        stats = stats.child(muted(format!(
            "{}/{} agents",
            workflow.done_agents(),
            workflow.agents.len()
        )));
    }
    if let Some(ms) = workflow.duration_ms {
        stats = stats.child(muted(format_duration(ms)));
    }
    if let Some(tokens) = workflow.total_tokens {
        stats = stats.child(muted(format!("{} tok", format_number(tokens))));
    }
    if let Some(calls) = workflow.total_tool_calls {
        stats = stats.child(muted(format!("{} tool calls", format_number(calls))));
    }
    let mut summary = col()
        .key("task-wf-summary")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0)
        .radius(r::LG)
        .border(1.0, c.border_60)
        .fill(c.muted.alpha(0.20))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .flex_wrap()
                .center_y()
                .child(task_status_icon(status_word(&workflow.status)))
                .child(
                    text(
                        workflow
                            .title
                            .clone()
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| "Workflow".into()),
                    )
                    .key("task-wf-title")
                    .role("heading")
                    .font(TextStyle::new(14.0, 460.0).lh(20.0))
                    .color(c.primary)
                    .single_line(),
                )
                .child(badge(capitalised(&workflow.status), true, 20.0))
                .child(spacer())
                .child(stats),
        );
    if let Some(text_value) = workflow.summary.as_ref().filter(|t| !t.is_empty()) {
        summary = summary.child(
            text(text_value.clone())
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }

    let groups = workflow.phase_groups();
    let mut out = col().w_full().min_w(0.0).gap(16.0).child(summary);
    for group in &groups {
        let done = group
            .agents
            .iter()
            .filter(|a| a.state == "completed")
            .count();
        let mut header = section_header()
            .child(task_status_icon(group.status))
            .child(
                text(group.title.clone())
                    .font(TextStyle::new(12.0, 460.0).lh(16.0))
                    .color(c.primary)
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            );
        if !group.agents.is_empty() {
            header = header.child(spacer()).child(muted(format!(
                "{done}/{} done",
                group.agents.len()
            )));
        }
        let mut block = section(format!("task-wf-{}", group.key)).child(header);
        if group.agents.is_empty() {
            block = block.child(
                text("No agents recorded in this phase.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .px(12.0)
                    .py(8.0),
            );
        } else {
            for (i, agent) in group.agents.iter().enumerate() {
                let item = workflow_agent(agent);
                block = block.child(if i > 0 {
                    item.border_sides([1.0, 0.0, 0.0, 0.0], c.border.alpha(0.50))
                } else {
                    item
                });
            }
        }
        out = out.child(block);
    }

    if !workflow.logs.is_empty() {
        out = out.child(
            section("task-wf-logs".into())
                .child(section_header().child(
                    text("Logs")
                        .font(TextStyle::new(12.0, 460.0).lh(16.0))
                        .color(c.primary),
                ))
                .child(
                    col()
                        .w_full()
                        .max_h(224.0)
                        .scroll(ScrollSpec::default())
                        .px(12.0)
                        .py(8.0)
                        .child(
                            text(workflow.logs.join("\n"))
                                .font(TextStyle::new(11.0, 400.0).mono().lh(20.0))
                                .color(c.text_muted)
                                .wrap()
                                .selectable(true),
                        ),
                ),
        );
    }

    if let Some(result) = workflow.result.as_ref().filter(|r| !r.is_empty()) {
        let copied = s.shell.copied_key() == Some("task-wf-copy");
        let content = result.clone();
        let copy = row()
            .key("task-wf-copy")
            .role("button")
            .focusable(true)
            .label(if copied { "Copied" } else { "Copy" })
            .h(24.0)
            .px(8.0)
            .gap(4.0)
            .radius(r::MD)
            .center()
            .hover_fill(c.row_hover)
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                st.shell.feedback = Some((
                    crate::state::shell::Feedback::Copied("task-wf-copy".into()),
                    None,
                ));
                tx.copy(content.clone());
            })
            .child(
                icon(if copied { &icons::CHECK } else { &icons::COPY }, 12.0)
                    .color(c.primary)
                    .a11y_hidden(),
            )
            .child(
                text(if copied { "Copied" } else { "Copy" })
                    .font(TextStyle::new(11.0, 500.0).lh(16.0))
                    .color(c.primary)
                    .single_line(),
            );
        let md = crate::ds::kit::conversation_markdown_style(k, 12.0);
        out = out.child(
            section("task-wf-output".into())
                .child(
                    section_header()
                        .child(
                            text("Output")
                                .font(TextStyle::new(12.0, 460.0).lh(16.0))
                                .color(c.primary),
                        )
                        .child(spacer())
                        .child(copy),
                )
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .px(12.0)
                        .py(10.0)
                        .child(rune_kit::Markdown::new(result).render(&md)),
                ),
        );
    }

    if groups.is_empty() && workflow.logs.is_empty() && workflow.result.is_none() {
        out = out.child(centred_note(
            "task-wf-empty",
            if workflow.status == "running" {
                "Waiting for workflow phases…"
            } else {
                "No workflow details captured."
            },
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Board (`IntegratedBoardView.vue`)
// ---------------------------------------------------------------------------

fn board_member(member: &BoardMember) -> El {
    let c = theme::c();
    let (dot, tone) = match member.status.as_str() {
        "working" => (c.primary, c.primary),
        "killed" => (c.danger, c.danger),
        _ => (c.text_muted.alpha(0.60), c.text_muted),
    };
    let mut chip = row()
        .key(format!("task-board-member-{}", member.name))
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .border(1.0, c.border_60)
        .fill(c.surface.alpha(0.70))
        .child(col().w(8.0).h(8.0).radius(4.0).fill(dot).a11y_hidden())
        .child(
            text(member.name.clone())
                .font(TextStyle::new(12.0, 440.0).lh(16.0))
                .color(c.primary)
                .single_line(),
        );
    if let Some(role) = member.role.as_ref().filter(|r| **r != member.name && !r.is_empty()) {
        chip = chip.child(muted(role.clone()));
    }
    if let Some(model) = &member.model {
        chip = chip.child(badge(model.clone(), false, 16.0));
    }
    if let Some(mode) = member
        .workspace_mode
        .as_ref()
        .filter(|m| m.as_str() != "inherit" && !m.is_empty())
    {
        chip = chip.child(text(format!("({mode})")).font(ty::meta_11()).color(c.text_muted));
    }
    chip = chip.child(
        text(capitalised(&member.status))
            .font(ty::meta_11())
            .color(tone)
            .single_line(),
    );
    if let Some(target) = member.drill() {
        chip = chip
            .role("button")
            .focusable(true)
            .label(format!("Open {}", member.name))
            .hover_fill(c.muted.alpha(0.40))
            .on_press(drill_press(target))
            .child(icon(&icons::CHEVRON_RIGHT, 12.0).color(c.text_muted).a11y_hidden());
    }
    chip
}

fn board_view(k: &Kit, board: &Board) -> El {
    let c = theme::c();
    let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut head = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .child(icon(&icons::USERS, 14.0).color(c.text_muted).a11y_hidden())
        .child(
            text(
                board
                    .title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "Swarm".into()),
            )
            .key("task-board-title")
            .role("heading")
            .font(TextStyle::new(14.0, 460.0).lh(20.0))
            .color(c.primary)
            .single_line(),
        );
    if let Some(backend) = board.backend.as_ref().filter(|b| !b.is_empty()) {
        head = head.child(badge(backend.clone(), true, 20.0));
    }
    head = head.child(spacer()).child(muted(format!(
        "{} · {}",
        plural(board.members.len(), "member", "members"),
        plural(board.messages.len(), "message", "messages")
    )));
    let mut summary = col()
        .key("task-board-summary")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(10.0)
        .radius(r::LG)
        .border(1.0, c.border_60)
        .fill(c.muted.alpha(0.20))
        .child(head);
    if !board.members.is_empty() {
        summary = summary.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .flex_wrap()
                .children(board.members.iter().map(board_member)),
        );
    }
    let mut out = col().w_full().min_w(0.0).gap(16.0).child(summary);
    if board.messages.is_empty() {
        out = out.child(centred_note("task-board-empty", "No board messages posted yet."));
    } else {
        let md = crate::ds::kit::conversation_markdown_style(k, 12.0);
        out = out.child(col().w_full().min_w(0.0).gap(8.0).children(board.messages.iter().map(
            |message| {
                let mut head = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .flex_wrap()
                    .center_y()
                    .child(
                        text(format!("#{}", message.seq))
                            .font(TextStyle::new(11.0, 400.0).mono().lh(16.0))
                            .color(c.text_muted),
                    )
                    .child(
                        text(format!("@{}", message.agent))
                            .font(TextStyle::new(12.0, 460.0).lh(16.0))
                            .color(c.primary),
                    );
                if let Some(kind) = message.kind.as_ref().filter(|k| !k.is_empty()) {
                    head = head.child(badge(kind.clone(), true, 16.0));
                }
                if let Some(time) = message.time.as_ref().filter(|t| !t.is_empty()) {
                    head = head
                        .child(spacer())
                        .child(text(time.clone()).font(ty::meta_11()).color(c.text_muted));
                }
                col()
                    .key(format!("task-board-msg-{}", message.seq))
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(10.0)
                    .gap(6.0)
                    .radius(r::LG)
                    .border(1.0, c.border_60)
                    .fill(c.surface.alpha(0.60))
                    .child(head)
                    .child(rune_kit::Markdown::new(&message.text).render(&md))
            },
        )));
    }
    out
}

// ---------------------------------------------------------------------------
// The drawer
// ---------------------------------------------------------------------------

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> Option<El> {
    let c = theme::c();
    let root = s.task_drawer_root()?;
    let target = s.task_drawer_target()?;
    let drawer = &s.conversation.task_drawer;
    let active = s.task_drawer_active();
    let drilled = !drawer.stack.is_empty();
    let native = root.native_agent.is_some();
    let stopping = s.conversation.is_responding(&format!("task:{}", root.id));

    // `variant="ghost" size="sm"` `-ml-2 h-7 gap-1 px-2 text-xs text-muted-foreground`.
    let back_label = if drilled {
        "Back to previous task"
    } else if native {
        "Back to parent conversation"
    } else {
        "Back to conversation"
    };
    let back = row()
        .key("task-drawer-back")
        .role("button")
        .focusable(true)
        .label(back_label)
        .help(format!("{back_label} (Esc)"))
        .h(28.0)
        .ml(-8.0)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.task_drawer_back();
        })
        .child(icon(&icons::ARROW_LEFT, 14.0).color(c.text_muted).a11y_hidden())
        .child(
            text(if drilled {
                "Back"
            } else if native {
                "Parent"
            } else {
                "Conversation"
            })
            .font(ty::caption())
            .color(c.text_muted)
            .single_line(),
        );

    let mut bar = row()
        .key("task-drawer-head")
        .w_full()
        .min_w(0.0)
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .h(44.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .child(back);
    if drilled {
        bar = bar
            .child(slash())
            .child(crumb("task-crumb-0".into(), &root.label, 0));
        for (index, entry) in drawer.stack[..drawer.stack.len() - 1].iter().enumerate() {
            bar = bar
                .child(slash())
                .child(crumb(format!("task-crumb-{}", index + 1), &entry.label, index + 1));
        }
    }
    bar = bar
        .child(slash())
        .child(drawer_status_icon(active, target.status))
        .child(
            text(task_preview(&target.label))
                .key("task-drawer-title")
                .role("heading")
                .font(TextStyle::new(14.0, 440.0).lh(20.0))
                .color(c.primary)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    if let Some(kind) = target.kind.as_ref().filter(|k| !k.is_empty()) {
        bar = bar.child(
            text(kind.clone())
                .key("task-drawer-kind")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }
    if native {
        bar = bar.child(badge("Read-only", true, 20.0));
    }
    bar = bar.child(spacer());
    if !drilled && native {
        if s.native_agent_can_interrupt(&root.id) {
            let id = root.id.clone();
            let interrupt = button(
                "task-drawer-stop",
                "Interrupt",
                Tone::Ghost,
                28.0,
                stopping || s.conversation.observing,
                move |st: &mut AppState| st.stop_task(&id),
            )
            .help("Interrupts this child only, not its parent");
            bar = bar.child(interrupt);
        }
    } else if !drilled && root.stoppable {
        let id = root.id.clone();
        let mut stop = button(
            "task-drawer-stop",
            if root.stops_all { "Stop all" } else { "Stop" },
            Tone::Ghost,
            28.0,
            stopping || s.conversation.observing,
            move |st: &mut AppState| st.stop_task(&id),
        );
        if root.stops_all {
            stop = stop.help("Stops every background command");
        }
        bar = bar.child(stop);
    }
    let header = col()
        .key("task-drawer-header")
        .w_full()
        .min_w(0.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60)
        .child(bar);

    let missing = |key: &'static str| {
        column().py(24.0).child(
            text(if active {
                "Waiting for the agent to write output…"
            } else if native {
                "No output was kept for this agent."
            } else {
                "No output was kept for this task."
            })
            .key(key)
            .role("status")
            .w_full()
            .font(TextStyle::new(14.0, 400.0).lh(20.0))
            .color(c.text_muted)
            .wrap(),
        )
    };
    let scroller = |key: &'static str, spec: ScrollSpec, child: El| {
        col()
            .key(key)
            .w_full()
            .min_w(0.0)
            .grow(1.0)
            .min_h(0.0)
            .scroll(spec)
            .child(child)
    };

    // A Codex grandchild has no direct read route. Its captured rows carry
    // both the child thread prefix and the immediate parent's scoped tool ID.
    let mut captured = Vec::new();
    if let Some(agent) = root.native_agent.as_ref().filter(|a| !a.readable)
        && let Some(parent) = &agent.parent_native_id
    {
        let prefix = format!("{}:", root.id);
        let owner = format!("{parent}:");
        for row in &s.messages {
            if row.id.starts_with(&prefix)
                && let Some(tool) = row.parent_id.as_deref().and_then(|id| id.strip_prefix(&owner))
                && agent.tool_ids.iter().any(|id| id == tool)
            {
                let mut local = row.clone();
                local.parent_id = None;
                captured.push(local);
            }
        }
    }
    let format = if captured.is_empty() { drawer.format } else { Some(OutputFormat::Transcript) };
    let body: Option<El> = match format {
        Some(OutputFormat::Workflow) => drawer.workflow.as_ref().map(|workflow| {
            scroller(
                "task-drawer-body",
                ScrollSpec::default(),
                column().py(16.0).child(workflow_view(s, k, workflow)),
            )
        }),
        Some(OutputFormat::Board) => drawer.board.as_ref().map(|board| {
            scroller(
                "task-drawer-body",
                ScrollSpec::default(),
                column().py(16.0).child(board_view(k, board)),
            )
        }),
        Some(OutputFormat::Transcript) => {
            let source = if captured.is_empty() { &drawer.rows } else { &captured };
            let items: Vec<TranscriptItem<'_>> = source.iter()
                .map(|row| TranscriptItem {
                    row,
                    send: SendDelivery::Sent,
                })
                .collect();
            let md = crate::ds::kit::conversation_markdown_style(k, s.conversation_size(mobile));
            // A native child's own transcript still knows its owning session so a delegation
            // row inside it can open a grandchild; shell and job output stays state-free.
            let media = if native { Some((s, &[][..])) } else { None };
            let rows = transcript::render_grouped(
                &items,
                &s.expanded_rows,
                &md,
                mobile,
                TranscriptHooks {
                    native_owner: s.selected_native_agent(),
                    copied_key: s.shell.copied_key(),
                    media,
                    cx: None,
                    key_prefix: "task-out-",
                    show_working_dot: active,
                    bot_bubbles: false,
                    tool_names: s.settings.appearance.conversation_tool_names,
                    breakout: s.settings.appearance.conversation_breakout,
                    prose_width: None,
                    on_toggle_expand: AppState::toggle_row_expanded,
                    on_retry_send: |_, _| {},
                },
            );
            // Vue's `auto-load-older` waits for a user scroll near the top, so a short page
            // offers this button instead and nothing loads on sight.
            let earlier = drawer.older_cursor.as_ref().map(|_| {
                let label = if drawer.loading_older() {
                    "Loading earlier messages…"
                } else if drawer.older_error.is_some() {
                    "Retry loading earlier messages"
                } else {
                    "Load earlier messages"
                };
                row()
                    .key("task-out-earlier")
                    .role("button")
                    .focusable(true)
                    .label(label)
                    .w_full()
                    .h(32.0)
                    .radius(r::MD)
                    .center()
                    .hover_fill(c.row_hover)
                    .on_press(|st: &mut AppState| st.task_drawer_load_older())
                    .child(muted(label))
            });
            let older_error = drawer.older_error.as_ref().map(|message| {
                text(message.clone())
                    .key("task-out-earlier-error")
                    .role("alert")
                    .font(ty::caption())
                    .color(c.danger)
                    .wrap()
            });
            Some(scroller(
                "task-drawer-body",
                ScrollSpec::stick_bottom(),
                column()
                    .key("task-drawer-transcript")
                    .pt(24.0)
                    .pb(24.0)
                    .children((!captured.is_empty()).then(|| muted("Captured output from the parent conversation")))
                    .children(earlier)
                    .children(older_error)
                    .children(rows),
            ))
        }
        Some(OutputFormat::Text) => {
            let mut inner = column().py(16.0);
            if drawer.truncated {
                inner = inner.child(
                    text("Showing the end of the output.")
                        .key("task-drawer-truncated")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .mb(8.0),
                );
            }
            inner = inner.child(
                text(if drawer.text.is_empty() {
                    "No output yet.".to_owned()
                } else {
                    drawer.text.clone()
                })
                .key("task-drawer-output")
                .w_full()
                .min_w(0.0)
                .font(ty::mono_xs().lh(20.0))
                .color(c.primary)
                .wrap()
                .selectable(true),
            );
            // Follows the tail while the reader stays at the end (Vue `following`).
            Some(scroller("task-drawer-body", ScrollSpec::stick_bottom(), inner))
        }
        Some(OutputFormat::Missing) => Some(scroller(
            "task-drawer-body",
            ScrollSpec::default(),
            missing("task-drawer-empty"),
        )),
        // A native child whose owner cannot read it has no output to fetch.
        None if native && root.native_agent.as_ref().is_some_and(|agent| !agent.readable) => {
            Some(scroller(
                "task-drawer-body",
                ScrollSpec::default(),
                column().py(24.0).child(
                    text("Output from this agent can't be read here.")
                        .key("task-drawer-unreadable")
                        .role("status")
                        .w_full()
                        .font(TextStyle::new(14.0, 400.0).lh(20.0))
                        .color(c.text_muted)
                        .wrap(),
                ),
            ))
        }
        // The offline demo has no output route, nor a harness without task output: both
        // show the task's own detail.
        None if s.conn == ConnState::Demo || !s.task_output_supported() => Some(scroller(
            "task-drawer-body",
            ScrollSpec::default(),
            match root.detail.as_ref().filter(|d| !d.is_empty() && !drilled) {
                Some(detail) => column().py(16.0).child(
                    text(detail.clone())
                        .key("task-drawer-output")
                        .w_full()
                        .min_w(0.0)
                        .font(ty::mono_xs().lh(20.0))
                        .color(c.primary)
                        .wrap()
                        .selectable(true),
                ),
                None => missing("task-drawer-empty"),
            },
        )),
        None => None,
    };

    // `LoadingBar`: a thin indeterminate bar while the first read is out.
    let loading = drawer.loading.then(|| {
        col()
            .key("task-drawer-loading")
            .role("progressbar")
            .label("Loading task output")
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .h(2.0)
            .fill(c.primary.alpha(0.45))
            .transition(rune::Transition::opacity())
    });
    let error = drawer.error.as_ref().map(|message| {
        column().pb(12.0).child(
            text(message.clone())
                .key("task-drawer-error")
                .role("alert")
                .w_full()
                .font(TextStyle::new(14.0, 400.0).lh(20.0))
                .color(c.danger)
                .wrap(),
        )
    });
    let content = col()
        .key(format!("task-drawer-content-{}", target.id))
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .instant_changes()
        .children(body)
        .children(error)
        .children(loading);

    Some(
        col()
            .key("task-drawer")
            .role("dialog")
            .label(if native {
                format!("Native agent: {}", target.label)
            } else {
                format!("Background task: {}", target.label)
            })
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .min_h(0.0)
            .fill(c.surface)
            .transition(rune::Transition::offset(24.0, 0.0).combined(rune::Transition::opacity()))
            .transition_motion(motion::POPOVER_ENTER, motion::popover_exit())
            .on_escape(|st: &mut AppState, tx| {
                tx.instant();
                st.task_drawer_back();
            })
            .child(header)
            .child(content),
    )
}
