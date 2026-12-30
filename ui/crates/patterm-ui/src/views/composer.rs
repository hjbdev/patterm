//! The floating composer (`IntegratedComposer.vue` — Penpot Page 04):
//! - `bg-muted/50`, `border-foreground/[0.07]`, `rounded-xl` (`12px`), the editor at
//!   `px-4 pt-3 pb-1 min-h-14 max-h-44` in 14/20,
//! - borderless `MentionChip` pills (`bg-purple-400/15`, `text-purple-200`, `r=10.8`),
//! - ONE unified `ControlPicker` (`Combobox`) for every selector, `h-8 max-w-56` ghost
//!   triggers over `w-80` menus whose list stops at `max-h-72`,
//! - `32×32` `rounded-md` Send/Stop buttons, `Take control` and `Sending…`,
//! - the goal chip (`IntegratedGoalChip.vue`) and usage meter (`IntegratedUsageMeter.vue`),
//! - the `@` mention menu (Agents, Bots, Processes, New agents) and `/` command menu, both
//!   spanning the card (`inset-x-2 max-h-80`),
//! - attachment chips, the working border (`ComposerWorkingBorder.vue`), the background-task
//!   shelf docked flush on its top edge, and on phones the Gauge button that opens the
//!   `IntegratedControlDrawer` sheet (`views::control_drawer`).

use patterm_protocol::conversation::{ControlSelector, DeliveryStatus, GoalStatus};
use rune::{
    Color, El, GrowthSpec, LineCap, LoopSpec, PillStyle, ScrollSpec, Shape, SurfaceFit, TextStyle,
    col, el, icon, row, spacer, text,
};
use rune_kit::{ComboboxOption, Kit, Menu, MenuItem, Placement, PopupItem, TextArea};
use rune_theme_opencode::icons as glyphs;

use crate::attach::AttachSource;
use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::motion;
use crate::state::AppState;
use crate::state::conversation::{
    AttachmentStatus, ComposerAttachment, MentionKind, match_segments, mention_match,
};
use crate::views::conversation_cards::{self, compact_tokens, context_percent, usage_tone};

/// The `@` and `/` menus span the composer card less `inset-x-2`.
const MENU_W: f32 = sz::CONVERSATION_MAX_W - 2.0 * 16.0 - 2.0 * 8.0;
/// Height of the phone composer area a passive mention/command drawer clears at the bottom.
const MENTION_SHEET_LIFT: f32 = 176.0;

/// The composer column: interactive cards, the docked task shelf, the prompt card, its
/// toolbar, and any open selector / `@` mention overlays pushed into `layer`.
pub fn region(
    s: &AppState,
    k: &Kit,
    mobile: bool,
    cards_max_h: f32,
    compact_bar: bool,
    still: bool,
    layer: &mut Vec<El>,
) -> El {
    let cards = conversation_cards::cards(s, k, mobile, layer);
    let mut column = col()
        .key("conv-composer-region")
        .w_full()
        .max_w(s.conversation_width())
        .self_center()
        // `IntegratedComposer.vue`: `px-4` on every width.
        .px(16.0)
        .pb(if mobile { 10.0 } else { 16.0 })
        .pt(4.0)
        .gap(8.0)
        .animated_changes()
        .motion(motion::SHELF_GLIDE);

    if !cards.is_empty() {
        column = column.child(
            col()
                .key("conv-cards")
                .w_full()
                .min_w(0.0)
                .max_h(cards_max_h)
                .scroll(ScrollSpec::default())
                .motion(motion::SHELF_GLIDE)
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
    // The shelf sits flush on the composer's top border, without a gap. Letting the dock,
    // shelf box, and cards above it share `motion::SHELF_GLIDE` keeps the shelf's bottom edge
    // and header bar locked to the composer while its top edge glides smoothly upwards.
    column.child(
        col()
            .key("conv-composer-dock")
            .w_full()
            .min_w(0.0)
            .motion(motion::SHELF_GLIDE)
            .children(conversation_cards::task_shelf(s))
            .child(composer_card(s, k, mobile, compact_bar, still, layer).arrives_whole()),
    )
}

/// `IntegratedComposer.vue:372-379`.
fn placeholder(s: &AppState, ended: bool) -> String {
    if ended {
        return if s.active_session().is_some() {
            "Choose a recovery option above".into()
        } else {
            "This session has ended".into()
        };
    }
    if s.goal_mode() {
        return "Describe when the work is done…".into();
    }
    if s.active_session_is_provisioning_sandbox() {
        return "Message agent (queued until sandbox is ready)…".into();
    }
    let mut parts = vec!["Message agent"];
    if s.mentionable() {
        parts.push("type @ for agents");
    }
    if !s.composer_commands().is_empty() {
        parts.push("/ for commands");
    }
    parts.join(", ")
}

fn composer_card(
    s: &AppState,
    k: &Kit,
    mobile: bool,
    compact_bar: bool,
    still: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let ended = s.conversation_ended();
    let controlling = s.conversation_controlling();
    let offline =
        s.reconnecting() || s.workbench_missing() || s.conversation.missing_peer.is_some();
    let sending = s.conversation.sending();
    let busy = s.turn_running();
    let working = s.turn_status() == DeliveryStatus::Working && !ended;
    let goal_mode = s.composing_goal();
    let restartable = s.can_restart_agent();
    let can_send = s.can_send_message();
    let selectors_disabled = !controlling || sending || ended;

    let mention_bg = c.mention_bg;
    let mention_fg = c.mention_fg;
    let pills = s.pill_styles(&s.composer);

    // Vue `IntegratedComposer.vue:386`: `min-h-14 max-h-44 px-4 pt-3 pb-1 text-sm leading-5`.
    // Build with `composer_kit()` (`14/20`, `padding: 0`) and apply `px(16) pt(12) pb(4)` directly
    // on the `textbox_container` so padding isn't doubled and clicking anywhere in the inset focuses.
    let attach_disabled = !controlling || ended || goal_mode;
    let editor = TextArea::new(&s.composer)
        .plain()
        .placeholder(placeholder(s, ended))
        .label(if goal_mode {
            "Goal: describe when the work is done"
        } else {
            "Message composer"
        })
        .width(None)
        .auto_grow(2, 8)
        // `max-h-44`.
        .max_height(176.0)
        // A stopped agent that can resume still takes `/restart` and `/resume`.
        .read_only((ended && !restartable) || (!controlling && !offline))
        // `ComposerMention`: each chip drawn the way the sent message shows it.
        .pill_style(move |token| {
            pills.get(token).copied().unwrap_or_else(|| {
                PillStyle::new()
                    .bg(mention_bg)
                    .fg(mention_fg)
                    .radius(r::MD)
                    .pad_x(6.0)
                    .margin_x(1.0)
            })
        })
        .on_edit(|st: &mut AppState| &mut st.composer)
        .on_change(|st: &mut AppState, _| st.on_composer_changed())
        .on_input_selection(|st: &mut AppState, _| st.on_composer_changed())
        .on_key_preview(|st: &mut AppState, ev, _| {
            st.handle_composer_slash_key(ev)
                || st.handle_composer_mention_key(ev)
                || st.handle_composer_goal_key(ev)
        })
        .on_submit(|st: &mut AppState, _| st.send_chat_message())
        // Pasted MCP callbacks complete locally and never enter the draft; pasted files attach
        // as Attach adds them, under the same conditions.
        .on_input_paste(move |st: &mut AppState, content, _| {
            if st.mcp_intercept_callback_paste(content.text()) {
                return true;
            }
            !attach_disabled && st.paste_attachments(content)
        })
        .build(ds::kit::composer_kit())
        .px(16.0)
        .pt(12.0)
        .pb(4.0);

    // `flex min-h-11 items-center gap-2 px-2 pb-1`. Only the pickers, goal chip and status
    // shrink; Attach, Gauge and Send/Stop keep their 32px so a 390px phone never pushes them
    // past the card's edge.
    let mut toolbar = row()
        .key("conv-composer-bar")
        .w_full()
        .min_w(0.0)
        .min_h(44.0)
        .px(8.0)
        .pb(4.0)
        .gap(8.0)
        .center_y();

    if !mobile {
        // `-mr-1.5 hidden h-8 w-7 sm:flex`: which agent CLI runs this conversation.
        toolbar = toolbar.child(
            col()
                .key("conv-harness")
                .w(28.0)
                .h(sz::BTN_SM)
                .mr(-6.0)
                .center()
                .help(format!("Running on {}", active_harness(s)))
                .child(icon(icons::harness_icon(&active_harness(s)), 14.0).color(c.text_muted)),
        );
    }
    // Vue hides every picker on phones (`hidden sm:flex`) behind the drawer. The phone bar
    // still carries the model picker here because `views::verification`'s
    // `model_combobox_with_50_options_stays_bounded_and_keyboard_navigable` opens it at
    // 390px; dropping it needs that test updated first.
    for (index, selector) in s.conversation.selectors().iter().enumerate() {
        if mobile && index > 0 {
            continue;
        }
        toolbar = toolbar.child(
            selector_control(s, selector, selectors_disabled, k, layer, mobile)
                .min_w(0.0)
                .shrink(),
        );
    }
    if !mobile
        && s.conversation.selectors().is_empty()
        && let Some(model) = active_model(s)
    {
        toolbar = toolbar.child(
            text(model)
                .font(ty::compact())
                .color(c.text_muted)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    }

    // The goal toggle and chip take the free space (`flex-1`); without them a spacer does.
    let toggle = (!ended && s.can_start_goal()).then(|| goal_toggle(goal_mode, controlling));
    let chip = (!ended && !goal_mode)
        .then(|| goal_chip(s, k, mobile, controlling, layer))
        .flatten();
    let goal = (toggle.is_some() || chip.is_some()).then(|| {
        row()
            .key("conv-goal-slot")
            .min_w(0.0)
            .shrink()
            .gap(4.0)
            .center_y()
            .children(toggle)
            .children(chip)
    });
    if mobile {
        // `max-sm:order-first`: the goal and the status lead a phone's row.
        toolbar = toolbar.children(goal);
        if let Some(meter) = (!ended).then(|| usage_meter(s)).flatten() {
            toolbar = toolbar.child(meter);
        }
        toolbar = toolbar.child(spacer());
    } else {
        toolbar = match goal {
            Some(chip) => toolbar
                .child(row().min_w(0.0).grow(1.0).shrink().clip_soft(0.0).center_y().child(chip)),
            None => toolbar.child(spacer()),
        };
        // `IntegratedConversation.vue` `#status` slot: a muted `Working…`, then the meter.
        if busy {
            let detail = s.conversation.working_detail().filter(|_| working && !compact_bar);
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
        if let Some(meter) = (!ended).then(|| usage_meter(s)).flatten() {
            toolbar = toolbar.child(meter);
        }
    }

    if sending {
        toolbar = toolbar.child(
            text("Sending…")
                .key("conv-sending")
                .role("status")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }

    let mut attach = row()
        .key("conv-attach-btn")
        .role("button")
        .focusable(!attach_disabled)
        .label("Attach files")
        .help("Attach files")
        .w(sz::BTN_SM)
        .h(sz::BTN_SM)
        .radius(r::MD)
        .center()
        .fill(Color::TRANSPARENT)
        .child(icon(&icons::PLUS, 16.0).color(c.text_muted));
    attach = if attach_disabled {
        attach.disabled(true).opacity(0.5)
    } else {
        attach.hover_fill(c.row_hover).press_fill(c.row_active).press_scale(0.95)
    };
    toolbar = toolbar.child(attach_menu(s, attach, !attach_disabled, Placement::TopEnd, k, layer));

    // Phones keep one row: the pickers move into the agent settings drawer (`max-sm:order-2`).
    if mobile && !s.conversation.selectors().is_empty() {
        let summary = s
            .conversation
            .selectors()
            .iter()
            .map(crate::state::conversation::selected_label)
            .collect::<Vec<_>>()
            .join(" · ");
        let drawer = components::icon_button(
            "conv-drawer-btn",
            &icons::GAUGE,
            "Agent settings",
            sz::BTN_SM,
            |st: &mut AppState| st.open_control_drawer(),
        )
        .help(summary);
        toolbar = toolbar.child(if selectors_disabled {
            drawer.disabled(true).opacity(0.5)
        } else {
            drawer
        });
    }

    if !controlling && !offline && (!ended || s.active_session().is_some()) {
        toolbar = toolbar.child(
            row()
                .key("conv-take-control")
                .role("button")
                .focusable(true)
                .label("Take control")
                .h(sz::BTN_SM)
                .px(12.0)
                .radius(r::MD)
                .center()
                .fill(c.primary)
                .hover_brightness(0.92)
                .press_scale(0.97)
                .on_press(|st: &mut AppState| st.take_control())
                .child(
                    text("Take control")
                        .font(TextStyle::new(12.0, 500.0).lh(16.0))
                        .color(c.primary_fg)
                        .single_line(),
                ),
        );
    } else if s.can_stop_turn() {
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
        let title = if goal_mode {
            "Set goal".to_owned()
        } else if sending && !can_send {
            "Sending".to_owned()
        } else if s.prompt_pending() && !can_send {
            "Resolve the pending delivery before sending again".to_owned()
        } else if let Some(blocked) = s.attachments_block_send() {
            blocked
        } else if busy {
            "The agent is working: this joins its queue".to_owned()
        } else {
            "Send message".to_owned()
        };
        let mut send = row()
            .key("conv-send-btn")
            .role("button")
            .focusable(can_send)
            .label(if goal_mode {
                "Set goal"
            } else if sending && !can_send {
                "Sending"
            } else if busy {
                "Queue prompt"
            } else {
                "Send message"
            })
            .help(title)
            .w(sz::BTN_SM)
            .h(sz::BTN_SM)
            .radius(r::MD)
            .center()
            .fill(c.primary)
            .child(icon(&icons::ARROW_UP, 16.0).color(c.primary_fg));
        send = if can_send {
            send.hover_brightness(0.92)
                .press_scale(0.95)
                .on_press(|st: &mut AppState| st.send_chat_message())
        } else {
            send.disabled(true).opacity(0.5)
        };
        toolbar = toolbar.child(send);
    }

    mount_mention_popup(s, "conv-mentions", "conv-composer-anchor", MENU_W, mobile, k, layer);
    mount_slash_popup(s, k, mobile, layer);
    mount_resume_picker(s, k, mobile, layer);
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
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.35))
        // The `@` and `/` menus anchor here: `inset-x-2 bottom-full mb-2`.
        .child(el().key("conv-composer-anchor").w_full().h(0.0).px(8.0).a11y_hidden());
    if !s.conversation.attachments.is_empty() && !goal_mode {
        card = card.child(attachment_strip(s));
    }
    card = card
        .child(col().key("conv-composer-input-wrap").w_full().min_h(56.0).child(editor))
        .child(toolbar);
    if working {
        card = card.child(working_border(still));
    }
    card.on_drop_file_handles(|st: &mut AppState, files, _| st.drop_attachments(files))
        .accepts_drag(|st: &AppState, _| st.composer_takes_attachments())
}

/// A composer's `+` button and the menu it opens: every place this device can attach from.
pub(super) fn attach_menu(
    s: &AppState,
    button: El,
    enabled: bool,
    placement: Placement,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let open = enabled && s.attach_menu_open;
    let button = if enabled {
        button.on_press(|st: &mut AppState| st.attach_menu_open = true)
    } else {
        button
    };
    let mut menu = Menu::new("attach-menu")
        .label("Attach")
        .trigger(button)
        .open(open)
        .placement(placement)
        .gutter(8.0)
        .padding(8.0)
        .min_width(208.0)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .on_close(|st: &mut AppState| st.attach_menu_open = false);
    for source in AttachSource::available() {
        let (key, label, glyph) = match source {
            AttachSource::Camera => ("attach-camera", "Camera", &icons::CAMERA),
            AttachSource::Photos => ("attach-photos", "Photos", &icons::IMAGE),
            AttachSource::Files => ("attach-files", "Files", &icons::PAPERCLIP),
        };
        // The rows' 12px inset, pulled in to match the 6px above and below the circle.
        let lead = row()
            .w(sz::BTN_LG)
            .h(sz::BTN_LG)
            .ml(-6.0)
            .mr(4.0)
            .radius(r::FULL)
            .center()
            .fill(c.muted)
            .child(icon(glyph, 20.0).color(c.primary));
        menu = menu.item(MenuItem::new(label).key(key).lead(lead).on_select_tx(
            move |st: &mut AppState, tx: &mut rune::Tx| st.pick_attachments(source, tx),
        ));
    }
    menu.build(if open { ds::kit::attach_menu_kit() } else { k }, layer)
}

/// `IntegratedComposer.vue:186-200`: the `h-8` ghost `Target` toggle. At rest it is the icon
/// alone in muted; in goal mode it reads `Goal` on `bg-muted` in the foreground tone.
fn goal_toggle(on: bool, controlling: bool) -> El {
    let c = ds::c();
    let tone = if on { c.primary } else { c.text_muted };
    let mut toggle = row()
        .key("conv-goal-toggle")
        .role("button")
        .focusable(controlling)
        .checked(on)
        .label(if on {
            "Goal mode: describe when the work is done. Turn off"
        } else {
            "Set a goal"
        })
        .help(if on {
            "Back to messages (Esc)"
        } else {
            "Set a goal the agent works toward until it is met"
        })
        .h(sz::BTN_SM)
        .gap(6.0)
        .radius(r::MD)
        .center()
        .fill(if on { c.muted } else { Color::TRANSPARENT })
        .child(icon(&icons::TARGET, 14.0).color(tone).a11y_hidden());
    toggle = if on {
        toggle.px(8.0).child(
            text("Goal")
                .font(TextStyle::new(12.0, 440.0).lh(16.0))
                .color(tone)
                .single_line(),
        )
    } else {
        toggle.w(sz::BTN_SM)
    };
    if !controlling {
        return toggle.disabled(true).opacity(0.5);
    }
    toggle
        .hover_fill(if on { c.muted } else { c.row_hover })
        .press_fill(c.row_active)
        .press_scale(0.97)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.toggle_goal_mode();
        })
}

/// `IntegratedGoalChip.vue`: a ghost `h-8 max-w-64` chip with a tinted `Target`, the
/// objective and its round; its `w-80` popover holds the round, budget and actions.
fn goal_chip(
    s: &AppState,
    k: &Kit,
    mobile: bool,
    controlling: bool,
    layer: &mut Vec<El>,
) -> Option<El> {
    let c = ds::c();
    let goal = s.conversation.goal()?;
    let support = s.conversation.snapshot().and_then(|snap| snap.controls.goals);
    let complete = goal.status == GoalStatus::Complete;
    let tint = match goal.status {
        GoalStatus::Active => c.primary,
        GoalStatus::Paused | GoalStatus::Limited => c.warning,
        GoalStatus::Complete => c.success,
        GoalStatus::Blocked | GoalStatus::Failed => c.danger,
    };
    let status_label = match goal.status {
        GoalStatus::Active => "Working toward goal",
        GoalStatus::Paused => "Goal paused",
        GoalStatus::Limited => "Goal hit its limit",
        GoalStatus::Complete => "Goal met",
        GoalStatus::Blocked => "Goal blocked",
        GoalStatus::Failed => "Goal failed",
    };
    let glyph = if complete {
        &icons::CIRCLE_CHECK
    } else {
        &icons::TARGET
    };
    let open = s.conversation.goal_open;

    let mut chip = row()
        .key("conv-goal-chip")
        .role("button")
        .focusable(true)
        .label(format!("{status_label}: {}. Show goal", goal.objective))
        .h(sz::BTN_SM)
        .min_w(0.0)
        .max_w(256.0)
        .shrink()
        .clip_soft(0.0)
        .px(8.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(if open { c.muted } else { Color::TRANSPARENT })
        .hover_fill(c.muted)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.conversation.goal_open = !st.conversation.goal_open;
        })
        .child(icon(glyph, 14.0).color(tint).a11y_hidden());
    // `max-[480px]:hidden`: a phone keeps the icon and the round.
    if !mobile {
        chip = chip.child(
            text(if complete {
                "Goal met".to_owned()
            } else {
                goal.objective.clone()
            })
            .font(TextStyle::new(12.0, 440.0).lh(16.0))
            .color(if open { c.primary } else { c.text_muted })
            .min_w(0.0)
            .shrink()
            .truncate(),
        );
    }
    if let Some(rounds) = goal.rounds.filter(|_| !complete) {
        chip = chip.child(
            text(rounds.to_string())
                .font(TextStyle::new(10.0, 400.0).lh(14.0))
                .color(c.text_muted.alpha(0.80))
                .a11y_hidden()
                .single_line(),
        );
    }

    let round_label = goal.rounds.map(|rounds| match goal.max_rounds {
        Some(max) if max > 0 => format!("Round {rounds} of {max}"),
        _ if rounds == 1 => "1 round".to_owned(),
        _ => format!("{rounds} rounds"),
    });
    let mut usage_parts = Vec::new();
    if let Some(used) = goal.tokens_used {
        usage_parts.push(match goal.token_budget {
            Some(budget) if budget > 0 => {
                format!("{} of {} tokens", compact_tokens(used), compact_tokens(budget))
            }
            _ => format!("{} tokens", compact_tokens(used)),
        });
    }
    if let Some(seconds) = goal.time_used_seconds {
        usage_parts.push(if seconds < 60 {
            format!("{seconds}s")
        } else if seconds < 3600 {
            format!("{}m", seconds / 60)
        } else {
            format!("{}h {}m", seconds / 3600, (seconds / 60) % 60)
        });
    }
    let budget_share = match (goal.tokens_used, goal.token_budget) {
        (Some(used), Some(budget)) if budget > 0 => Some((used as f32 / budget as f32).min(1.0)),
        _ => None,
    };

    let mut body = col()
        .key("conv-goal-body")
        .w_full()
        .min_w(0.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(icon(&icons::TARGET, 14.0).color(tint).a11y_hidden())
                .child(
                    text(status_label)
                        .font(TextStyle::new(12.0, 500.0).lh(16.0))
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(round_label.map(|label| {
                    text(label)
                        .key("conv-goal-round")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line()
                })),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .mt(8.0)
                .max_h(160.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(goal.objective.clone())
                        .w_full()
                        .min_w(0.0)
                        .font(TextStyle::new(14.0, 400.0).lh(20.0))
                        .color(c.primary)
                        .wrap()
                        .selectable(true),
                ),
        );
    if !usage_parts.is_empty() {
        body = body.child(
            text(usage_parts.join(" · "))
                .key("conv-goal-usage")
                .w_full()
                .mt(8.0)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }
    if let Some(share) = budget_share {
        body = body.child(
            row()
                .key("conv-goal-budget")
                .role("meter")
                .label("Token budget used")
                .w_full()
                .h(4.0)
                .mt(6.0)
                .radius(r::FULL)
                .fill(c.muted)
                .child(
                    el().h(4.0).grow(share.max(0.001)).radius(r::FULL).fill(if share >= 0.9 {
                        c.warning
                    } else {
                        c.primary.alpha(0.60)
                    }),
                )
                .child(el().h(4.0).grow((1.0 - share).max(0.001))),
        );
    }
    if let Some(reason) = goal.reason.as_ref().filter(|r| !r.is_empty()) {
        body = body.child(
            text(reason.clone())
                .w_full()
                .mt(8.0)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    if controlling {
        let can_pause = support.as_ref().is_none_or(|s| s.can_pause);
        let can_resume = support.as_ref().is_none_or(|s| s.can_resume);
        let resumable = matches!(
            goal.status,
            GoalStatus::Paused | GoalStatus::Blocked | GoalStatus::Limited
        );
        let action = |key: &str, label: &str, verb: &'static str| {
            row()
                .key(key.to_owned())
                .role("button")
                .focusable(true)
                .label(label.to_owned())
                .h(28.0)
                .px(8.0)
                .radius(r::MD)
                .center()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.muted.alpha(0.60))
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.goal_action(verb);
                })
                .child(
                    text(label.to_owned())
                        .font(TextStyle::new(12.0, 500.0).lh(16.0))
                        .color(c.primary)
                        .single_line(),
                )
        };
        let mut actions = row()
            .key("conv-goal-actions")
            .w_full()
            .mt(12.0)
            .gap(4.0)
            .center_y()
            .child(spacer());
        if can_pause && goal.status == GoalStatus::Active {
            actions = actions.child(action("conv-goal-pause", "Pause", "pause"));
        } else if can_resume && resumable {
            actions = actions.child(action("conv-goal-resume", "Resume", "resume"));
        }
        body = body.child(actions.child(action("conv-goal-clear", "Clear", "clear")));
    }

    if mobile {
        if open {
            layer.push(components::bottom_sheet(
                "conv-goal",
                "Goal",
                s.sheet_bottom_inset(),
                |st: &mut AppState| st.conversation.goal_open = false,
                [body],
            ));
        }
        Some(chip)
    } else {
        Some(
            crate::components::overlay::popover("conv-goal", chip, open, |st: &mut AppState| {
                st.conversation.goal_open = false
            })
            .placement(Placement::TopStart)
            .gutter(6.0)
            .width(320.0)
            .padding(12.0)
            .surface_fill(c.popover)
            .backdrop_blur(0.0)
            .label("Goal")
            .child(body)
            .build(k, layer),
        )
    }
}

/// `ComposerWorkingBorder.vue`: while the agent works, a comet runs clockwise round the
/// composer's border at one speed along it, corners included, one lap every 3.6s whatever the
/// composer's size. This only reserves its place: [`crate::comet`] draws it from the render clock,
/// so moving it rebuilds nothing here.
///
/// Under reduced motion the border brightens to `primary/30` and stays still, as in Vue.
fn working_border(still: bool) -> El {
    let c = ds::c();
    let bright = c.primary.alpha(0.30);
    let edge = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(r::XL).a11y_hidden();
    if still {
        return edge.key("conv-working-border").border(1.0, bright);
    }
    crate::comet::slot(edge.key("conv-working-comet"), c.primary, bright)
}

/// The attachment strip (`flex flex-wrap items-center gap-2 px-2 pt-2`).
pub(super) fn attachment_strip(s: &AppState) -> El {
    let active = s.upload_route();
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
            s.composer_files().iter().map(|attachment| {
                attachment_chip(attachment, attachment.remote(active.as_deref()))
            }),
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
        .animated_changes()
        .transition(rune::Transition::scale(0.96).combined(rune::Transition::opacity()))
        .transition_motion(motion::POPOVER_ENTER, motion::popover_exit())
        .enter_in_instant()
        .max_w(288.0)
        .min_w(0.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .radius(r::MD)
        .items_center()
        .border(
            1.0,
            if failed {
                c.danger.alpha(0.50)
            } else {
                c.border_60
            },
        )
        .fill(if failed {
            Color::TRANSPARENT
        } else {
            c.muted.alpha(0.30)
        });

    if attachment.image() && !failed {
        let mut tile = col()
            .key(format!("conv-att-thumb-{}", attachment.id))
            .w(44.0)
            .h(36.0)
            .radius(r::BASE)
            .clip_rounded(r::BASE)
            .fill(c.muted)
            .center()
            .a11y_hidden();
        tile = match attachment.thumbnail.as_ref().filter(|image| image.error().is_none()) {
            Some(image) => tile.child(icon(&icons::IMAGE, 14.0).color(c.text_muted)).child(
                el().key(format!("conv-att-thumb-image-{}", attachment.id))
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .pixels_fit(image.pixels(), SurfaceFit::Fill),
            ),
            None => tile.child(icon(&icons::IMAGE, 14.0).color(c.text_muted)),
        };
        chip = chip.child(tile);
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

fn active_harness(s: &AppState) -> String {
    s.active_session()
        .map(|session| session.harness.clone())
        .unwrap_or_else(|| "agent".into())
}

fn active_model(s: &AppState) -> Option<String> {
    s.active_session().and_then(|session| session.model.clone())
}

/// Every composer selector (Model, Reasoning, Mode, Agent…) through ONE unified
/// `IntegratedControlPicker` primitive (`components::searchable_select`), so triggers, search
/// bars and `w-80` popovers are identical. A disabled selector shows its trigger only.
fn selector_control(
    s: &AppState,
    selector: &ControlSelector,
    disabled: bool,
    k: &Kit,
    layer: &mut Vec<El>,
    mobile: bool,
) -> El {
    let key = format!("conv-sel-{}", selector.id);
    let current_label = selector
        .options
        .iter()
        .find(|option| option.value == selector.value)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| selector.label.clone());

    let state = s.conversation.combo(&selector.id);
    let tooltip = format!("{}: {current_label}", selector.label);
    if disabled {
        return components::inline_trigger(current_label, false, tooltip)
            .key(format!("{key}-trigger-disabled"))
            .disabled(true)
            .opacity(0.5);
    }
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

    let trigger = components::inline_trigger(current_label, state.is_open(), tooltip);
    let access_id = selector.id.clone();
    let choose_id = selector.id.clone();
    let current = selector.value.clone();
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
        move |st: &mut AppState, val, _| {
            // `choose`: picking the current value only closes the menu.
            if val == current {
                st.conversation.close_all_pickers();
            } else {
                st.configure_selector(&choose_id, val);
            }
        },
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    )
}

/// `mentionRuns`: the name with its matched characters in `font-semibold text-primary`.
fn highlighted(name: &str, query: &str) -> El {
    let c = ds::c();
    // `text-sm`: 14/20.
    let base = ty::ui_row();
    let strong = TextStyle::new(14.0, 600.0).lh(20.0);
    let mut line = row().min_w(0.0).shrink();
    match mention_match(name, query) {
        Some(range) => {
            for (part, matched) in [
                (&name[..range.start], false),
                (&name[range.clone()], true),
                (&name[range.end..], false),
            ] {
                if part.is_empty() {
                    continue;
                }
                line = line.child(
                    text(part.to_owned())
                        .font(if matched { strong } else { base })
                        .color(c.primary)
                        .single_line(),
                );
            }
            line
        }
        None => line.child(
            text(name.to_owned()).font(base).color(c.primary).min_w(0.0).shrink().truncate(),
        ),
    }
}

/// Mounts the `@` menu (`IntegratedComposer.vue:16-109`) over a composer card: Agents,
/// Bots, Processes and New agents (presets, then harnesses), in that order, each row's
/// matched characters bold. The hero composer mounts it over its own card.
pub(crate) fn mount_mention_popup(
    s: &AppState,
    key: &str,
    anchor: &str,
    width: f32,
    mobile: bool,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = ds::c();
    let query = s.active_mention_query();
    let open = query.is_some();
    let query = query.unwrap_or_default();
    let candidates = if open {
        s.mention_candidates()
    } else {
        Vec::new()
    };
    let items: Vec<PopupItem> = candidates
        .iter()
        .map(|entry| {
            let (glyph, tint) = match &entry.kind {
                MentionKind::Agent(harness)
                | MentionKind::Bot(harness)
                | MentionKind::OtherProject(harness) => {
                    (icons::harness_icon(harness), c.text_muted)
                }
                MentionKind::Process => (&icons::SQUARE_TERMINAL, c.text_muted),
                MentionKind::Preset(harness) | MentionKind::Launcher(harness) => {
                    (icons::harness_icon(harness), c.warning)
                }
            };
            let mut item = PopupItem::new(entry.id.clone(), entry.name.clone())
                .leading(icon(glyph, 14.0).color(tint))
                .label_with(highlighted(&entry.name, &query));
            if let Some(detail) = &entry.detail {
                item = item.trailing(
                    text(detail.clone())
                        .font(ty::caption())
                        .color(c.text_muted)
                        .max_w(220.0)
                        .truncate(),
                );
            }
            item
        })
        .collect();
    let active = (!items.is_empty())
        .then_some(s.conversation.mention_active.min(items.len().saturating_sub(1)));
    if mobile {
        components::mention_popup_mobile(
            key,
            open,
            items,
            active,
            "No matching agents, bots, or processes",
            "Mentions",
            s.sheet_bottom_inset() + MENTION_SHEET_LIFT,
            |st: &mut AppState, i| st.conversation.mention_active = i,
            |st: &mut AppState, id, _| {
                if let Some(entry) = st.mention_candidates().into_iter().find(|e| e.id == id) {
                    st.complete_mention(&entry.token, &entry.label);
                }
            },
            |st: &mut AppState| st.dismiss_mentions(),
            k,
            layer,
        );
        return;
    }
    components::mention_popup(
        key,
        anchor,
        width,
        open,
        items,
        active,
        "No matching agents, bots, or processes",
        |st: &mut AppState, i| st.conversation.mention_active = i,
        |st: &mut AppState, id, _| {
            if let Some(entry) = st.mention_candidates().into_iter().find(|e| e.id == id) {
                st.complete_mention(&entry.token, &entry.label);
            }
        },
        |st: &mut AppState| st.dismiss_mentions(),
        k,
        layer,
    );
}

/// Mounts the inline `/` command menu above the composer while the draft is a single
/// leading `/query` token and the harness offers commands.
fn mount_slash_popup(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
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
    let active = (!items.is_empty())
        .then_some(s.conversation.slash_active.min(items.len().saturating_sub(1)));
    if mobile {
        components::mention_popup_mobile(
            "conv-slash",
            open,
            items,
            active,
            "No matching commands",
            "Commands",
            s.sheet_bottom_inset() + MENTION_SHEET_LIFT,
            |st: &mut AppState, i| st.conversation.slash_active = i,
            |st: &mut AppState, name, _| st.complete_slash(name),
            |st: &mut AppState| st.dismiss_slash(),
            k,
            layer,
        );
        return;
    }
    components::mention_popup(
        "conv-slash",
        "conv-composer-anchor",
        MENU_W,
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

/// `ResumeConversationDialog.vue`: `/resume`'s search over this harness's resumable
/// conversations in the agent's project, on the agent's host.
fn mount_resume_picker(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(picker) = s.conversation.resume.as_ref() else {
        return;
    };
    let c = ds::c();
    let label = crate::state::harness_names::harness_label(&picker.provider);
    let input = TextArea::new(&picker.query)
        .plain()
        .placeholder(format!("Resume a {label} conversation\u{2026}"))
        .label("Search conversations")
        .width(None)
        .auto_grow(1, 1)
        .on_edit(|st: &mut AppState| {
            &mut st.conversation.resume.get_or_insert_with(Default::default).query
        })
        .on_change(|st: &mut AppState, tx| {
            st.resume_query_changed();
            tx.request_poll();
        })
        .on_key_preview(|st: &mut AppState, ev, _| {
            let plain =
                !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo && !ev.mods.shift;
            match ev.key {
                rune::Key::Down if plain => {
                    st.resume_move(1);
                    true
                }
                rune::Key::Up if plain => {
                    st.resume_move(-1);
                    true
                }
                _ => false,
            }
        })
        .on_submit(|st: &mut AppState, _| st.resume_pick_highlighted())
        .build(ds::kit::composer_kit())
        .key("resume-query")
        .grow(1.0)
        .min_w(0.0);
    let search = row()
        .key("resume-search-row")
        .w_full()
        .h(62.0)
        .px(20.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border.alpha(0.70))
        .child(icon(&icons::HISTORY, 16.0).color(c.text_muted))
        .child(input);

    let visible = picker.visible();
    let mut list = col()
        .key("resume-list")
        .role("listbox")
        .label("Conversations")
        .w_full()
        .h(350.0)
        .padding(8.0)
        .scroll(ScrollSpec::default());
    if visible.is_empty() {
        let message = if picker.loading {
            "Loading conversations\u{2026}".to_owned()
        } else if picker.searching() {
            "No conversations match.".to_owned()
        } else {
            format!("No {label} conversations in this project yet.")
        };
        list = list.child(
            text(message)
                .key("resume-empty")
                .padding(16.0)
                .font(ty::body())
                .color(c.text_muted)
                .wrap(),
        );
    }
    for (index, entry) in visible.iter().enumerate() {
        let id = entry.id.clone();
        let highlighted = index == picker.highlighted;
        let mut body = col()
            .grow(1.0)
            .min_w(0.0)
            .child(
                text(entry.label())
                    .font(TextStyle::new(14.0, 500.0).lh(20.0))
                    .color(c.primary)
                    .w_full()
                    .truncate(),
            )
            .child(
                text(entry.describe())
                    .font(ty::meta_11())
                    .color(c.text_muted_80)
                    .w_full()
                    .truncate(),
            );
        if let Some(matched) = entry.matched.as_ref()
            && let Some(preview) =
                matched.preview.as_deref().filter(|preview| !preview.trim().is_empty())
        {
            let mut line = row().w_full().min_w(0.0).clip_soft(0.0);
            let strong = TextStyle::new(12.0, 600.0).lh(16.5);
            for segment in match_segments(preview) {
                line = line.child(
                    text(segment.text)
                        .font(if segment.matched {
                            strong
                        } else {
                            ty::caption()
                        })
                        .color(if segment.matched {
                            c.primary
                        } else {
                            c.text_muted
                        })
                        .single_line(),
                );
            }
            body = body.child(line.mt(2.0).w_full().min_w(0.0));
        }
        let mut item = row()
            .key(format!("resume-row-{index}"))
            .role("option")
            .label(entry.label())
            .w_full()
            .min_h(44.0)
            .px(8.0)
            .py(8.0)
            .gap(8.0)
            .radius(r::SM)
            .center_y()
            .child(icon(icons::harness_icon(&entry.provider), 16.0).color(c.text_soft))
            .child(body);
        item = if highlighted {
            item.fill(c.muted)
        } else {
            item.hover_fill(c.muted.alpha(0.5))
        };
        if !picker.busy {
            item = item.on_press(move |st: &mut AppState| st.resume_pick(&id));
        } else {
            item = item.disabled(true);
        }
        list = list.child(item);
    }
    if picker.has_more && !picker.searching() {
        list = list.child(
            row()
                .key("resume-more")
                .role("button")
                .focusable(true)
                .label("Load more conversations")
                .w_full()
                .h(32.0)
                .center()
                .on_press(|st: &mut AppState| st.resume_load_more())
                .child(text("Load more").font(ty::caption()).color(c.text_muted).single_line()),
        );
    }

    let mut body = col().w_full().min_w(0.0).child(search).child(list);
    if let Some(error) = &picker.error {
        body =
            body.child(components::error_line(error.clone()).key("resume-error").px(20.0).pb(12.0));
    }
    components::modal_dialog(
        "resume-dialog",
        "Resume a conversation",
        None,
        if mobile { 366.0 } else { 672.0 },
        body,
        None,
        |st: &mut AppState| st.close_resume(),
        k,
        layer,
    );
}

/// `IntegratedUsageMeter.vue`: the context ring and percentage, or the cost when the
/// provider reports no context window. Hovering shows every figure in a tooltip.
fn usage_meter(s: &AppState) -> Option<El> {
    let c = ds::c();
    let usage = s.conversation.usage()?;
    let rows = conversation_cards::usage_rows(usage);
    let percent = context_percent(usage);
    let tone = usage_tone(percent);
    let mut tooltip = rows.clone();
    if let Some(at) = usage.last_model_activity_at.as_deref() {
        tooltip.push(("Last request".into(), at.get(11..16).unwrap_or(at).to_owned()));
    }
    let value = match percent {
        Some(pct) => format!("{pct}%"),
        None => match usage.cost_usd {
            Some(cost) => conversation_cards::format_cost(cost),
            None => rows
                .first()
                .map(|(_, value)| value.clone())
                .unwrap_or_else(|| compact_tokens(usage.context_tokens.unwrap_or(0))),
        },
    };
    let label = format!(
        "Session usage: {}",
        tooltip
            .iter()
            .map(|(label, value)| format!("{label} {value}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Some(
        row()
            .key("conv-usage")
            .role("button")
            .focusable(true)
            .label(label)
            .help(
                tooltip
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
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.50))
            .children(percent.map(|pct| {
                let (arc, track) = ring_strokes(pct, tone);
                usage_ring(pct, arc, track)
            }))
            .child(
                text(value)
                    .key("conv-usage-value")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            ),
    )
}

/// `usageToneClass`: a calm ring draws in `text-foreground/70`, its track at 20% of that;
/// warning and destructive rings keep their full tone over a 20% track.
fn ring_strokes(percent: u32, tone: Color) -> (Color, Color) {
    if percent >= 75 {
        (tone, tone.alpha(0.20))
    } else {
        let calm = ds::c().primary;
        (calm.alpha(0.70), calm.alpha(0.70 * 0.20))
    }
}

/// `IntegratedUsageMeter.vue`'s 16px ring: a 2px track at 20% and the filled arc from twelve
/// o'clock, round-capped (`r=6`, `stroke-width=2`).
fn usage_ring(percent: u32, tone: Color, track: Color) -> El {
    let fraction = (percent.min(100) as f32) / 100.0;
    el().key("conv-usage-ring")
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

    use patterm_protocol::conversation::DeliveryStatus;

    use crate::state::conversation::ConversationUiState;
    use crate::state::{AppState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key) && !e.exiting)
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
        // Clear both sides of the caret: the focusing click can leave it mid-draft.
        for key in [Key::Backspace, Key::Delete] {
            for _ in 0..rt.state.composer.text.chars().count() {
                press(rt, key.clone());
            }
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
        state.conversation_status = DeliveryStatus::Idle;
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        // The TextArea's key is generated: focus it with a real press on its centre.
        let [x, y, w, h] = composer_field(&rt).target;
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
        assert_eq!(
            rt.state.composer.focus,
            second.len() + 2,
            "caret sits after the space"
        );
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
    fn mcp_callback_paste_does_not_enter_the_hero_composer() {
        let mut state = AppState::demo();
        state.tab = Tab::NewConversation;
        state.mobile_screen = MobileScreen::Detail;
        state.conn = crate::state::ConnState::Live;
        state.shell.launch_prompt = rune::TextEdit::new("");
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        let field = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("hero-input") && !e.exiting)
            .expect("hero composer");
        let [x, y, w, h] = field.target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        let callback = "http://[::1]:54321/callback?state=state-2&error=access_denied";
        rt.paste_content(rune::ClipboardContent::new(callback));
        settle(&mut rt);
        assert_eq!(rt.state.shell.launch_prompt.text, "");
        assert_eq!(rt.state.settings.mcp.pending_callback_pastes.len(), 1);
        rt.paste("ordinary hero paste");
        settle(&mut rt);
        assert_eq!(rt.state.shell.launch_prompt.text, "ordinary hero paste");
    }

    #[test]
    fn mcp_callback_paste_is_consumed_and_ordinary_paste_still_enters() {
        let mut rt = desk();
        rt.update(|s, _| {
            s.conn = crate::state::ConnState::Live;
            s.settings.host.select(None);
        });
        draft(&mut rt, "keep this draft");
        let callback = "http://127.0.0.1:51234/callback?code=secret-code&state=state-1";
        rt.paste_content(rune::ClipboardContent::new(callback));
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "keep this draft");
        assert_eq!(rt.state.settings.mcp.pending_callback_pastes.len(), 1);
        assert!(rt.state.conversation.attachments.is_empty());

        // A late unhandled reply never falls back into the current (or another) draft.
        draft(&mut rt, "other thread draft");
        let token = rt.state.settings.mcp.pending_callback_pastes.iter().next().unwrap().clone();
        let reply = rt.state.settings.host.fence(&format!("settings:mcp:callback_paste:{token}"));
        rt.update(move |s, _| {
            s.settings_on_net_reply(
                &reply,
                true,
                Some(serde_json::json!({ "handled": false, "name": null })),
                None,
            );
        });
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "other thread draft");
        assert!(matches!(
            &rt.state.shell.feedback,
            Some((crate::state::shell::Feedback::ActionFailed(message), _))
                if message.contains("sign-in field")
        ));

        rt.paste(" + ordinary");
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "other thread draft + ordinary");
        assert!(rt.state.settings.mcp.pending_callback_pastes.is_empty());
    }

    #[test]
    fn blocked_attachments_dim_send_and_keep_the_draft() {
        let mut rt = desk();
        rt.update(|s, _| s.conversation.attachments = ConversationUiState::demo_attachments());
        draft(&mut rt, "ship it");
        assert!(
            rt.state.attachments_block_send().is_some(),
            "uploading or failed chips block send"
        );
        for id in ["conv-attachments", "conv-send-btn"] {
            assert!(live(&rt, id), "{id} mounted");
        }
        rt.update(|s, _| s.send_chat_message());
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "ship it");
        assert_eq!(rt.state.conversation.attachments.len(), 4);

        // Pasting an image attaches it once and inserts no text; text still pastes as text.
        let png = rune::ClipboardImage::from_rgba(1, 1, &[255, 0, 0, 255]).expect("png");
        rt.paste_content(rune::ClipboardContent::new("").with_image(png));
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "ship it");
        assert_eq!(rt.state.conversation.attachments.len(), 5);
        let pasted = rt.state.conversation.attachments.last().unwrap();
        assert_eq!(
            (pasted.name.as_str(), pasted.mime.as_str()),
            ("image.png", "image/png")
        );
        assert_eq!(
            pasted.status,
            crate::state::conversation::AttachmentStatus::Ready,
            "demo uploads settle locally"
        );
        rt.paste(" now");
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "ship it now");
        assert_eq!(rt.state.conversation.attachments.len(), 5);
        // A native file paste attaches each file by path.
        rt.paste_content(
            rune::ClipboardContent::new("notes.txt")
                .with_files([std::path::PathBuf::from("/tmp/notes.txt")]),
        );
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "ship it now");
        assert_eq!(rt.state.conversation.attachments.last().unwrap().name, "notes.txt");
        assert_eq!(rt.state.conversation.attachments.len(), 6);
        // Without control the composer takes no files.
        rt.update(|s, _| s.conversation.observing = true);
        settle(&mut rt);
        let png = rune::ClipboardImage::from_rgba(1, 1, &[0, 0, 0, 255]).expect("png");
        rt.paste_content(rune::ClipboardContent::new("").with_image(png));
        settle(&mut rt);
        assert_eq!(rt.state.conversation.attachments.len(), 6);
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("{key} mounted"))
            .target
    }

    #[test]
    fn pasted_picked_and_dropped_images_show_local_thumbnails_in_both_composers() {
        use crate::state::conversation::AttachmentStatus;

        let rgba_png = |rgba: [u8; 4]| {
            let bytes: Vec<u8> = (0..4 * 4).flat_map(|_| rgba).collect();
            rune::ClipboardImage::from_rgba(4, 4, &bytes)
                .expect("synthetic png")
                .png()
                .to_vec()
        };
        let center_pixel = |rt: &mut Runtime<AppState>, key: &str| -> [u8; 4] {
            let pixels = rt
                .capture_subtree_pixels(key)
                .unwrap_or_else(|err| panic!("capture {key}: {err}"));
            let (w, h, rgba) = pixels.to_rgba().expect("rgba");
            let i = (((h / 2) * w + w / 2) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        let wait_thumbnail = |attachment: &crate::state::conversation::ComposerAttachment| {
            let image = attachment.thumbnail.clone().expect("image attachment thumbnail");
            assert!(image.wait().is_ok(), "thumbnail decodes from a local synthetic image");
        };
        let assert_color = |pixel: [u8; 4], want: [u8; 4]| {
            assert!(
                pixel[0].abs_diff(want[0]) < 40
                    && pixel[1].abs_diff(want[1]) < 40
                    && pixel[2].abs_diff(want[2]) < 40
                    && pixel[3] > 200,
                "thumbnail shows the image itself: got {pixel:?}, want {want:?}"
            );
        };

        // Thread composer: pasted image shows its thumbnail while uploading and ready.
        let mut rt = desk();
        let red = [255, 0, 0, 255];
        let pasted =
            rune::ClipboardImage::from_rgba(4, 4, &(0..16).flat_map(|_| red).collect::<Vec<u8>>())
                .expect("pasted png");
        rt.paste_content(rune::ClipboardContent::new("").with_image(pasted));
        settle(&mut rt);
        let attachment = rt.state.conversation.attachments.last().unwrap().clone();
        let pasted_id = attachment.id.clone();
        wait_thumbnail(&attachment);
        settle(&mut rt);
        assert_color(center_pixel(&mut rt, &format!("conv-att-thumb-{pasted_id}")), red);
        rt.update(|s, _| {
            let entry = s
                .conversation
                .attachments
                .iter_mut()
                .find(|a| a.id == pasted_id)
                .expect("pasted attachment");
            entry.status = AttachmentStatus::Uploading;
        });
        settle(&mut rt);
        assert!(live(&rt, &format!("conv-att-thumb-{pasted_id}")));
        assert_color(center_pixel(&mut rt, &format!("conv-att-thumb-{pasted_id}")), red);

        // Dropped onto the thread composer card: a bounded read and decode, never from the view.
        let green = [0, 255, 0, 255];
        let [x, y, w, h] = rect(&rt, "conv-composer-card");
        rt.drop_file_handles(
            vec![
                rune::FileHandle::from_bytes("dropped.png", rgba_png(green)).with_mime("image/png"),
            ],
            Some((x + w / 2.0, y + h / 2.0)),
        );
        settle(&mut rt);
        let dropped = rt.state.conversation.attachments.last().unwrap().clone();
        assert_eq!(dropped.name, "dropped.png");
        wait_thumbnail(&dropped);
        settle(&mut rt);
        assert_color(
            center_pixel(&mut rt, &format!("conv-att-thumb-{}", dropped.id)),
            green,
        );

        // A picked path-backed image decodes on the cache worker from the local file.
        let orange = [255, 128, 0, 255];
        let path = std::env::temp_dir()
            .join(format!("patterm-composer-thumb-{}.png", crate::state::uuid::new_v4()));
        std::fs::write(&path, rgba_png(orange)).expect("write synthetic fixture");
        rt.update(|s, _| {
            s.add_attachment(rune::FileHandle::from_path(path.clone()).with_mime("image/png"));
        });
        settle(&mut rt);
        let picked_path = rt.state.conversation.attachments.last().unwrap().clone();
        wait_thumbnail(&picked_path);
        settle(&mut rt);
        assert_color(
            center_pixel(&mut rt, &format!("conv-att-thumb-{}", picked_path.id)),
            orange,
        );
        let _ = std::fs::remove_file(&path);

        // Switching threads keeps the thumbnail with its own draft and shows none in the other.
        rt.update(|s, _| s.select_session("sess_review"));
        settle(&mut rt);
        assert!(!live(&rt, &format!("conv-att-thumb-{pasted_id}")));
        assert!(rt.state.conversation.attachments.is_empty());
        rt.update(|s, _| s.select_session("sess_rune_spike"));
        settle(&mut rt);
        assert!(rt.state.conversation.attachments.iter().any(|a| a.id == pasted_id));
        assert!(live(&rt, &format!("conv-att-thumb-{pasted_id}")));
        assert_color(center_pixel(&mut rt, &format!("conv-att-thumb-{pasted_id}")), red);

        // Blank hero composer: picked and dropped images show thumbnails too, scoped to project.
        let mut state = AppState::demo();
        state.open_new_conversation();
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        open_picker(&mut rt, "hero-attach", "attach-photos");
        let blue = [0, 0, 255, 255];
        rt.resolve_file_dialog_handles(Some(vec![
            rune::FileHandle::from_bytes("picked.png", rgba_png(blue)).with_mime("image/png"),
        ]))
        .expect("answer the picker");
        settle(&mut rt);
        let picked = rt.state.composer_files().last().unwrap().clone();
        assert_eq!(picked.name, "picked.png");
        wait_thumbnail(&picked);
        settle(&mut rt);
        assert_color(center_pixel(&mut rt, &format!("conv-att-thumb-{}", picked.id)), blue);

        let yellow = [255, 255, 0, 255];
        let [x, y, w, h] = rect(&rt, "hero-card");
        rt.drop_file_handles(
            vec![
                rune::FileHandle::from_bytes("hero-drop.png", rgba_png(yellow))
                    .with_mime("image/png"),
            ],
            Some((x + w / 2.0, y + h / 2.0)),
        );
        settle(&mut rt);
        let hero_dropped = rt.state.composer_files().last().unwrap().clone();
        assert_eq!(hero_dropped.name, "hero-drop.png");
        wait_thumbnail(&hero_dropped);
        settle(&mut rt);
        assert_color(
            center_pixel(&mut rt, &format!("conv-att-thumb-{}", hero_dropped.id)),
            yellow,
        );

        rt.update(|s, _| s.select_project("proj_rune"));
        settle(&mut rt);
        assert!(
            rt.state.composer_files().is_empty(),
            "a host/project draft does not leak"
        );
        assert!(!live(&rt, &format!("conv-att-thumb-{}", picked.id)));
        rt.update(|s, _| s.select_project("proj_patterm"));
        settle(&mut rt);
        assert!(rt.state.composer_files().iter().any(|a| a.id == picked.id));
        assert_color(center_pixel(&mut rt, &format!("conv-att-thumb-{}", picked.id)), blue);

        // Unsupported formats stay on the generic icon and never decode.
        rt.update(|s, _| {
            s.add_attachment(rune::FileHandle::from_bytes("notes.txt", b"hello".to_vec()));
        });
        let text = rt.state.composer_files().last().unwrap().clone();
        assert!(text.thumbnail.is_none());
    }

    #[test]
    fn attachments_drop_on_thread_hero_and_bots_with_previews_and_guards() {
        use crate::state::conversation::AttachmentStatus;
        use rune::FileHandle;

        let rgba_png = |rgba: [u8; 4]| -> Vec<u8> {
            let bytes: Vec<u8> = (0..4 * 4).flat_map(|_| rgba).collect();
            rune::ClipboardImage::from_rgba(4, 4, &bytes)
                .expect("synthetic png")
                .png()
                .to_vec()
        };
        let wait_thumbnail = |attachment: &crate::state::conversation::ComposerAttachment| {
            let image = attachment.thumbnail.clone().expect("image attachment thumbnail");
            assert!(image.wait().is_ok(), "thumbnail decodes from a local synthetic image");
        };
        let drop_point = |rt: &Runtime<AppState>, key: &str| -> (f32, f32) {
            let [x, y, w, h] = rect(rt, key);
            (x + w / 2.0, y + h / 2.0)
        };
        let focus = |rt: &mut Runtime<AppState>, point: (f32, f32)| {
            rt.pointer_down(point.0, point.1);
            rt.pointer_up(point.0, point.1);
            settle(rt);
        };
        let fixture =
            std::env::temp_dir().join(format!("patterm-drop-{}.png", crate::state::uuid::new_v4()));
        let orange = [255, 128, 0, 255];
        std::fs::write(&fixture, rgba_png(orange)).expect("write synthetic drop fixture");

        // Thread: one multi-file drop over the text input accepts every type as one dispatch,
        // keeps distinct files with matching metadata, previews images, and ignores drops when
        // another client controls the thread.
        let mut rt = desk();
        let input = drop_point(&rt, "conv-composer-input-wrap");
        let blue = [0, 0, 255, 255];
        let png = rgba_png(blue);
        rt.drop_file_handles(
            vec![
                FileHandle::from_bytes("picked.png", png.clone()).with_mime("image/png"),
                FileHandle::from_bytes("notes.txt", b"hello".to_vec()),
                FileHandle::from_bytes("brief.pdf", b"%PDF-1.4\n".to_vec()),
                FileHandle::from_bytes("clip.mp4", b"synthetic video".to_vec())
                    .with_mime("video/mp4"),
                FileHandle::from_bytes("Makefile", b"all:\n".to_vec()),
                FileHandle::from_bytes("same.txt", b"one".to_vec()),
                FileHandle::from_bytes("same.txt", b"two".to_vec()),
            ],
            Some(input),
        );
        settle(&mut rt);
        let names: Vec<String> =
            rt.state.composer_files().iter().map(|file| file.name.clone()).collect();
        assert_eq!(
            names,
            [
                "picked.png",
                "notes.txt",
                "brief.pdf",
                "clip.mp4",
                "Makefile",
                "same.txt",
                "same.txt"
            ],
            "one drop dispatches once and keeps distinct files with matching metadata"
        );
        let mimes: Vec<&str> = rt.state.composer_files().iter().map(|f| f.mime.as_str()).collect();
        assert_eq!(
            mimes,
            [
                "image/png",
                "application/octet-stream",
                "application/pdf",
                "video/mp4",
                "application/octet-stream",
                "application/octet-stream",
                "application/octet-stream"
            ]
        );
        assert!(rt.state.composer_files().iter().all(|f| f.status == AttachmentStatus::Ready));
        let picked = rt.state.composer_files()[0].clone();
        wait_thumbnail(&picked);
        settle(&mut rt);
        assert!(live(&rt, &format!("conv-att-thumb-{}", picked.id)));

        // A native path drop is dispatched once per drop. A later drop of the same path is a
        // separate intentional attachment (the file may have changed), and drops over existing
        // chips on the composer card work too.
        let before = rt.state.composer_files().len();
        let input = drop_point(&rt, "conv-composer-input-wrap");
        rt.drop_files(vec![fixture.clone()], Some(input));
        settle(&mut rt);
        assert_eq!(rt.state.composer_files().len(), before + 1);
        let dropped = rt.state.composer_files().last().unwrap().clone();
        wait_thumbnail(&dropped);
        settle(&mut rt);
        rt.drop_files(vec![fixture.clone()], Some(drop_point(&rt, "conv-composer-card")));
        settle(&mut rt);
        assert_eq!(rt.state.composer_files().len(), before + 2);
        rt.drop_file_handles(
            vec![FileHandle::from_bytes("strip.txt", b"strip".to_vec())],
            Some(drop_point(&rt, "conv-attachments")),
        );
        settle(&mut rt);
        assert_eq!(rt.state.composer_files().len(), before + 3);

        // A plain-text drop still reaches the focused input and is not consumed by the file
        // drop target.
        let before = rt.state.composer_files().len();
        let input = drop_point(&rt, "conv-composer-input-wrap");
        rt.drop_text("plain drop text", Some(input));
        settle(&mut rt);
        assert!(rt.state.composer.text.contains("plain drop text"));
        assert_eq!(rt.state.composer_files().len(), before);

        // Observing another client's thread refuses drops.
        rt.update(|s, _| s.conversation.observing = true);
        settle(&mut rt);
        let input = drop_point(&rt, "conv-composer-input-wrap");
        rt.drop_file_handles(
            vec![FileHandle::from_bytes("blocked.txt", b"no".to_vec())],
            Some(input),
        );
        rt.drop_files(vec![fixture.clone()], Some(input));
        settle(&mut rt);
        assert_eq!(rt.state.composer_files().len(), before);
        rt.update(|s, _| s.conversation.observing = false);
        settle(&mut rt);

        // New conversation: the whole composer, including its text input and attachment strip,
        // takes drops; a pending launch refuses new files and plain text still reaches the input.
        let mut hero_state = AppState::demo();
        hero_state.open_new_conversation();
        let mut hero =
            Runtime::new(hero_state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut hero);
        let hero_input = drop_point(&hero, "hero-input");
        hero.drop_files(vec![fixture.clone()], Some(hero_input));
        settle(&mut hero);
        assert_eq!(hero.state.composer_files().len(), 1);
        let hero_picked = hero.state.composer_files()[0].clone();
        wait_thumbnail(&hero_picked);
        settle(&mut hero);
        assert!(live(&hero, &format!("conv-att-thumb-{}", hero_picked.id)));
        hero.drop_file_handles(
            vec![FileHandle::from_bytes("strip.txt", b"strip".to_vec())],
            Some(drop_point(&hero, "conv-attachments")),
        );
        settle(&mut hero);
        assert_eq!(hero.state.composer_files().len(), 2);
        let hero_input = drop_point(&hero, "hero-input");
        focus(&mut hero, hero_input);
        hero.drop_text("hero plain text", Some(hero_input));
        settle(&mut hero);
        assert!(hero.state.shell.launch_prompt.text.contains("hero plain text"));
        assert_eq!(hero.state.composer_files().len(), 2);
        hero.update(|s, _| s.shell.launch_pending = true);
        settle(&mut hero);
        let hero_input = drop_point(&hero, "hero-input");
        hero.drop_file_handles(
            vec![FileHandle::from_bytes("late.txt", b"late".to_vec())],
            Some(hero_input),
        );
        hero.drop_files(vec![fixture.clone()], Some(hero_input));
        settle(&mut hero);
        assert_eq!(hero.state.composer_files().len(), 2);

        // Bots: the chat composer takes drops over its text input and existing chips, scopes them
        // to the selected bot, previews images, keeps plain text drops and refuses a disabled bot.
        let mut bot_state = AppState::demo();
        bot_state.tab = Tab::Bots;
        bot_state.bots.selected_bot_id = Some("assistant".into());
        let mut bot =
            Runtime::new(bot_state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut bot);
        let bot_input = drop_point(&bot, "bot-composer-input");
        bot.drop_files(vec![fixture.clone()], Some(bot_input));
        settle(&mut bot);
        assert_eq!(bot.state.composer_files().len(), 1);
        let bot_picked = bot.state.composer_files()[0].clone();
        wait_thumbnail(&bot_picked);
        settle(&mut bot);
        assert!(live(&bot, &format!("conv-att-thumb-{}", bot_picked.id)));
        bot.drop_file_handles(
            vec![FileHandle::from_bytes("strip.txt", b"strip".to_vec())],
            Some(drop_point(&bot, "conv-attachments")),
        );
        settle(&mut bot);
        assert_eq!(bot.state.composer_files().len(), 2);
        let bot_input = drop_point(&bot, "bot-composer-input");
        focus(&mut bot, bot_input);
        bot.drop_text("bot plain text", Some(bot_input));
        settle(&mut bot);
        assert!(bot.state.bots.composer.text.contains("bot plain text"));
        assert_eq!(bot.state.composer_files().len(), 2);
        bot.update(|s, _| s.select_bot("catwalk"));
        settle(&mut bot);
        assert!(bot.state.composer_files().is_empty(), "another bot has no attachment");
        let catwalk_input = drop_point(&bot, "bot-composer-input");
        bot.drop_file_handles(
            vec![FileHandle::from_bytes("catwalk.txt", b"cat".to_vec())],
            Some(catwalk_input),
        );
        settle(&mut bot);
        assert_eq!(bot.state.composer_files().len(), 1);
        bot.update(|s, _| s.select_bot("assistant"));
        settle(&mut bot);
        assert_eq!(bot.state.composer_files()[0].name, bot_picked.name);
        bot.update(|s, _| {
            s.bots.bots.iter_mut().find(|b| b.id == "assistant").unwrap().enabled = false;
        });
        settle(&mut bot);
        let bot_input = drop_point(&bot, "bot-composer-input");
        bot.drop_file_handles(
            vec![FileHandle::from_bytes("disabled.txt", b"no".to_vec())],
            Some(bot_input),
        );
        settle(&mut bot);
        assert_eq!(bot.state.composer_files().len(), 2);

        let _ = std::fs::remove_file(&fixture);
    }

    /// Chooses `place` from a composer's `+` menu, which opens the picker.
    fn open_picker(rt: &mut Runtime<AppState>, button: &str, place: &str) {
        rt.click(button);
        settle(rt);
        rt.click(place);
        settle(rt);
        assert!(!live(rt, place), "choosing closes the menu");
        assert!(rt.file_dialog().is_some(), "{place} opens the picker");
    }

    #[test]
    fn attach_menu_fits_every_composer_and_works_by_keyboard() {
        type Open = fn(&mut AppState);
        let composers: [(&str, Open); 3] = [
            ("conv-attach-btn", |s| {
                s.tab = Tab::Conversation;
                s.conversation = ConversationUiState::demo_shell();
            }),
            ("hero-attach", |s| s.open_new_conversation()),
            ("bot-attach-btn", |s| {
                s.tab = Tab::Bots;
                s.shell.mobile_section = crate::state::MobileSection::Bots;
                s.bots.selected_bot_id = Some("assistant".into());
            }),
        ];
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            for (button, open) in composers {
                let mut state = AppState::demo();
                state.mobile_screen = MobileScreen::Detail;
                state.drawer_open = false;
                open(&mut state);
                let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(true, 1.0));
                settle(&mut rt);
                let at = format!("{button} at {vw}");

                rt.click(button);
                settle(&mut rt);
                assert!(!live(&rt, "attach-camera"), "{at}: a desktop has no camera screen");
                let above = rect(&rt, button)[1];
                for row in ["attach-photos", "attach-files"] {
                    let [x, y, w, h] = rect(&rt, row);
                    assert!(h >= 44.0, "{at}: {row} is {h} high");
                    assert!(
                        x >= 0.0 && x + w <= vw && y >= 0.0 && y + h <= above,
                        "{at}: {row} [{x}, {y}, {w}, {h}] stays on screen, above the button"
                    );
                }

                press(&mut rt, Key::Escape);
                assert!(!rt.state.attach_menu_open, "{at}: Escape closes it");
                assert!(rt.file_dialog().is_none());

                // Focus went back to the button, so the keyboard can open it again.
                press(&mut rt, Key::Text(" ".into()));
                assert!(rt.state.attach_menu_open, "{at}: Space opens it");
                // The first Down shows the highlight; the second moves it.
                press(&mut rt, Key::Down);
                press(&mut rt, Key::Down);
                press(&mut rt, Key::Enter);
                let (_, options) = rt.file_dialog().expect("the picker opens");
                assert_eq!(options.title, "Attach files", "{at}");
                assert!(options.filters.is_empty(), "{at}: Files takes any file");
                rt.resolve_file_dialog_handles(None).expect("cancel the picker");
                settle(&mut rt);

                open_picker(&mut rt, button, "attach-photos");
                let (_, options) = rt.file_dialog().expect("the picker opens");
                assert_eq!(options.title, "Attach photos", "{at}");
                assert!(!options.filters.is_empty(), "{at}: Photos narrows the picker");
                rt.resolve_file_dialog_handles(None).expect("cancel the picker");
                settle(&mut rt);

                rt.click(button);
                settle(&mut rt);
                rt.pointer_down(vw - 20.0, 120.0);
                rt.pointer_up(vw - 20.0, 120.0);
                settle(&mut rt);
                assert!(!rt.state.attach_menu_open, "{at}: a press outside closes it");

                rt.click(button);
                settle(&mut rt);
                rt.update(|s, _| s.open_settings(crate::state::settings::SettingsSection::Hosts));
                settle(&mut rt);
                assert!(!rt.state.attach_menu_open, "{at}: leaving the draft closes it");
            }
        }
    }

    #[test]
    fn attachment_picker_works_in_thread_hero_and_bots() {
        use rune::FileHandle;

        // Thread composer.
        let mut thread = desk();
        open_picker(&mut thread, "conv-attach-btn", "attach-files");
        thread
            .resolve_file_dialog_handles(Some(vec![FileHandle::from_bytes(
                "thread.txt",
                b"thread".to_vec(),
            )]))
            .expect("answer thread picker");
        settle(&mut thread);
        assert_eq!(thread.state.composer_files().last().unwrap().name, "thread.txt");
        open_picker(&mut thread, "conv-attach-btn", "attach-files");
        thread.resolve_file_dialog_handles(None).expect("cancel thread picker");
        settle(&mut thread);
        assert_eq!(thread.state.composer_files().len(), 1);

        // New conversation composer.
        let mut state = AppState::demo();
        state.open_new_conversation();
        let mut hero =
            Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut hero);
        open_picker(&mut hero, "hero-attach", "attach-files");
        hero.resolve_file_dialog_handles(Some(vec![FileHandle::from_bytes(
            "hero.txt",
            b"hero".to_vec(),
        )]))
        .expect("answer hero picker");
        settle(&mut hero);
        assert_eq!(hero.state.composer_files().last().unwrap().name, "hero.txt");

        // Bot composer.
        let mut bot_state = AppState::demo();
        bot_state.tab = Tab::Bots;
        bot_state.bots.selected_bot_id = Some("assistant".into());
        let mut bot =
            Runtime::new(bot_state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut bot);
        open_picker(&mut bot, "bot-attach-btn", "attach-files");
        bot.resolve_file_dialog_handles(Some(vec![FileHandle::from_bytes(
            "bot.txt",
            b"bot".to_vec(),
        )]))
        .expect("answer bot picker");
        settle(&mut bot);
        assert_eq!(bot.state.composer_files().last().unwrap().name, "bot.txt");
        open_picker(&mut bot, "bot-attach-btn", "attach-files");
        bot.resolve_file_dialog_handles(None).expect("cancel bot picker");
        settle(&mut bot);
        assert_eq!(bot.state.composer_files().len(), 1);
        assert!(bot.state.shell.feedback.is_none(), "cancellation stays silent");
    }

    /// A phone at 390×844 with a long model name, idle and then working.
    fn phone(status: DeliveryStatus) -> Runtime<AppState> {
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
        state.conversation_status = status;
        state.composer = rune::TextEdit::new("");
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn phone_slash_and_mention_menus_are_passive_bottom_drawers() {
        let mut rt = phone(DeliveryStatus::Idle);
        // Focus the composer as a phone tap does.
        let [x, y, w, h] = composer_field(&rt).target;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);

        draft(&mut rt, "/co");
        assert!(
            !live(&rt, "conv-slash-content"),
            "desktop popover is not mounted on a phone"
        );
        let sheet = rect(&rt, "conv-slash-sheet");
        assert!(
            sheet[0] >= -0.5
                && sheet[0] + sheet[2] <= 390.5
                && sheet[1] >= -0.5
                && sheet[1] + sheet[3] <= 844.5,
            "slash sheet stays in viewport: {sheet:?}"
        );
        let composer = rect(&rt, "conv-composer-card");
        assert!(
            sheet[1] + sheet[3] <= composer[1] + 1.0,
            "slash drawer sits above the composer: sheet {sheet:?} composer {composer:?}"
        );
        assert!(
            rt.elements().iter().any(|e| !e.exiting
                && e.key.as_deref().is_some_and(|k| k.starts_with("conv-slash-option-"))),
            "slash commands keep their option rows"
        );
        assert!(rt.has_focus(), "composer keeps focus while the drawer is passive");
        press(&mut rt, Key::Down);
        let second = rt.state.slash_candidates().into_iter().nth(1).unwrap().name;
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.composer.text, format!("/{second} "));
        assert!(!live(&rt, "conv-slash-sheet"), "choosing closes the slash drawer");

        draft(&mut rt, "@car");
        assert!(live(&rt, "conv-mentions-sheet"), "mention drawer opens");
        assert!(
            !live(&rt, "conv-mentions-content"),
            "no anchored mention popup on a phone"
        );
        let sheet = rect(&rt, "conv-mentions-sheet");
        assert!(
            sheet[0] >= -0.5
                && sheet[0] + sheet[2] <= 390.5
                && sheet[1] >= -0.5
                && sheet[1] + sheet[3] <= 844.5,
            "mention sheet stays in viewport: {sheet:?}"
        );
        let composer = rect(&rt, "conv-composer-card");
        assert!(
            sheet[1] + sheet[3] <= composer[1] + 1.0,
            "mention drawer sits above the composer: sheet {sheet:?} composer {composer:?}"
        );
        assert!(rt.has_focus(), "composer keeps focus for typing while mentions show");
        rt.set_keyboard_inset(300.0);
        settle(&mut rt);
        let sheet = rect(&rt, "conv-mentions-sheet");
        let composer = rect(&rt, "conv-composer-card");
        assert!(
            sheet[1] >= -0.5
                && sheet[1] + sheet[3] <= 844.5
                && sheet[1] + sheet[3] <= composer[1] + 1.0,
            "mention drawer clears keyboard and composer: sheet {sheet:?} composer {composer:?}"
        );
        rt.set_keyboard_inset(0.0);
        settle(&mut rt);
        press(&mut rt, Key::Escape);
        assert!(
            !live(&rt, "conv-mentions-sheet"),
            "Escape dismisses the mention drawer"
        );
        assert_eq!(rt.state.composer.text, "@car", "Escape keeps the draft");

        draft(&mut rt, "@");
        assert!(live(&rt, "conv-mentions-sheet"));
        let backdrop = rect(&rt, "conv-mentions-backdrop");
        rt.pointer_down(backdrop[0] + 8.0, backdrop[1] + 8.0);
        rt.pointer_up(backdrop[0] + 8.0, backdrop[1] + 8.0);
        settle(&mut rt);
        assert!(
            rt.state.active_mention_query().is_none(),
            "outside press dismisses mentions"
        );
        assert!(!live(&rt, "conv-mentions-sheet"));
    }

    #[test]
    fn phone_goal_chip_opens_a_bottom_sheet() {
        let mut rt = phone(DeliveryStatus::Idle);
        assert!(live(&rt, "conv-goal-chip"), "demo agent has an open goal");
        rt.click("conv-goal-chip");
        settle(&mut rt);
        assert!(!live(&rt, "conv-goal-content"), "no anchored goal popover on a phone");
        let sheet = rect(&rt, "conv-goal-sheet");
        assert!(
            sheet[0] >= -0.5
                && sheet[0] + sheet[2] <= 390.5
                && sheet[1] >= -0.5
                && sheet[1] + sheet[3] <= 844.5,
            "goal sheet stays in viewport: {sheet:?}"
        );
        assert!(live(&rt, "conv-goal-body") && live(&rt, "conv-goal-actions"));
        press(&mut rt, Key::Escape);
        assert!(!rt.state.conversation.goal_open, "Escape closes the goal drawer");
        assert!(!live(&rt, "conv-goal-sheet"));
    }

    #[test]
    fn phone_toolbar_keeps_every_control_inside_the_composer() {
        for (status, action) in [
            (DeliveryStatus::Idle, "conv-send-btn"),
            (DeliveryStatus::Working, "conv-stop-btn"),
        ] {
            let rt = phone(status);
            let [cx, _, cw, _] = rect(&rt, "conv-composer-card");
            let right = cx + cw;
            assert!(right <= 390.0 - 6.0, "{status:?}: composer reaches {right}");
            assert!(
                live(&rt, "conv-usage"),
                "{status:?}: phones lead the bar with the usage meter"
            );
            assert!(
                !live(&rt, "conv-harness"),
                "{status:?}: the harness slot is desktop-only"
            );
            assert!(!live(&rt, "conv-status-pill"), "{status:?}: no invented status pill");

            for key in [action, "conv-attach-btn", "conv-drawer-btn"] {
                let [x, _, w, _] = rect(&rt, key);
                assert!(w >= 31.5, "{status:?}: {key} keeps its 32px ({w})");
                assert!(
                    x >= cx && x + w <= right,
                    "{status:?}: {key} [{x}, {w}] escapes {right}"
                );
            }
            // Every control in the bar, the shrinking model picker included.
            let bar: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains("conv-composer-bar") && e.target[2] > 0.0)
                .collect();
            assert!(bar.len() >= 4, "{status:?}: toolbar children found");
            for e in bar {
                let [x, _, w, _] = e.target;
                assert!(
                    x >= cx - 0.5 && x + w <= right + 0.5,
                    "{status:?}: {:?} [{x}, {w}] escapes {right}",
                    e.key.as_deref().or(e.label.as_deref())
                );
            }
        }
    }

    fn element(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("{key} mounted"))
    }

    #[test]
    fn send_waits_for_a_draft_and_take_control_replaces_it() {
        let mut rt = desk();
        rt.update(|s, _| s.composer = rune::TextEdit::new(""));
        settle(&mut rt);
        assert!(!element(&rt, "conv-send-btn").focusable, "nothing to send yet");
        rt.update(|s, _| s.composer = rune::TextEdit::new("ship it"));
        settle(&mut rt);
        assert!(element(&rt, "conv-send-btn").focusable);

        rt.update(|s, _| s.conversation.observing = true);
        settle(&mut rt);
        assert!(live(&rt, "conv-take-control") && !live(&rt, "conv-send-btn"));
        rt.click("conv-take-control");
        settle(&mut rt);
        assert!(rt.state.conversation_controlling());
        assert!(live(&rt, "conv-send-btn"));
    }

    /// Voice typing holds its words as a composition, outside the draft's text.
    fn dictate(rt: &mut Runtime<AppState>, text: &str) {
        rt.ime(Ime::Preedit(text.into(), Some((text.len(), text.len())), vec![]));
        settle(rt);
    }

    fn composer_field(rt: &Runtime<AppState>) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Message composer"))
            .expect("composer field")
    }

    fn tap(rt: &mut Runtime<AppState>, key: &str, at: f64) {
        let [x, y, w, h] = element(rt, key).target;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        rt.touch(at as u64, rune::TouchPhase::Started, x, y, at);
        rt.touch(at as u64, rune::TouchPhase::Ended, x, y, at + 0.05);
        settle(rt);
    }

    #[test]
    fn dictated_words_send_on_the_first_tap() {
        let mut rt = phone(DeliveryStatus::Idle);
        let [x, y, w, h] = composer_field(&rt).target;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        dictate(&mut rt, "fix the login");
        assert!(rt.state.composer.text.is_empty() && rt.state.can_send_message());
        tap(&mut rt, "conv-send-btn", 1.0);
        assert!(!rt.state.composer.is_composing() && rt.state.composer.text.is_empty());
        let sent = rt.state.messages.iter().filter(|m| m.text == "fix the login").count();
        assert_eq!(sent, 1);
    }

    #[test]
    fn dictated_words_survive_leaving_the_thread() {
        let mut rt = phone(DeliveryStatus::Idle);
        let [x, y, w, h] = composer_field(&rt).target;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        dictate(&mut rt, "fix the login");
        assert!(rt.state.composer.text.is_empty() && rt.state.can_send_message());
        let home = rt.state.selected_session_id.clone().unwrap();
        let other = rt.state.sessions.iter().find(|s| s.id != home).unwrap().id.clone();
        rt.update(move |s, _| s.select_session(&other));
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "", "the words stay with their own thread");
        rt.update(move |s, _| s.select_session(&home));
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "fix the login");
        assert!(rt.state.can_send_message());
    }

    #[test]
    fn dictated_words_survive_browser_back() {
        let mut rt = phone(DeliveryStatus::Idle);
        let [x, y, w, h] = composer_field(&rt).target;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        dictate(&mut rt, "fix the login");
        assert!(rt.state.composer.is_composing());
        rt.update(|s, _| s.handle_browser_popstate());
        settle(&mut rt);
        assert_eq!(rt.state.mobile_screen, MobileScreen::Home);
        assert_eq!(rt.state.composer.text, "fix the login");
    }

    #[test]
    fn dictated_words_start_a_new_conversation() {
        let mut state = AppState::demo();
        state.tab = Tab::NewConversation;
        state.mobile_screen = MobileScreen::Detail;
        state.shell.launch_prompt = rune::TextEdit::new("");
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        tap(&mut rt, "hero-input", 1.0);
        dictate(&mut rt, "fix the login");
        assert!(element(&rt, "hero-send").focusable, "Send lights up while dictating");
        tap(&mut rt, "hero-send", 2.0);
        assert_eq!(rt.state.sessions[0].title, "fix the login");
    }

    #[test]
    fn words_dictated_while_an_agent_starts_are_kept() {
        let mut state = AppState::demo();
        state.tab = Tab::NewConversation;
        state.mobile_screen = MobileScreen::Detail;
        state.shell.launch_prompt = rune::TextEdit::new("fix the login");
        let project = state.selected_project_id.clone().unwrap();
        state.shell.launch_origin = Some((project, "fix the login".into(), vec![]));
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        tap(&mut rt, "hero-input", 1.0);
        dictate(&mut rt, "and add a test");
        assert!(rt.state.shell.launch_prompt.is_composing());
        rt.update(|s, _| {
            s.launcher_on_launch_reply(true, Some(&serde_json::json!({"session_id":"new"})));
        });
        settle(&mut rt);
        assert_eq!(rt.state.tab, Tab::NewConversation);
        rt.ime(Ime::Commit("and add a test".into()));
        settle(&mut rt);
        let kept = rt.state.shell.launch_prompt.text.matches("and add a test").count();
        assert_eq!(kept, 1, "the keyboard's own commit lands once");
    }

    #[test]
    fn goal_toggle_enters_goal_mode_and_sets_a_goal_offline() {
        let mut rt = desk();
        assert!(
            !live(&rt, "conv-goal-toggle"),
            "an open goal shows its chip, not the toggle"
        );
        rt.update(|s, _| s.goal_action("clear"));
        settle(&mut rt);
        assert!(live(&rt, "conv-goal-toggle"), "an agent without a goal offers one");
        let [_, _, w, h] = rect(&rt, "conv-goal-toggle");
        assert_eq!((w, h), (32.0, 32.0), "an h-8 icon-only ghost at rest");

        draft(&mut rt, "a message draft");
        rt.click("conv-goal-toggle");
        settle(&mut rt);
        assert!(rt.state.goal_mode());
        assert_eq!(rt.state.composer.text, "", "goal mode borrows an empty editor");
        assert_eq!(
            super::placeholder(&rt.state, false),
            "Describe when the work is done…"
        );
        assert!(
            rect(&rt, "conv-goal-toggle")[2] > 32.0,
            "the active toggle reads Goal"
        );

        // A goal is plain text: neither `@` nor `/` opens a menu.
        rt.update(|s, _| {
            s.composer = rune::TextEdit::new("@co");
            s.composer.focus = 3;
            s.composer.anchor = 3;
        });
        assert!(rt.state.active_mention_query().is_none());
        rt.update(|s, _| {
            s.composer = rune::TextEdit::new("/co");
            s.composer.focus = 3;
            s.composer.anchor = 3;
        });
        assert!(rt.state.active_slash_query().is_none());

        // Escape goes back to messages with the draft restored; the toggle returns to goal mode.
        rt.update(|s, _| {
            s.handle_composer_goal_key(&KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
        });
        settle(&mut rt);
        assert!(!rt.state.goal_mode());
        assert_eq!(rt.state.composer.text, "a message draft");
        rt.click("conv-goal-toggle");
        settle(&mut rt);
        rt.update(|s, _| s.composer = rune::TextEdit::new("All workspace checks pass"));
        settle(&mut rt);
        assert!(!live(&rt, "conv-stop-btn"));
        rt.click("conv-send-btn");
        settle(&mut rt);

        assert!(!rt.state.goal_mode(), "submitting leaves goal mode");
        assert_eq!(
            rt.state.conversation.goal().map(|g| g.objective.as_str()),
            Some("All workspace checks pass")
        );
        assert_eq!(
            rt.state.composer.text, "a message draft",
            "the message draft comes back"
        );
        assert!(live(&rt, "conv-goal-chip") && !live(&rt, "conv-goal-toggle"));
    }

    #[test]
    fn goal_mode_ends_when_the_agent_changes() {
        let mut rt = desk();
        rt.update(|s, _| {
            s.goal_action("clear");
            s.enter_goal_mode();
        });
        assert!(rt.state.goal_mode());
        rt.update(|s, _| s.selected_session_id = Some("another".into()));
        assert!(!rt.state.goal_mode());
    }

    #[test]
    fn a_stopped_agent_takes_only_restart_and_resume() {
        for goal in [false, true] {
            for (text, sends) in [
                ("/restart", true),
                ("/restart now", false),
                ("/resume", true),
                ("/new", false),
                ("hello", false),
            ] {
                let mut rt = desk();
                rt.update(|s, _| {
                    s.goal_action("clear");
                    if goal {
                        s.enter_goal_mode();
                    }
                    let id = s.selected_session_id.clone();
                    let session = s.sessions.iter_mut().find(|x| Some(&x.id) == id.as_ref());
                    session.unwrap().status = "exited".into();
                });
                rt.update(|s, _| {
                    s.composer = rune::TextEdit::new(text);
                    s.send_chat_message();
                });
                let left = rt.state.composer.text.as_str();
                assert_eq!(left.is_empty(), sends, "{text:?} with goal mode {goal}: {left:?}");
            }
        }
    }

    #[test]
    fn an_unconfirmed_prompt_holds_commands_picked_from_the_menu() {
        for pending in [false, true] {
            let mut rt = desk();
            rt.update(|s, _| {
                s.composer = rune::TextEdit::new("/rest");
                s.conversation.starting_new = pending;
                s.complete_slash("restart");
            });
            let left = rt.state.composer.text.as_str();
            assert_eq!(left, if pending { "/rest" } else { "" });
        }
    }

    #[test]
    fn a_stopped_agents_menu_says_why_restart_is_refused_offline() {
        let mut rt = desk();
        rt.update(|s, _| {
            let id = s.selected_session_id.clone();
            let session = s.sessions.iter_mut().find(|x| Some(&x.id) == id.as_ref());
            session.unwrap().status = "exited".into();
            s.conn = crate::state::ConnState::Disconnected;
            s.composer = rune::TextEdit::new("/rest");
            s.complete_slash("restart");
        });
        assert_eq!(rt.state.composer.text, "/rest");
        assert!(rt.state.shell.feedback.is_some());
    }

    #[test]
    fn goal_chip_pauses_and_clears_the_goal() {
        let mut rt = desk();
        assert!(live(&rt, "conv-goal-chip"));
        rt.click("conv-goal-chip");
        settle(&mut rt);
        assert!(live(&rt, "conv-goal-round"));
        rt.click("conv-goal-pause");
        settle(&mut rt);
        assert_eq!(
            rt.state.conversation.goal().map(|g| g.status),
            Some(patterm_protocol::conversation::GoalStatus::Paused)
        );
        rt.click("conv-goal-chip");
        settle(&mut rt);
        rt.click("conv-goal-clear");
        settle(&mut rt);
        assert!(!live(&rt, "conv-goal-chip"));
    }

    #[test]
    fn mention_menu_groups_agents_bots_processes_and_launchers_without_worktrees() {
        let mut rt = desk();
        draft(&mut rt, "@");
        let groups: Vec<u8> =
            rt.state.mention_candidates().iter().map(|c| c.kind.group()).collect();
        assert!(!groups.is_empty());
        assert!(
            groups.windows(2).all(|w| w[0] <= w[1]),
            "grouped in order: {groups:?}"
        );
        assert!(rt.state.mention_candidates().iter().all(|c| !c.id.starts_with("wt:")));
        let own = rt.state.active_agent_process_id().map(str::to_owned);
        assert!(
            rt.state
                .mention_candidates()
                .iter()
                .all(|c| own.as_deref().is_none_or(|own| !c.id.contains(own))),
            "the agent being messaged is not offered"
        );
        let menu = element(&rt, "conv-mentions-content");
        let card = element(&rt, "conv-composer-card");
        assert!(
            menu.target[1] + menu.target[3] <= card.target[1],
            "the menu opens above the card"
        );
        assert!(menu.target[3] <= 320.5, "max-h-80: {:?}", menu.target);
        assert_eq!(
            crate::state::conversation::mention_match("cargo-check", "car"),
            Some(0..3)
        );
        // Case folding that changes byte lengths only drops the highlight, never panics.
        for query in ["i", "s", "stra", "e"] {
            assert_eq!(
                crate::state::conversation::mention_match("İstanbul / STRAẞE", query),
                None
            );
        }
        assert_eq!(
            crate::state::conversation::mention_match("Ünïcode Bot", "BOT"),
            Some(10..13)
        );
        // A word-final `Σ` folds to `ς` across the whole name, as the menu's filter folds it.
        assert_eq!(
            crate::state::conversation::mention_match("ΝΙΚΟΣ", "νικος"),
            Some(0..10)
        );
        assert_eq!(
            crate::state::conversation::mention_match("Bot ΝΙΚΟΣ", "ΝΙΚΟΣ"),
            Some(4..14)
        );
        assert_eq!(crate::state::conversation::mention_match("ΝΙΚΟΣ", "νικοσ"), None);

        // `mentionLaunchers`: presets for installed harnesses, then the harnesses. A preset
        // name another preset shares (the demo's per-harness "Default") carries its harness.
        use crate::state::conversation::{MentionKind, outgoing_text};
        let launchers: Vec<_> = rt
            .state
            .mention_candidates()
            .into_iter()
            .filter(|c| c.kind.group() == 3)
            .collect();
        let first_harness = launchers
            .iter()
            .position(|c| matches!(c.kind, MentionKind::Launcher(_)))
            .expect("harness launchers");
        assert!(first_harness > 0, "presets lead: {launchers:?}");
        assert!(
            launchers[..first_harness]
                .iter()
                .all(|c| matches!(c.kind, MentionKind::Preset(_)))
        );
        assert!(launchers.iter().any(|c| c.token == "[patterm_preset:claude/Default]"));
        assert!(launchers.iter().any(|c| c.token == "[patterm_harness:claude]"));

        // A pointer press on a preset row inserts its named pill; Enter takes an agent. The
        // draft sends tokens and keeps literal `@` text; the sent bubble shows names.
        draft(&mut rt, "@opus");
        let opus = rt.state.mention_candidates().into_iter().find(|c| c.name == "Opus deep");
        let opus = opus.expect("preset offered");
        assert_eq!(opus.detail.as_deref(), Some("Claude preset"));
        assert_eq!(opus.token, "[patterm_preset:Opus deep]");
        let row = rt.find_all_by_role_in("conv-mentions-content", "option", "Opus deep");
        let [x, y, w, h] = row.first().expect("preset row").target;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "Opus deep ");
        rt.update(|s, _| {
            for (i, session) in s.sessions.iter_mut().enumerate() {
                session.process_id = format!("process_{}", 100 + i);
            }
        });
        rt.ime(Ime::Commit("and @".into()));
        settle(&mut rt);
        let agent = rt
            .state
            .mention_candidates()
            .into_iter()
            .find(|c| matches!(c.kind, MentionKind::Agent(_)))
            .expect("another live agent");
        press(&mut rt, Key::Enter);
        rt.ime(Ime::Commit("cc @nobody".into()));
        settle(&mut rt);
        let sent = format!("[patterm_preset:Opus deep] and {} cc @nobody", agent.token);
        assert_eq!(outgoing_text(&rt.state.composer), sent);
        rt.click("conv-send-btn");
        settle(&mut rt);
        assert_eq!(rt.state.messages.last().map(|m| m.text.as_str()), Some(sent.as_str()));
        let shown = format!("Opus deep and {} cc @nobody", agent.label);
        assert_eq!(rt.state.mention_display(&sent).text, shown);
        assert!(
            rt.elements()
                .into_iter()
                .filter_map(|e| e.text)
                .any(|t| { t.replace(['\u{2068}', '\u{2069}'], "") == shown }),
            "the sent bubble shows named pills"
        );
    }

    #[test]
    fn the_mention_menu_offers_other_projects_agents_last() {
        use crate::state::conversation::{ChipTone, MentionKind, outgoing_text};
        let mut rt = desk();
        rt.update(|s, _| {
            let mut other = s.projects[0].clone();
            other.id = "proj_site".into();
            other.name = "website".into();
            s.projects.push(other);
            let agent = |id: &str, title: &str, project: &str| {
                let mut session = s.sessions[1].clone();
                session.id = format!("sess_{id}");
                session.process_id = format!("process_{id}");
                session.title = title.into();
                session.project_id = project.into();
                session.parent_id = None;
                session
            };
            let mut ended = agent("22", "Review ended", "proj_site");
            ended.status = "exited".into();
            let mut paired = agent("23", "Review paired", "proj_site");
            paired.host = Some("mac-studio".into());
            // A bot's hidden project isn't in the project list.
            let hidden = agent("24", "Review hidden", "proj_bots");
            let elsewhere = agent("21", "Review", "proj_site");
            s.sessions.splice(0..0, [elsewhere, ended, paired, hidden]);
        });
        draft(&mut rt, "@");
        let all = rt.state.mention_candidates();
        let others: Vec<_> =
            all.iter().filter(|c| matches!(c.kind, MentionKind::OtherProject(_))).collect();
        assert_eq!(others.len(), 1, "{others:?}");
        assert_eq!(others[0].detail.as_deref(), Some("website"));
        assert_eq!(all.last(), Some(others[0]));
        assert!(all.iter().all(|c| !c.name.contains("hidden") && !c.name.contains("ended")));

        // An exact match elsewhere still ranks below this project's weaker one.
        draft(&mut rt, "@review");
        let names: Vec<_> = rt.state.mention_candidates().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["Review: palette keyboard", "Review"]);
        press(&mut rt, Key::Down);
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(outgoing_text(&rt.state.composer), "process_21");
        assert_eq!(rt.state.pill_styles(&rt.state.composer).len(), 1);
        let shown = rt.state.mention_display("Ask process_21");
        assert_eq!(shown.text, "Ask Review");
        assert_eq!(shown.chips[0].1.tone, ChipTone::Live);

        // The new-conversation composer offers it too, unless it launches on a paired host.
        let offered = |s: &mut AppState| {
            s.shell.launch_prompt = rune::TextEdit::new("@review");
            s.shell.launch_prompt.anchor = 7;
            s.shell.launch_prompt.focus = 7;
            s.mention_candidates().iter().any(|c| c.token == "process_21")
        };
        rt.update(|s, _| {
            s.tab = Tab::NewConversation;
            assert!(offered(s));
            assert!(s.mention_chip("process_21").is_some());
            s.selected_project_id = Some("proj_rune".into());
            assert!(!offered(s));
        });
        // Nor is it offered to an agent on a paired host.
        rt.update(|s, _| {
            s.tab = Tab::Conversation;
            s.select_session("sess_mobile");
            s.composer = rune::TextEdit::new("@review");
            s.composer.anchor = 7;
            s.composer.focus = 7;
            assert!(s.mention_candidates().iter().all(|c| c.token != "process_21"));
        });
    }

    #[test]
    fn enter_keeps_the_preset_harness_in_the_draft_and_sent_message() {
        use crate::state::conversation::{MentionKind, outgoing_text};
        use patterm_protocol::harnesses::HarnessId;
        let mut rt = desk();
        let mut workhorse = rt.state.settings.presets.presets[0].clone();
        workhorse.id = "workhorse".into();
        workhorse.name = "Workhorse".into();
        workhorse.harness = HarnessId::OpenCode;
        rt.state.settings.presets.presets.push(workhorse.clone());
        draft(&mut rt, "@work");
        let choice = rt.state.mention_candidates().remove(0);
        assert_eq!(choice.kind, MentionKind::Preset("opencode".into()));
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        let token = "[patterm_preset:Workhorse]";
        assert_eq!(outgoing_text(&rt.state.composer), token);
        assert_eq!(
            rt.state.mention_chip(token).unwrap().harness.as_deref(),
            Some("opencode")
        );
        rt.click("conv-send-btn");
        settle(&mut rt);
        let message = &rt.state.messages.last().unwrap().text;
        assert_eq!(message, token);
        let sent = rt.state.mention_display(message);
        assert_eq!(sent.chips[0].1.harness.as_deref(), Some("opencode"));

        workhorse.harness = HarnessId::Agy;
        workhorse.name = "workhorse".into();
        rt.state.settings.presets.presets.push(workhorse);
        assert!(rt.state.mention_chip(token).unwrap().harness.is_none());
        let qualified = rt.state.mention_chip("[patterm_preset:opencode/Workhorse]").unwrap();
        assert_eq!(qualified.harness.as_deref(), Some("opencode"));
    }

    #[test]
    fn working_shows_label_ring_and_stop_instead_of_send() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.conversation = ConversationUiState::demo_interactive();
        state.conversation_status = DeliveryStatus::Working;
        state.composer = rune::TextEdit::new("");
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 1800.0), Env::new(true, 1.0));
        settle(&mut rt);
        for key in ["conv-working-label", "conv-stop-btn"] {
            assert!(live(&rt, key), "{key} mounted while working");
        }
        assert!(!live(&rt, "conv-send-btn"), "Stop replaces Send on an empty draft");
        assert!(!live(&rt, "conv-status-pill"));

        // A pending approval still reads as Working…, without the old pill.
        rt.update(|s, _| s.conversation_status = DeliveryStatus::Idle);
        settle(&mut rt);
        assert!(live(&rt, "conv-working-label") && live(&rt, "conv-stop-btn"));

        // A draft turns Stop back into Send (queued behind the turn).
        rt.update(|s, _| s.composer = rune::TextEdit::new("next"));
        settle(&mut rt);
        assert!(live(&rt, "conv-send-btn") && !live(&rt, "conv-stop-btn"));
    }

    #[test]
    fn composer_padding_and_height_match_vue_without_double_insets() {
        let rt = desk();
        let card = element(&rt, "conv-composer-card");
        let wrap = element(&rt, "conv-composer-input-wrap");
        let input = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.path.contains("conv-composer-input-wrap") && e.key.as_deref() == Some("input")
            })
            .expect("composer input");
        let left_inset = input.target[0] - card.target[0];
        let top_inset = input.target[1] - card.target[1];
        assert!(
            (left_inset - 16.0).abs() <= 1.5,
            "left inset {left_inset} must match Vue px-4 (16px), card={:?} input={:?}",
            card.target,
            input.target
        );
        assert!(
            (top_inset - 12.0).abs() <= 1.5,
            "top inset {top_inset} must match Vue pt-3 (12px), card={:?} input={:?}",
            card.target,
            input.target
        );
        assert!(
            (wrap.target[3] - 56.0).abs() <= 2.0,
            "empty input wrap height {} must match Vue min-h-14 (56px)",
            wrap.target[3]
        );
        assert!(
            (card.target[3] - 100.0).abs() <= 3.0,
            "empty composer card height {} must match Vue 100px (56 + 44)",
            card.target[3]
        );
    }

    #[test]
    fn working_comet_follows_the_composer_and_stills_under_reduced_motion() {
        let mut rt = phone(DeliveryStatus::Working);
        let card = rect(&rt, "conv-composer-card");
        assert_eq!(
            rect(&rt, "conv-working-comet"),
            card,
            "the comet's box is the card's border box"
        );
        assert_eq!(
            rt.effect_slots().filter(|s| s.mark == crate::comet::COMET_SLOT).count(),
            1
        );
        assert!(!live(&rt, "conv-working-border"));

        // The attachment strip grows the composer; the comet follows.
        rt.update(|s, _| s.conversation.attachments = ConversationUiState::demo_attachments());
        settle(&mut rt);
        let taller = rect(&rt, "conv-composer-card");
        assert!(
            taller[3] > card[3] + 20.0,
            "attachments grow the composer ({} → {})",
            card[3],
            taller[3]
        );
        assert_eq!(rect(&rt, "conv-working-comet"), taller);

        rt.set_system_reduced_motion(true);
        rt.update(|_, _| {});
        settle(&mut rt);
        assert!(!live(&rt, "conv-working-comet"), "no comet under reduced motion");
        assert_eq!(
            rect(&rt, "conv-working-border"),
            taller,
            "the border brightens instead"
        );
    }
}
