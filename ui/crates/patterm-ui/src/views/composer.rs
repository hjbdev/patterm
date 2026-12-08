//! The floating composer: prompt entry, working state, stop/queue, the model & reasoning
//! pickers, and the dynamic `@` mention popover.
//!
//! Pickers are anchored popovers built from the conversation snapshot's selectors, so the
//! available models and efforts come from the harness rather than a hardcoded list. Mentions
//! list the current project's worktrees, running processes and agents.

use patterm_protocol::conversation::ControlSelector;
use rune::{El, GrowthSpec, PillStyle, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Kit, TextArea};
use rune_theme_opencode::icons as glyphs;

use crate::components;
use crate::state::AppState;
use crate::theme::{self, icons};
use crate::views::conversation_cards::{self, compact_tokens, context_percent, usage_tone};

/// The composer column: interactive cards, the prompt card, and its toolbar.
pub fn region(s: &AppState, k: &Kit, mobile: bool, cards_max_h: f32, compact_bar: bool) -> El {
    let cards = conversation_cards::cards(s, k, mobile);
    let mut column = col()
        .key("conv-composer-region")
        .w_full()
        .max_w(800.0)
        .self_center()
        .px(if mobile { 10.0 } else { 24.0 })
        .pb(if mobile { 10.0 } else { 14.0 })
        .pt(4.0)
        .gap(8.0);

    if !cards.is_empty() {
        column = column.child(
            col()
                .key("conv-cards")
                .w_full()
                .min_w(0.0)
                .max_h(cards_max_h)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key("conv-cards-stack")
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .animated_changes()
                        .growth(GrowthSpec::default())
                        .children(cards),
                ),
        );
    }

    column.child(composer_card(s, k, mobile, compact_bar))
}

fn composer_card(s: &AppState, k: &Kit, mobile: bool, compact_bar: bool) -> El {
    let c = theme::c();
    let state = conversation_cards::effective_status(s);
    let working = state == "working";
    let status_detail = s.conversation.state_detail(state);

    let mention_bg = c.mention_bg;
    let mention_fg = c.mention_fg;
    let mention_border = c.mention_border;

    let editor = TextArea::new(&s.composer)
        .plain()
        .placeholder("Message agent…  @ to mention, / for commands")
        .label("Message composer")
        .width(None)
        .auto_grow(1, 6)
        .pill_style(move |_| {
            PillStyle::new()
                .bg(mention_bg)
                .fg(mention_fg)
                .ring(mention_border, 1.0)
                .radius(5.0)
                .pad_x(6.0)
                .margin_x(2.0)
        })
        .on_edit(|st: &mut AppState| &mut st.composer)
        .on_submit(|st: &mut AppState, _| st.send_chat_message())
        .build(k);

    let mut toolbar = row()
        .key("conv-composer-bar")
        .w_full()
        .px(8.0)
        .pb(7.0)
        .pt(2.0)
        .gap(6.0)
        .center_y()
        .child(
            col()
                .w(22.0)
                .h(22.0)
                .center()
                .child(
                    icon(icons::harness_icon(&active_harness(s)), 14.0).color(c.text_muted),
                ),
        );

    for (index, selector) in s.conversation.selectors().iter().enumerate() {
        // A phone's bar holds one selector; the model is the one that matters there.
        if mobile && index > 0 {
            continue;
        }
        toolbar = toolbar.child(selector_chip(s, selector, mobile || compact_bar));
    }
    if s.conversation.selectors().is_empty() {
        if let Some(model) = active_model(s) {
            toolbar = toolbar.child(
                text(model)
                    .font(TextStyle::new(12.5, 440.0).lh(16.0))
                    .color(c.text_muted)
                    .single_line(),
            );
        }
    }

    toolbar = toolbar.child(mention_button(s, mobile));

    // Phones keep the bar one row: the pill moves to the header, and no status detail.
    if !mobile && state != "idle" {
        toolbar = toolbar.child(spacer()).child(conversation_cards::status_pill(
            state,
            status_detail.as_deref().filter(|_| !compact_bar),
        ));
    } else {
        toolbar = toolbar.child(spacer());
    }

    if let Some(meter) = usage_meter(s) {
        toolbar = toolbar.child(meter);
    }

    if working {
        toolbar = toolbar.child(
            row()
                .key("conv-stop-btn")
                .role("button")
                .label("Stop response")
                .help("Stop the running turn")
                .w(30.0)
                .h(30.0)
                .radius(15.0)
                .center()
                .fill(c.muted)
                .hover_fill(c.muted_hover)
                .press_scale(0.94)
                .on_press(|st: &mut AppState| st.interrupt_agent())
                .child(icon(&glyphs::STOP, 12.0).color(c.primary)),
        );
    }

    toolbar = toolbar.child(
        row()
            .key("conv-send-btn")
            .role("button")
            .label(if working { "Queue prompt" } else { "Send message" })
            .help(if working {
                "The agent is working: this joins its queue"
            } else {
                "Send message"
            })
            .w(30.0)
            .h(30.0)
            .radius(15.0)
            .center()
            .fill(c.primary)
            .hover_brightness(0.92)
            .press_scale(0.94)
            .on_press(|st: &mut AppState| st.send_chat_message())
            .child(icon(&icons::ARROW_UP, 15.0).color(c.primary_fg)),
    );

    col()
        .key("conv-composer-card")
        .w_full()
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(16.0)
        .continuous_corners()
        .shadow(2.0, 12.0, rune::Color::BLACK.alpha(0.35))
        .child(
            col()
                .w_full()
                .px(8.0)
                .pt(6.0)
                .pb(2.0)
                .child(editor),
        )
        .child(toolbar)
}

fn active_harness(s: &AppState) -> String {
    s.active_session()
        .map(|session| session.harness.clone())
        .unwrap_or_else(|| "agent".into())
}

fn active_model(s: &AppState) -> Option<String> {
    s.active_session().and_then(|session| session.model.clone())
}

/// One composer selector, e.g. the model or reasoning effort, opening its picker.
fn selector_chip(s: &AppState, selector: &ControlSelector, mobile: bool) -> El {
    let c = theme::c();
    let open = s.conversation.picker.as_deref() == Some(selector.id.as_str());
    let current = selector
        .options
        .iter()
        .find(|option| option.value == selector.value)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| selector.value.clone());
    let id = selector.id.clone();
    let label = if mobile {
        current.clone()
    } else {
        format!("{}: {current}", selector.label)
    };
    row()
        .key(format!("conv-sel-{}", selector.id))
        .role("button")
        .label(format!("{}: {current}", selector.label))
        .help(format!("Change {}", selector.label.to_lowercase()))
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(6.0)
        .continuous_corners()
        .center_y()
        .fill(if open { c.chip_active } else { rune::Color::TRANSPARENT })
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.97)
        .on_press(move |st: &mut AppState| {
            st.conversation.picker = if open { None } else { Some(id.clone()) };
        })
        .child(
            text(label)
                .font(TextStyle::new(12.0, 460.0).lh(15.0))
                .color(if open { c.primary } else { c.text_muted })
                .single_line(),
        )
        .child(icon(&icons::CHEVRON_DOWN, 10.0).color(c.text_faint))
}

fn mention_button(s: &AppState, _mobile: bool) -> El {
    let c = theme::c();
    let open = s.conversation.mention_open || s.composer_mention_query().is_some();
    row()
        .key("conv-mention-btn")
        .role("button")
        .label("Mention an agent, process or worktree")
        .help("Mention an agent, process or worktree")
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(6.0)
        .continuous_corners()
        .center_y()
        .fill(if open { c.chip_active } else { rune::Color::TRANSPARENT })
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.97)
        .on_press(|st: &mut AppState| {
            st.conversation.mention_open = !st.conversation.mention_open;
        })
        .child(
            text("@".to_owned())
                .font(TextStyle::new(13.0, 600.0).lh(15.0))
                .color(if open { c.mention_fg } else { c.text_muted })
                .single_line(),
        )
}

fn usage_meter(s: &AppState) -> Option<El> {
    let c = theme::c();
    let usage = s.conversation.usage()?;
    let percent = context_percent(usage);
    let tone = usage_tone(percent);
    let open = s.conversation.usage_open;
    let label = match percent {
        Some(percent) => format!("Context {percent}% used"),
        None => format!(
            "Session usage: {} tokens",
            compact_tokens(usage.context_tokens.unwrap_or(0))
        ),
    };
    let track = col().w(30.0).h(4.0).radius(2.0).fill(c.border_strong).child(
        el()
            .w(30.0 * (percent.unwrap_or(0) as f32 / 100.0).max(0.06))
            .h(4.0)
            .radius(2.0)
            .fill(tone),
    );
    Some(
        row()
            .key("conv-usage")
            .role("button")
            .label(label)
            .help(
                conversation_cards::usage_rows(usage)
                    .into_iter()
                    .map(|(label, value)| format!("{label}  {value}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
            .h(24.0)
            .px(6.0)
            .gap(6.0)
            .radius(6.0)
            .center_y()
            .fill(if open { c.chip_active } else { rune::Color::TRANSPARENT })
            .hover_fill(c.chip_hover)
            .press_fill(c.chip_active)
            .on_press(|st: &mut AppState| st.conversation.usage_open = !st.conversation.usage_open)
            .child(track)
            .children(percent.map(|percent| {
                text(format!("{percent}%"))
                    .font(TextStyle::new(11.5, 460.0).lh(14.0))
                    .color(c.text_muted)
                    .single_line()
            })),
    )
}

// ---------------------------------------------------------------------------
// Anchored popovers, mounted by the conversation view above the composer
// ---------------------------------------------------------------------------

pub fn popovers(s: &AppState, _k: &Kit) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(id) = &s.conversation.picker {
        if let Some(selector) = s
            .conversation
            .selectors()
            .iter()
            .find(|selector| &selector.id == id)
        {
            out.push(selector_popover(selector));
        }
    }
    if s.conversation.mention_open || s.composer_mention_query().is_some() {
        out.push(mention_popover(s));
    }
    out
}

fn selector_popover(selector: &ControlSelector) -> El {
    let c = theme::c();
    let mut rows = vec![
        text(selector.label.clone())
            .px(8.0)
            .py(4.0)
            .font(TextStyle::new(11.5, 520.0).lh(15.0))
            .color(c.text_faint)
            .single_line(),
    ];
    for option in &selector.options {
        let chosen = option.value == selector.value;
        let value = option.value.clone();
        let id = selector.id.clone();
        let mut item = row()
            .key(format!("conv-option-{}-{}", selector.id, option.value))
            .role("menuitemradio")
            .label(option.label.clone())
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .gap(8.0)
            .radius(6.0)
            .center_y()
            .hover_fill(c.row_hover)
            .press_fill(c.row_active)
            .on_press(move |st: &mut AppState| st.configure_selector(&id, &value))
            .child(
                text(option.label.clone())
                    .font(TextStyle::new(12.5, 460.0).lh(16.0))
                    .color(c.primary)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            );
        if let Some(description) = &option.description {
            item = item.child(
                text(description.clone())
                    .font(TextStyle::new(11.5, 400.0).lh(15.0))
                    .color(c.text_faint)
                    .single_line(),
            );
        }
        item = item.children(chosen.then(|| icon(&icons::CHECK, 13.0).color(c.primary)));
        rows.push(item);
    }
    components::popover_card(format!("conv-sel-popover-{}", selector.id), rows)
        .w(250.0)
        .above(format!("conv-sel-{}", selector.id), 6.0)
}

struct MentionRow {
    id: String,
    /// The label the pill carries, including its `@`.
    label: String,
    detail: Option<String>,
    glyph: &'static rune::Icon,
    tint: rune::Color,
}

fn mention_popover(s: &AppState) -> El {
    let c = theme::c();
    let query = s.composer_mention_query().unwrap_or_default();
    let project = s.selected_project_id.as_deref();
    let matches = |haystack: &str| query.is_empty() || haystack.to_lowercase().contains(&query);

    let mut entries: Vec<MentionRow> = Vec::new();
    for worktree in s
        .worktrees
        .iter()
        .filter(|worktree| project.is_none_or(|id| worktree.project_id == id))
        .filter(|worktree| matches(&worktree.branch))
    {
        entries.push(MentionRow {
            id: format!("wt:{}", worktree.id),
            label: format!("@{}", worktree.branch),
            detail: Some(worktree.path.clone()),
            glyph: &icons::BRANCH,
            tint: c.text_muted,
        });
    }
    for process in s
        .processes
        .iter()
        .filter(|process| project.is_none_or(|id| process.project_id == id))
        .filter(|process| matches(&process.name) || matches(&process.command))
    {
        entries.push(MentionRow {
            id: format!("proc:{}", process.id),
            label: format!("@{}", process.name),
            detail: (!process.command.is_empty()).then(|| process.command.clone()),
            glyph: &icons::TERMINAL,
            tint: c.text_muted,
        });
    }
    for session in s
        .sessions
        .iter()
        .filter(|session| project.is_none_or(|id| session.project_id == id))
        .filter(|session| matches(&session.title))
    {
        entries.push(MentionRow {
            id: format!("agent:{}", session.id),
            label: format!("@{}", mention_name(&session.title)),
            detail: Some(session.harness.clone()),
            glyph: icons::harness_icon(&session.harness),
            tint: c.text_muted,
        });
    }
    entries.truncate(10);

    let mut rows: Vec<El> = vec![text(if query.is_empty() {
        "Mention".to_owned()
    } else {
        format!("Mention “@{query}”")
    })
    .px(8.0)
    .py(4.0)
    .font(TextStyle::new(11.5, 520.0).lh(15.0))
    .color(c.text_faint)
    .single_line()];
    if entries.is_empty() {
        rows.push(
            text("No matching agents, processes or worktrees")
                .px(8.0)
                .py(6.0)
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(c.text_muted)
                .single_line(),
        );
    }
    for entry in entries {
        let id = entry.id;
        let label = entry.label;
        let insert_label = label.clone();
        rows.push(
            row()
                .key(format!("conv-mention-{}", id))
                .role("menuitem")
                .label(format!("Mention {label}"))
                .w_full()
                .min_w(0.0)
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .radius(6.0)
                .center_y()
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press(move |st: &mut AppState| st.complete_mention(&id, &insert_label))
                .child(icon(entry.glyph, 13.0).color(entry.tint))
                .child(
                    text(label)
                        .font(TextStyle::new(12.5, 460.0).lh(16.0))
                        .color(c.primary)
                        .single_line(),
                )
                .children(entry.detail.map(|detail| {
                    text(detail)
                        .font(TextStyle::new(11.5, 400.0).lh(15.0))
                        .color(c.text_faint)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                })),
        );
    }

    components::popover_card("conv-mention-popover", rows)
        .w(300.0)
        .max_h(320.0)
        .scroll(ScrollSpec::default())
        .above("conv-mention-btn", 6.0)
}

/// A mention label from a session title: lowercase, spaces to hyphens, no punctuation.
fn mention_name(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}
