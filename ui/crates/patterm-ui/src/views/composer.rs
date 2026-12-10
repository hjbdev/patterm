//! The floating composer (`IntegratedComposer.vue` — Penpot Page 04):
//! - `bg-muted/50` (`#1E1E20`), `border-foreground/[0.07]`, `rounded-xl` (`12px`),
//! - Borderless `MentionChip` pills (`bg-purple-400/15`, `text-purple-200`, `r=10.8`, NO border),
//! - ONE unified `ControlPicker` (`Combobox`) for ALL selectors (Model, Reasoning, Mode, Agent)
//!   with borderless `h-8` ghost triggers + identical `w-80` `#1C1C1C` `1px #27272A` menus,
//! - `32×32` `rounded-md` (`10.8px`) Send/Stop buttons,
//! - Inline `@` mention popup (`PopupList`) triggered by typing `@`, and the `/` command
//!   menu triggered by a leading `/`,
//! - File attachment chips (`IntegratedComposer.vue:131-148`), a working border
//!   (`ComposerWorkingBorder.vue`), and on phones the Gauge button that opens the
//!   `IntegratedControlDrawer` sheet (`views::control_drawer`).

use patterm_protocol::conversation::ControlSelector;
use rune::{
    Color, El, GrowthSpec, LineCap, LoopSpec, PillStyle, ScrollSpec, Shape, col, el, icon, row,
    spacer, text,
};
use rune_kit::{ComboboxOption, Kit, Placement, PopupItem, TextArea};
use rune_theme_opencode::icons as glyphs;

use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::conversation::{AttachmentStatus, ComposerAttachment, MentionKind};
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

    // On a phone a pending permission, question or form docks in the composer's place.
    if conversation_cards::docked(s, mobile) {
        return column;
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
    // A pending approval or question is still mid-turn: Vue keeps `Working…` and Stop.
    let busy = matches!(s.conversation_status.as_str(), "working" | "thinking")
        || matches!(state, "working" | "permission" | "question");
    let working = state == "working";
    // `IntegratedComposer.vue` `stoppable`: Stop replaces Send while the draft is empty.
    let stoppable = busy
        && s.composer.text.trim().is_empty()
        && s.conversation.attachments.is_empty();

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
        .on_key_preview(|st: &mut AppState, ev, _| {
            st.handle_composer_slash_key(ev) || st.handle_composer_mention_key(ev)
        })
        .on_submit(|st: &mut AppState, _| st.send_chat_message())
        .build(k);

    // `flex min-h-11 items-center gap-2 px-2 pb-1`. Only the model picker and the status
    // label shrink; Attach, Gauge and Send/Stop keep their 32px so a 390px phone never
    // pushes them past the card's edge.
    let mut toolbar = row()
        .key("conv-composer-bar")
        .w_full()
        .min_w(0.0)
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
        toolbar = toolbar.child(selector_control(s, selector, k, layer).min_w(0.0).shrink());
    }
    if s.conversation.selectors().is_empty() {
        if let Some(model) = active_model(s) {
            toolbar = toolbar.child(
                text(model)
                    .font(ty::compact())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            );
        }
    }

    toolbar = toolbar.child(spacer());

    // `IntegratedConversation.vue` `#status` slot: a muted `Working…` (screen-reader only on
    // phones, where the border shows the work), then the usage ring (desktop only here).
    if busy && !mobile {
        let detail = s
            .conversation
            .state_detail(state)
            .filter(|_| working && !compact_bar);
        toolbar = toolbar.child(
            text(detail.unwrap_or_else(|| "Working…".into()))
                .key("conv-working-label")
                .role("status")
                .font(ty::caption())
                .color(c.text_muted)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    }
    if !mobile {
        if let Some(meter) = usage_meter(s) {
            toolbar = toolbar.child(meter);
        }
    }

    toolbar = toolbar.child(
        row()
            .key("conv-attach-btn")
            .role("button")
            .focusable(true)
            .label("Attach files")
            .help("Attach files")
            .w(sz::BTN_SM)
            .h(sz::BTN_SM)
            .radius(r::MD)
            .center()
            .hover_fill(c.row_hover)
            .press_fill(c.row_active)
            .press_scale(0.95)
            .on_press_tx(|st: &mut AppState, tx| st.pick_attachments(tx))
            .child(icon(&icons::PAPERCLIP, 16.0).color(c.text_muted)),
    );
    // Phones keep one row: the pickers move into the agent settings drawer.
    if mobile && !s.conversation.selectors().is_empty() {
        let summary = s
            .conversation
            .selectors()
            .iter()
            .map(crate::state::conversation::selected_label)
            .collect::<Vec<_>>()
            .join(" · ");
        toolbar = toolbar.child(
            components::icon_button(
                "conv-drawer-btn",
                &icons::GAUGE,
                "Agent settings",
                sz::BTN_SM,
                |st: &mut AppState| st.open_control_drawer(),
            )
            .help(summary),
        );
    }

    if stoppable {
        toolbar = toolbar.child(
            row()
                .key("conv-stop-btn")
                .role("button")
                .focusable(true)
                .label("Stop response")
                .help("Stop response")
                .w(sz::BTN_SM)
                .h(sz::BTN_SM)
                .radius(r::MD)
                .center()
                .fill(c.primary)
                .hover_brightness(0.92)
                .press_scale(0.95)
                .on_press(|st: &mut AppState| st.interrupt_agent())
                .child(icon(&glyphs::STOP, 14.0).color(c.primary_fg)),
        );
    } else {
        let send_blocked = s.attachments_block_send().is_some();
        toolbar = toolbar.child(
            row()
                .key("conv-send-btn")
                .role("button")
                .focusable(true)
                .label(if busy { "Queue prompt" } else { "Send message" })
                .help(s.attachments_block_send().unwrap_or(if busy {
                    "The agent is working: this joins its queue"
                } else {
                    "Send message"
                }))
                .w(sz::BTN_SM)
                .h(sz::BTN_SM)
                .radius(r::MD)
                .center()
                .fill(c.primary)
                .disabled(send_blocked)
                .opacity(if send_blocked { 0.5 } else { 1.0 })
                .hover_brightness(0.92)
                .press_scale(0.95)
                .on_press(|st: &mut AppState| st.send_chat_message())
                .child(icon(&icons::ARROW_UP, 16.0).color(c.primary_fg)),
        );
    }

    mount_mention_popup(s, k, layer);
    mount_slash_popup(s, k, layer);
    if mobile && s.conversation.drawer.open {
        layer.push(super::control_drawer::view(s, k));
    }

    let mut card = col()
        .key("conv-composer-card")
        .w_full()
        .min_w(0.0)
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(r::XL)
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.35));
    if !s.conversation.attachments.is_empty() {
        card = card.child(attachment_strip(s));
    }
    card = card
        .child(
            col()
                .key("conv-composer-input-wrap")
                .w_full()
                .px(8.0)
                .pt(4.0)
                .child(editor),
        )
        .child(toolbar);
    if working {
        card = card.child(working_border());
    }
    card
}

/// `ComposerWorkingBorder.vue`: while the agent works, the composer's 1px border brightens
/// to `primary/30` and breathes (its reduced-motion form, without the conic comet).
fn working_border() -> El {
    let c = ds::c();
    el()
        .key("conv-working-border")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(r::XL)
        .border(1.0, c.primary.alpha(0.30))
        .looping(LoopSpec::opacity(2.4, 0.0, 0.45, 1.0))
        .a11y_hidden()
}

/// The attachment strip (`flex flex-wrap items-center gap-2 px-2 pt-2`).
fn attachment_strip(s: &AppState) -> El {
    let active = s.active_agent_process_id();
    row()
        .key("conv-attachments")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(8.0)
        .px(8.0)
        .pt(8.0)
        .items_center()
        .children(
            s.conversation
                .attachments
                .iter()
                .map(|attachment| attachment_chip(attachment, attachment.remote(active))),
        )
}

/// One attachment chip (Penpot Page 05): `max-w-72 rounded-md border px-2 py-1 text-xs`,
/// ready/uploading `border-border/60 bg-muted/30`, failed or remote `border-destructive/50`
/// with destructive text; a 10px muted subtitle; muted `↻` (errors only) and `×`.
fn attachment_chip(attachment: &ComposerAttachment, remote: bool) -> El {
    let c = ds::c();
    let failed = matches!(attachment.status, AttachmentStatus::Error(_)) || remote;
    let uploading = attachment.status == AttachmentStatus::Uploading && !remote;
    let mut chip = row()
        .key(format!("conv-att-{}", attachment.id))
        .max_w(288.0)
        .min_w(0.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .radius(r::MD)
        .items_center()
        .border(1.0, if failed { c.danger.alpha(0.50) } else { c.border_60 })
        .fill(if failed { Color::TRANSPARENT } else { c.muted.alpha(0.30) });

    if attachment.image() && !failed {
        chip = chip.child(
            col()
                .w(44.0)
                .h(36.0)
                .radius(r::BASE)
                .fill(c.muted)
                .center()
                .child(icon(&icons::IMAGE, 14.0).color(c.text_muted)),
        );
    }

    chip = chip.child(
        col()
            .min_w(0.0)
            .shrink()
            .child(
                text(attachment.name.clone())
                    .font(ty::caption())
                    .color(if failed { c.danger } else { c.primary })
                    .truncate(),
            )
            .child(
                text(attachment.subtitle(remote))
                    .font(ty::micro())
                    .color(c.text_muted)
                    .truncate(),
            ),
    );

    if uploading {
        chip = chip.child(
            icon(&icons::LOADER_CIRCLE, 12.0)
                .color(c.text_muted)
                .looping(LoopSpec::rotation(0.9))
                .label("Uploading"),
        );
    }
    if matches!(attachment.status, AttachmentStatus::Error(_)) && !remote {
        let id = attachment.id.clone();
        chip = chip.child(chip_action(
            format!("conv-att-retry-{}", attachment.id),
            &icons::ROTATE_CW,
            format!("Retry {}", attachment.name),
            move |st: &mut AppState| st.retry_attachment(&id),
        ));
    }
    let id = attachment.id.clone();
    chip.child(chip_action(
        format!("conv-att-remove-{}", attachment.id),
        &icons::CLOSE,
        format!("Remove {}", attachment.name),
        move |st: &mut AppState| st.remove_attachment(&id),
    ))
}

fn chip_action(
    key: String,
    glyph: &'static rune::Icon,
    label: String,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .focusable(true)
        .label(label.clone())
        .help(label)
        .w(16.0)
        .h(16.0)
        .radius(r::BASE)
        .center()
        .hover_fill(c.row_hover)
        .press_scale(0.95)
        .on_press(on_press)
        .child(icon(glyph, 12.0).color(c.text_muted))
}

/// Mounts the inline `/` command `PopupList` above the composer while the draft is a single
/// leading `/query` token and the harness offers commands.
fn mount_slash_popup(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let open = s.active_slash_query().is_some();
    let commands = if open {
        s.slash_candidates()
    } else {
        Vec::new()
    };
    let items: Vec<PopupItem> = commands
        .iter()
        .map(|command| {
            let mut item = PopupItem::new(command.name.clone(), format!("/{}", command.name));
            if let Some(description) = &command.description {
                item = item.description(description.clone());
            }
            item
        })
        .collect();
    let active = (!items.is_empty()).then_some(
        s.conversation
            .slash_active
            .min(items.len().saturating_sub(1)),
    );
    components::mention_popup(
        "conv-slash",
        "conv-composer-card",
        open,
        items,
        active,
        "No matching commands",
        |st: &mut AppState, i| st.conversation.slash_active = i,
        |st: &mut AppState, name, _| st.complete_slash(name),
        |st: &mut AppState| st.dismiss_slash(),
        k,
        layer,
    );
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
    let ring = usage_ring(percent.unwrap_or(0), tone, tone.alpha(0.20));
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
            .h(sz::BTN_SM)
            .px(6.0)
            .gap(6.0)
            .radius(r::MD)
            .center_y()
            .fill(if open { c.chip_active } else { Color::TRANSPARENT })
            .hover_fill(c.row_hover)
            .press_scale(0.97)
            .on_press(|st: &mut AppState| st.conversation.usage_open = !st.conversation.usage_open)
            .children(percent.is_some().then_some(ring))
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

/// `IntegratedUsageMeter.vue`'s 16px ring: a 2px track at 20% and the filled arc from twelve
/// o'clock, round-capped (`r=6`, `stroke-width=2`).
fn usage_ring(percent: u32, tone: Color, track: Color) -> El {
    let fraction = (percent.min(100) as f32) / 100.0;
    el()
        .key("conv-usage-ring")
        .w(16.0)
        .h(16.0)
        .a11y_hidden()
        .shape_with(move |[w, h], _| {
            let (cx, cy, radius) = (w / 2.0, h / 2.0, 6.0);
            let point = |t: f32| {
                let angle = -std::f32::consts::FRAC_PI_2 + t * std::f32::consts::TAU;
                [cx + radius * angle.cos(), cy + radius * angle.sin()]
            };
            let full: Vec<[f32; 2]> = (0..48).map(|i| point(i as f32 / 48.0)).collect();
            let mut shape = Shape::new().stroke_with(full, true, 2.0, LineCap::Round, track);
            if fraction > 0.0 {
                let steps = ((48.0 * fraction).ceil() as usize).max(2);
                let arc: Vec<[f32; 2]> =
                    (0..=steps).map(|i| point(fraction * i as f32 / steps as f32)).collect();
                shape = shape.stroke_with(arc, false, 2.0, LineCap::Round, tone);
            }
            shape
        })
}

#[cfg(test)]
mod tests {
    use rune::{Env, Ime, Key, KeyEvent, Mods, Runtime};

    use crate::state::conversation::ConversationUiState;
    use crate::state::{AppState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements()
            .into_iter()
            .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn press(rt: &mut Runtime<AppState>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        settle(rt);
    }

    /// Types into the focused composer, replacing the draft, as the owner would.
    fn draft(rt: &mut Runtime<AppState>, text: &str) {
        for _ in 0..rt.state.composer.text.chars().count() {
            press(rt, Key::Backspace);
        }
        rt.ime(Ime::Commit(text.into()));
        settle(rt);
        assert_eq!(rt.state.composer.text, text);
    }

    fn desk() -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.conversation = ConversationUiState::demo_shell();
        state.conversation_status = "idle".into();
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        // The TextArea's key is generated: focus it with a real press on its centre.
        let field = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Message composer"))
            .expect("composer field");
        let [x, y, w, h] = field.target;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        assert!(rt.has_focus(), "the composer takes focus");
        rt
    }

    #[test]
    fn slash_menu_completes_by_keyboard_and_escape_dismisses_it() {
        let mut rt = desk();
        assert!(!live(&rt, "conv-slash-content"), "no menu without a leading slash");

        draft(&mut rt, "/co");
        let names: Vec<String> = rt.state.slash_candidates().into_iter().map(|c| c.name).collect();
        // Vue's rankCommands: prefix matches, then shorter names, then harness order.
        assert_eq!(names, ["cost", "compact", "context", "compact-history"]);
        assert!(live(&rt, "conv-slash-content"), "the menu mounts above the composer");

        // Down moves the highlight, Up wraps back, Enter completes the highlighted command.
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.conversation.slash_active, 1);
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.conversation.slash_active, 0);
        press(&mut rt, Key::Down);
        let second = names[1].clone();
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.composer.text, format!("/{second} "));
        assert_eq!(rt.state.composer.focus, second.len() + 2, "caret sits after the space");
        assert!(rt.state.active_slash_query().is_none());
        assert!(!live(&rt, "conv-slash-content"), "completion closes the menu");

        // Escape dismisses this query only; typing another reopens it.
        draft(&mut rt, "/cl");
        assert!(live(&rt, "conv-slash-content"));
        press(&mut rt, Key::Escape);
        assert!(rt.state.active_slash_query().is_none());
        assert_eq!(rt.state.composer.text, "/cl", "Escape keeps the draft");
        assert!(!live(&rt, "conv-slash-content"));
        press(&mut rt, Key::Backspace);
        assert_eq!(rt.state.composer.text, "/c");
        assert!(live(&rt, "conv-slash-content"), "a new query reopens the menu");

        // A space ends the command token.
        draft(&mut rt, "/compact now");
        assert!(rt.state.active_slash_query().is_none());
    }

    #[test]
    fn blocked_attachments_dim_send_and_keep_the_draft() {
        let mut rt = desk();
        rt.update(|s, _| s.conversation.attachments = ConversationUiState::demo_attachments());
        draft(&mut rt, "ship it");
        assert!(rt.state.attachments_block_send().is_some(), "uploading or failed chips block send");
        for id in ["conv-attachments", "conv-send-btn"] {
            assert!(live(&rt, id), "{id} mounted");
        }
        rt.update(|s, _| s.send_chat_message());
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "ship it");
        assert_eq!(rt.state.conversation.attachments.len(), 4);
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("{key} mounted"))
            .target
    }

    /// A phone at 390×844 with a long model name, idle and then working.
    fn phone(status: &str) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.drawer_open = false;
        state.conversation = ConversationUiState::demo_shell();
        if let Some(snapshot) = &mut state.conversation.snapshot {
            let model = &mut snapshot.controls.selectors[0];
            for option in &mut model.options {
                option.label = format!("{} with an exceptionally long model name", option.label);
            }
        }
        state.conversation_status = status.into();
        state.composer = rune::TextEdit::new("");
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn phone_toolbar_keeps_every_control_inside_the_composer() {
        for (status, action) in [("idle", "conv-send-btn"), ("working", "conv-stop-btn")] {
            let rt = phone(status);
            let [cx, _, cw, _] = rect(&rt, "conv-composer-card");
            let right = cx + cw;
            assert!(right <= 390.0 - 6.0, "{status}: composer reaches {right}");
            assert!(!live(&rt, "conv-usage"), "{status}: phones hide the usage meter");
            assert!(!live(&rt, "conv-status-pill"), "{status}: no invented status pill");

            for key in [action, "conv-attach-btn", "conv-drawer-btn"] {
                let [x, _, w, _] = rect(&rt, key);
                assert!(w >= 31.5, "{status}: {key} keeps its 32px ({w})");
                assert!(x >= cx && x + w <= right, "{status}: {key} [{x}, {w}] escapes {right}");
            }
            // Every control in the bar, the shrinking model picker included.
            let bar: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains("conv-composer-bar") && e.target[2] > 0.0)
                .collect();
            assert!(bar.len() >= 4, "{status}: toolbar children found");
            for e in bar {
                let [x, _, w, _] = e.target;
                assert!(
                    x >= cx - 0.5 && x + w <= right + 0.5,
                    "{status}: {:?} [{x}, {w}] escapes {right}",
                    e.key.as_deref().or(e.label.as_deref())
                );
            }
        }
    }

    #[test]
    fn working_shows_label_ring_and_stop_instead_of_send() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.conversation = ConversationUiState::demo_interactive();
        state.conversation_status = "working".into();
        state.composer = rune::TextEdit::new("");
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 1800.0), Env::new(true, 1.0));
        settle(&mut rt);
        for key in ["conv-working-label", "conv-stop-btn"] {
            assert!(live(&rt, key), "{key} mounted while working");
        }
        assert!(!live(&rt, "conv-send-btn"), "Stop replaces Send on an empty draft");
        assert!(!live(&rt, "conv-status-pill"));

        // A pending approval still reads as Working…, without the old pill.
        rt.update(|s, _| s.conversation_status = "idle".into());
        settle(&mut rt);
        assert!(live(&rt, "conv-working-label") && live(&rt, "conv-stop-btn"));

        // A draft turns Stop back into Send (queued behind the turn).
        rt.update(|s, _| s.composer = rune::TextEdit::new("next"));
        settle(&mut rt);
        assert!(live(&rt, "conv-send-btn") && !live(&rt, "conv-stop-btn"));
    }
}
