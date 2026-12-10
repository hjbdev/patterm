//! The floating composer (`IntegratedComposer.vue` — Penpot Page 04):
//! - `bg-muted/50` (`#1E1E20`), `border-foreground/[0.07]`, `rounded-xl` (`12px`),
//! - Borderless `MentionChip` pills (`bg-purple-400/15`, `text-purple-200`, `r=10.8`, NO border),
//! - ONE unified `ControlPicker` (`Combobox`) for ALL selectors (Model, Reasoning, Mode, Agent)
//!   with borderless `h-8` ghost triggers + identical `w-80` `#1C1C1C` `1px #27272A` menus,
//! - `32×32` `rounded-md` (`10.8px`) Send/Stop buttons,
//! - Inline `@` mention popup (`PopupList`) triggered by typing `@`.

use patterm_protocol::conversation::ControlSelector;
use rune::{Color, El, GrowthSpec, PillStyle, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement, PopupItem, TextArea};
use rune_theme_opencode::icons as glyphs;

use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::conversation::MentionKind;
use crate::views::conversation_cards::{self, compact_tokens, context_percent, usage_tone};

/// The composer column: interactive cards, the prompt card, its toolbar, and any open
/// selector / `@` mention overlays pushed into `layer`.
pub fn region(
    s: &AppState,
    k: &Kit,
    mobile: bool,
    cards_max_h: f32,
    compact_bar: bool,
    layer: &mut Vec<El>,
) -> El {
    let cards = conversation_cards::cards(s, k, mobile);
    let mut column = col()
        .key("conv-composer-region")
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .px(if mobile { 10.0 } else { 16.0 })
        .pb(if mobile { 10.0 } else { 16.0 })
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

    column.child(composer_card(s, k, mobile, compact_bar, layer))
}

fn composer_card(
    s: &AppState,
    k: &Kit,
    mobile: bool,
    compact_bar: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let state = conversation_cards::effective_status(s);
    let working = state == "working";
    let status_detail = s.conversation.state_detail(state);

    let mention_bg = c.mention_bg;
    let mention_fg = c.mention_fg;

    // Borderless MentionChip matching MentionChip.vue (purple-400/15, purple-200, r=10.8, NO ring!)
    let editor = TextArea::new(&s.composer)
        .plain()
        .placeholder("Message agent, type @ for agents, / for commands")
        .label("Message composer")
        .width(None)
        .auto_grow(1, 6)
        .pill_style(move |_| {
            PillStyle::new()
                .bg(mention_bg)
                .fg(mention_fg)
                .radius(r::MD)
                .pad_x(6.0)
                .margin_x(2.0)
        })
        .on_edit(|st: &mut AppState| &mut st.composer)
        .on_change(|st: &mut AppState, _| st.on_composer_changed())
        .on_input_selection(|st: &mut AppState, _| st.on_composer_changed())
        .on_key_preview(|st: &mut AppState, ev, _| st.handle_composer_mention_key(ev))
        .on_submit(|st: &mut AppState, _| st.send_chat_message())
        .build(k);

    let mut toolbar = row()
        .key("conv-composer-bar")
        .w_full()
        .min_h(44.0)
        .px(8.0)
        .pb(4.0)
        .gap(8.0)
        .center_y()
        .child(
            col()
                .w(28.0)
                .h(sz::BTN_SM)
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
        toolbar = toolbar.child(selector_control(s, selector, k, layer));
    }
    if s.conversation.selectors().is_empty() {
        if let Some(model) = active_model(s) {
            toolbar = toolbar.child(
                text(model)
                    .font(ty::compact())
                    .color(c.text_muted)
                    .single_line(),
            );
        }
    }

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
                .focusable(true)
                .label("Stop response")
                .help("Stop the running turn")
                .w(sz::BTN_SM)
                .h(sz::BTN_SM)
                .radius(r::MD)
                .continuous_corners()
                .center()
                .fill(c.primary)
                .hover_brightness(0.92)
                .press_scale(0.95)
                .on_press(|st: &mut AppState| st.interrupt_agent())
                .child(icon(&glyphs::STOP, 12.0).color(c.primary_fg)),
        );
    }

    toolbar = toolbar.child(
        row()
            .key("conv-send-btn")
            .role("button")
            .focusable(true)
            .label(if working { "Queue prompt" } else { "Send message" })
            .help(if working {
                "The agent is working: this joins its queue"
            } else {
                "Send message"
            })
            .w(sz::BTN_SM)
            .h(sz::BTN_SM)
            .radius(r::MD)
            .continuous_corners()
            .center()
            .fill(if working { c.muted } else { c.primary })
            .hover_brightness(0.92)
            .press_scale(0.95)
            .on_press(|st: &mut AppState| st.send_chat_message())
            .child(icon(&icons::ARROW_UP, 16.0).color(if working {
                c.primary
            } else {
                c.primary_fg
            })),
    );

    mount_mention_popup(s, k, layer);

    col()
        .key("conv-composer-card")
        .w_full()
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(r::XL)
        .continuous_corners()
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.35))
        .child(
            col()
                .key("conv-composer-input-wrap")
                .w_full()
                .px(8.0)
                .pt(4.0)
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

/// Renders EVERY composer selector (Model, Reasoning, Mode, Agent, etc.) with ONE unified
/// `IntegratedControlPicker` primitive (`components::searchable_select`) so triggers,
/// search bars, borders (`1px solid #27272A`), and `w-80` (`320px`) popovers are 100% identical.
fn selector_control(
    s: &AppState,
    selector: &ControlSelector,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let key = format!("conv-sel-{}", selector.id);
    let current_label = selector
        .options
        .iter()
        .find(|option| option.value == selector.value)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| selector.value.clone());

    let state = s.conversation.combo(&selector.id);
    let options: Vec<ComboboxOption> = selector
        .options
        .iter()
        .map(|opt| {
            let mut item = ComboboxOption::new(opt.value.clone(), opt.label.clone());
            if let Some(desc) = &opt.description {
                item = item.detail(desc.clone());
            }
            item
        })
        .collect();

    let trigger = components::inline_trigger(
        current_label,
        state.is_open(),
        format!("{}: change {}", selector.label, selector.label.to_lowercase()),
    );
    let access_id = selector.id.clone();
    let choose_id = selector.id.clone();
    components::searchable_select(
        key,
        state,
        &options,
        move |st: &mut AppState| st.conversation.combo_mut(&access_id),
        Some(selector.value.as_str()),
        selector.label.clone(),
        format!("Search {}…", selector.label.to_lowercase()),
        sz::CONTROL_PICKER_W,
        Placement::TopStart,
        Some(trigger),
        None,
        move |st: &mut AppState, val, _| st.configure_selector(&choose_id, val),
        k,
        layer,
    )
}

/// Mounts the inline `@` mention `PopupList` anchored to `conv-composer-card` when typing `@`.
fn mount_mention_popup(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let c = ds::c();
    let open = s.active_mention_query().is_some();
    let candidates = if open {
        s.mention_candidates()
    } else {
        Vec::new()
    };
    let items: Vec<PopupItem> = candidates
        .iter()
        .map(|entry| {
            let glyph = match &entry.kind {
                MentionKind::Worktree => &icons::BRANCH,
                MentionKind::Process => &icons::TERMINAL,
                MentionKind::Agent(harness) => icons::harness_icon(harness),
            };
            let mut item = PopupItem::new(entry.id.clone(), entry.label.clone())
                .leading(icon(glyph, 14.0).color(c.text_muted));
            if let Some(detail) = &entry.detail {
                item = item.description(detail.clone());
            }
            item
        })
        .collect();
    let active = (!items.is_empty()).then_some(
        s.conversation
            .mention_active
            .min(items.len().saturating_sub(1)),
    );
    components::mention_popup(
        "conv-mentions",
        "conv-composer-card",
        open,
        items,
        active,
        "No matching agents, bots, or processes",
        |st: &mut AppState, i| st.conversation.mention_active = i,
        |st: &mut AppState, id, _| {
            if let Some(entry) = st.mention_candidates().into_iter().find(|e| e.id == id) {
                st.complete_mention(&entry.id, &entry.label);
            }
        },
        |st: &mut AppState| st.dismiss_mentions(),
        k,
        layer,
    );
}

fn usage_meter(s: &AppState) -> Option<El> {
    let c = ds::c();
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
    let track = col().w(24.0).h(4.0).radius(2.0).fill(c.border_strong).child(
        el()
            .w(24.0 * (percent.unwrap_or(0) as f32 / 100.0).max(0.06))
            .h(4.0)
            .radius(2.0)
            .fill(tone),
    );
    Some(
        row()
            .key("conv-usage")
            .role("button")
            .focusable(true)
            .label(label)
            .help(
                conversation_cards::usage_rows(usage)
                    .into_iter()
                    .map(|(label, value)| format!("{label}  {value}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
            .h(sz::BTN_XS)
            .px(6.0)
            .gap(6.0)
            .radius(r::MD)
            .center_y()
            .fill(if open { c.chip_active } else { Color::TRANSPARENT })
            .hover_fill(c.row_hover)
            .press_scale(0.97)
            .on_press(|st: &mut AppState| st.conversation.usage_open = !st.conversation.usage_open)
            .child(track)
            .child(
                text(match percent {
                    Some(pct) => format!("{pct}%"),
                    None => compact_tokens(usage.context_tokens.unwrap_or(0)),
                })
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
            ),
    )
}
