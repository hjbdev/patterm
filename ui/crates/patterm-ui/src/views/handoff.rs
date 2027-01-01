//! Conversation Handoff modal (desktop) & bottom drawer (mobile).
//!
//! - Desktop (`>= 640pt`): compact `416px` centered modal over dimmed backdrop
//! - Mobile (`< 640pt`): native `components::bottom_sheet_with_body` bottom drawer
//!   with drag handle, safe-area inset, and `searchable_select_mobile` pickers
//! - Symmetrical `148px` Center Takeover stage with 3-beat animation
//! - Target harness segmented bar with natural intrinsic sizing + even padding
//! - Matched Model & Reasoning pickers and single primary `"Hand off"` CTA

use patterm_protocol::harnesses::HarnessId;
use rune::{Color, El, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ComboboxOption, ControlSize, Kit, Placement};

use crate::components;
use crate::ds::{self, icons, r, ty};
use crate::state::AppState;
use crate::state::handoff::HandoffPhase;

fn harness_short_label(h: HarnessId) -> &'static str {
    match h {
        HarnessId::Claude => "Claude",
        HarnessId::Codex => "Codex",
        HarnessId::Agy => "Agy",
        HarnessId::OpenCode => "OpenCode",
    }
}

fn harness_short_str(s: &str) -> &'static str {
    match s {
        "claude" => "Claude",
        "codex" => "Codex",
        "agy" => "Agy",
        "opencode" => "OpenCode",
        _ => "Agent",
    }
}

fn harness_accent(h: HarnessId) -> Color {
    match h {
        HarnessId::Claude => Color::srgb(0xD97757),
        HarnessId::Codex => Color::srgb(0x10B981),
        HarnessId::Agy => Color::srgb(0x6366F1),
        HarnessId::OpenCode => Color::srgb(0xF59E0B),
    }
}

fn harness_accent_str(s: &str) -> Color {
    HarnessId::parse(s).map(harness_accent).unwrap_or_else(|| ds::c().primary)
}

fn smoothstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn ease_out_back(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0) - 1.0;
    let c1 = 1.35;
    let c3 = c1 + 1.0;
    1.0 + c3 * x * x * x + c1 * x * x
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

pub fn mount(s: &AppState, k: &Kit, _w: f32, mobile: bool, layer: &mut Vec<El>) {
    if !s.handoff.open {
        return;
    }
    let Some(source) = s.handoff.source.as_ref() else {
        return;
    };
    let c = ds::c();
    let target = s.handoff.target.unwrap_or(HarnessId::Codex);
    let from_harness = source.from_harness();
    let busy = s.handoff.is_busy();
    let progress = s.handoff.progress();

    // ── Stage ────────────────────────────────────────────────────────────
    let stage = takeover_stage(from_harness, target, progress, busy);

    // ── Target harness segmented control ─────────────────────────────────
    // Use intrinsic width (`flex_basis: auto`, no `min_w(0.0)`) + explicit horizontal
    // padding so longer labels like "OpenCode" keep even breathing room and never
    // crowd or overlap neighboring segments.
    let harnesses = s.handoff_harnesses();
    let pill_h = if mobile { 36.0 } else { 32.0 };
    let pill_px = if mobile { 8.0 } else { 10.0 };
    let mut target_bar = row()
        .key("handoff-target-bar")
        .w_full()
        .padding(4.0)
        .gap(4.0)
        .radius(r::LG)
        .fill(c.tool_block_bg)
        .border(1.0, c.border);

    for h in harnesses {
        let selected = h == target;
        let accent = harness_accent(h);
        let mut pill = row()
            .key(format!("handoff-target-{}", h.as_str()))
            .role("button")
            .label(harness_short_label(h))
            .focusable(!busy)
            .grow(1.0)
            .h(pill_h)
            .px(pill_px)
            .gap(5.0)
            .radius(r::MD)
            .center()
            .clip_x()
            .fill(if selected {
                c.popover
            } else {
                Color::TRANSPARENT
            })
            .border(
                1.0,
                if selected {
                    c.border_strong
                } else {
                    Color::TRANSPARENT
                },
            );
        if !busy {
            pill = pill
                .hover_fill(if selected { c.popover } else { c.row_hover })
                .on_press(move |st: &mut AppState| st.select_handoff_harness(h));
        }
        target_bar = target_bar.child(
            pill.child(icon(icons::harness_icon(h.as_str()), 13.0).color(if selected {
                accent
            } else {
                c.text_muted
            }))
            .child(
                text(harness_short_label(h))
                    .font(TextStyle::new(12.0, if selected { 600.0 } else { 480.0 }).lh(16.0))
                    .color(if selected { c.primary } else { c.text_muted })
                    .single_line(),
            ),
        );
    }

    // ── Model & Reasoning pickers (twin searchable_select controls) ──────
    let model_pairs = s.handoff_model_options(target);
    let model_label = model_pairs
        .iter()
        .find(|(id, _)| id == &s.handoff.model)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| "Default".to_owned());
    let model_opts: Vec<ComboboxOption> = model_pairs
        .iter()
        .map(|(id, label)| ComboboxOption::new(id.clone(), label.clone()))
        .collect();

    let reasoning_pairs = s.handoff_reasoning_options(target, &s.handoff.model);
    let reasoning_label = reasoning_pairs
        .iter()
        .find(|(id, _)| id == &s.handoff.reasoning)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| "Default".to_owned());
    let reasoning_opts: Vec<ComboboxOption> = reasoning_pairs
        .iter()
        .map(|(id, label)| ComboboxOption::new(id.clone(), label.clone()))
        .collect();

    let mut picker_layer = Vec::new();
    let model_trigger = picker_trigger(
        "handoff-model-trigger",
        &model_label,
        s.handoff.model_combo.is_open(),
        busy,
        mobile,
    );
    let reasoning_trigger = picker_trigger(
        "handoff-reasoning-trigger",
        &reasoning_label,
        s.handoff.reasoning_combo.is_open(),
        busy,
        mobile,
    );

    let sheet = mobile.then(|| s.sheet_bottom_inset());
    let model_picker = components::searchable_select(
        "handoff-model",
        &s.handoff.model_combo,
        &model_opts,
        |st: &mut AppState| &mut st.handoff.model_combo,
        Some(s.handoff.model.as_str()),
        "Model",
        "Search models…",
        248.0,
        Placement::BottomStart,
        Some(model_trigger),
        None,
        |st: &mut AppState, val: &str, _tx| st.select_handoff_model(val.to_owned()),
        k,
        &mut picker_layer,
        sheet,
    );
    let reasoning_picker = components::searchable_select(
        "handoff-reasoning",
        &s.handoff.reasoning_combo,
        &reasoning_opts,
        |st: &mut AppState| &mut st.handoff.reasoning_combo,
        Some(s.handoff.reasoning.as_str()),
        "Reasoning",
        "Search effort…",
        180.0,
        Placement::BottomEnd,
        Some(reasoning_trigger),
        None,
        |st: &mut AppState, val: &str, _tx| st.select_handoff_reasoning(val.to_owned()),
        k,
        &mut picker_layer,
        sheet,
    );

    let pickers = row()
        .w_full()
        .gap(8.0)
        .child(
            col()
                .grow(1.45)
                .min_w(0.0)
                .gap(5.0)
                .child(
                    text("Model")
                        .font(TextStyle::new(11.5, 500.0).lh(14.0))
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(model_picker),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .child(
                    text("Reasoning")
                        .font(TextStyle::new(11.5, 500.0).lh(14.0))
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(reasoning_picker),
        );

    // ── Primary CTA ──────────────────────────────────────────────────────
    let cta_label = match &s.handoff.phase {
        HandoffPhase::Idle => "Hand off",
        HandoffPhase::Running { .. } => "Handing off…",
        HandoffPhase::Settling { .. } => "Handed off",
    };
    let cta = Button::new(cta_label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .disabled(busy)
        .on_press(|st: &mut AppState| st.submit_handoff())
        .build(k)
        .w_full()
        .key("handoff-submit");

    let mut content = col().w_full().gap(12.0).child(stage).child(target_bar).child(pickers);

    if let Some(err) = &s.handoff.error {
        content = content.child(
            row()
                .key("handoff-error")
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(6.0)
                .radius(r::MD)
                .fill(c.danger.alpha(0.10))
                .border(1.0, c.danger.alpha(0.28))
                .items_start()
                .child(col().pt(1.0).child(icon(&icons::ALERT_TRIANGLE, 13.0).color(c.danger)))
                .child(
                    text(err.clone())
                        .font(TextStyle::new(12.0, 450.0).lh(16.0))
                        .color(c.danger)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    }

    content = content.child(cta);

    if mobile {
        // Native Patterm mobile bottom drawer pattern (`bottom_sheet_with_body`).
        let sheet = components::bottom_sheet_with_body(
            "handoff-sheet",
            "Hand off",
            s.sheet_bottom_inset(),
            |st: &mut AppState| st.close_handoff_modal(),
            content.pt(4.0),
        );
        layer.push(sheet);
        layer.extend(picker_layer);
        return;
    }

    // ── Desktop modal shell ──────────────────────────────────────────────
    let mut header = row()
        .w_full()
        .h(50.0)
        .px(18.0)
        .center_y()
        .child(
            text("Hand off")
                .font(TextStyle::new(15.0, 600.0).lh(20.0))
                .color(c.primary)
                .single_line(),
        )
        .child(spacer());

    if !busy {
        header = header.child(
            el().key("handoff-close")
                .role("button")
                .label("Close")
                .focusable(true)
                .w(28.0)
                .h(28.0)
                .radius(r::MD)
                .center()
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState| st.close_handoff_modal())
                .child(icon(&icons::CLOSE, 14.0).color(c.text_muted)),
        );
    }

    let body = content.px(18.0).pt(14.0).pb(18.0);

    let dialog = col()
        .key("handoff-modal-card")
        .role("dialog")
        .label("Hand off conversation")
        .w(424.0)
        .radius(r::XL)
        .fill(c.surface)
        .border(1.0, c.border_strong)
        .shadow(18.0, 40.0, Color::srgba_u8(0, 0, 0, 108))
        .on_press(|_: &mut AppState| {})
        .child(header)
        .child(el().w_full().h(1.0).fill(c.border))
        .child(body);

    let backdrop = el()
        .key("handoff-modal-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::srgba_u8(0, 0, 0, 122))
        .on_press(|st: &mut AppState| st.close_handoff_modal());

    let overlay = el()
        .key("handoff-modal-root")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(backdrop)
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(dialog));

    layer.push(overlay);
    layer.extend(picker_layer);
}

fn picker_trigger(key: &'static str, label: &str, open: bool, disabled: bool, mobile: bool) -> El {
    let c = ds::c();
    let mut trigger = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .w_full()
        .h(if mobile { 38.0 } else { 34.0 })
        .px(10.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(c.tool_block_bg)
        .border(1.0, if open { c.ring } else { c.border })
        .opacity(if disabled { 0.55 } else { 1.0 })
        .child(
            text(label.to_owned())
                .font(ty::compact())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(icon(&icons::CHEVRONS_UP_DOWN, 13.0).color(c.text_muted));
    if !disabled {
        trigger = trigger.hover_fill(c.row_hover);
    }
    trigger
}

/// 3-beat Center Takeover stage:
/// - Beat 1 (0.00..0.15): subtle anticipation
/// - Beat 2 (0.15..0.85): source recedes left & fades; target glides to center inside halo
/// - Beat 3 (0.85..1.00): lock-in with emerald wash and corner check badge
fn takeover_stage(from_harness: &str, target: HarnessId, progress: f32, running: bool) -> El {
    let c = ds::c();
    let from_accent = harness_accent_str(from_harness);
    let to_accent = harness_accent(target);
    let emerald = Color::srgb(0x10B981);

    // Beat curves
    let beat1 = smoothstep(progress / 0.15);
    let beat2 = ease_in_out_cubic((progress - 0.15) / 0.70);
    let lock = smoothstep((progress - 0.85) / 0.15);
    let pop = if progress > 0.85 {
        ease_out_back((progress - 0.85) / 0.15)
    } else {
        1.0
    };

    // Source position, scale, opacity
    let from_x = -72.0 - 80.0 * beat2 + 4.0 * beat1 * (1.0 - beat2);
    let from_scale = 1.0 - 0.16 * beat2;
    let from_opacity = (1.0 - smoothstep((progress - 0.18) / 0.45)).clamp(0.0, 1.0);

    // Target position, scale, halo
    let to_x = 72.0 * (1.0 - beat2) - 4.0 * beat1 * (1.0 - beat2);
    let to_scale = 1.0 + 0.08 * beat2 + 0.04 * (pop - 1.0).max(0.0);
    let halo_opacity = (smoothstep((progress - 0.18) / 0.25) * (1.0 - 0.55 * lock)).clamp(0.0, 1.0);
    let chevrons_opacity = (1.0 - smoothstep(progress / 0.28)).clamp(0.0, 1.0);

    let from_slot = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(
        col()
            .key("handoff-stage-from")
            .center()
            .gap(6.0)
            .offset(from_x, 0.0)
            .scale(from_scale)
            .opacity(from_opacity)
            .child(
                el().w(74.0).h(74.0).center().child(
                    el().w(54.0)
                        .h(54.0)
                        .radius(14.0)
                        .fill(c.surface)
                        .border(1.0, c.border_strong)
                        .center()
                        .child(icon(icons::harness_icon(from_harness), 24.0).color(from_accent)),
                ),
            )
            .child(
                text(harness_short_str(from_harness))
                    .font(TextStyle::new(11.5, 500.0).lh(14.0))
                    .color(c.text_muted)
                    .single_line(),
            ),
    );

    let mut halo = el()
        .key("handoff-stage-halo")
        .w(74.0)
        .h(74.0)
        .radius(20.0)
        .border(1.5, to_accent.alpha(0.55))
        .fill(to_accent.alpha(0.06))
        .opacity(halo_opacity);
    if running && progress < 0.99 {
        halo = halo.looping(rune::LoopSpec::rotation(2.4));
    }

    let check_badge = el()
        .key("handoff-stage-check")
        .pin(Some(4.0), Some(4.0), None, None)
        .w(20.0)
        .h(20.0)
        .radius(10.0)
        .fill(emerald)
        .border(2.0, c.tool_block_bg)
        .center()
        .scale(0.6 + 0.4 * lock)
        .opacity(lock)
        .child(icon(&icons::CHECK, 11.0).color(Color::WHITE));

    let tile_border = if lock > 0.25 {
        emerald.alpha(0.65)
    } else {
        to_accent.alpha(0.45 + 0.35 * beat2)
    };

    let to_slot = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(
        col()
            .key("handoff-stage-to")
            .center()
            .gap(6.0)
            .offset(to_x, 0.0)
            .scale(to_scale)
            .child(
                el().w(74.0)
                    .h(74.0)
                    .child(
                        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(halo),
                    )
                    .child(
                        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(
                            el().w(54.0)
                                .h(54.0)
                                .radius(14.0)
                                .fill(c.surface)
                                .border(1.5, tile_border)
                                .shadow(6.0, 18.0, to_accent.alpha(0.18 + 0.12 * beat2))
                                .center()
                                .child(
                                    icon(icons::harness_icon(target.as_str()), 24.0)
                                        .color(to_accent),
                                ),
                        ),
                    )
                    .child(check_badge),
            )
            .child(
                text(harness_short_label(target))
                    .font(TextStyle::new(11.5, 600.0).lh(14.0))
                    .color(c.primary)
                    .single_line(),
            ),
    );

    let chevrons = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(
        row()
            .key("handoff-stage-chevrons")
            .gap(2.0)
            .center()
            .offset(0.0, -10.0)
            .opacity(chevrons_opacity)
            .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(c.text_muted.alpha(0.55)))
            .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(to_accent.alpha(0.85))),
    );

    // Subtle full-bleed gradient wash that warms the target side and shifts to emerald on lock-in
    let wash_tint = if lock > 0.25 {
        emerald.alpha(0.07 + 0.06 * lock)
    } else {
        to_accent.alpha(0.04 + 0.05 * beat2)
    };

    el().key("handoff-stage")
        .w_full()
        .h(148.0)
        .radius(r::LG)
        .fill(c.tool_block_bg)
        .linear_gradient(
            90.0,
            [
                (0.0, Color::TRANSPARENT),
                (0.55, Color::TRANSPARENT),
                (1.0, wash_tint),
            ],
        )
        .border(1.0, c.border)
        .clip_x()
        .child(chevrons)
        .child(from_slot)
        .child(to_slot)
}
