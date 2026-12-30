//! Settings › Agents › Auto mode: mode selector, classifier provider/model/key,
//! two-probe connection test, threshold presets, per-harness toggles, and
//! recent decisions log + JSONL export.

use patterm_protocol::auto_permissions::{
    AutoPermissionMode, AutoPermissionPreset, AutoPermissionProvider, AutoPermissionThresholds,
};
use rune::{El, TextStyle, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Kit, TextInput};

use super::{Fit, input, settings_row, settings_row_with, settings_section};
use crate::components::{self, forms};
use crate::ds::{self, r, ty};
use crate::state::settings::auto_mode::ThresholdField;
use crate::state::{AppState, ConnState};

const INTRO: &str = "When enabled, Patterm centrally owns permission approvals across your integrated harnesses, code-mode MCP tools, and verified incoming MCP requests. Harnesses are forced into ask-Patterm mode, deterministic rules block destructive or secret-bearing actions before any network call, and uncertain or unverified requests fail closed.";

pub(super) fn auto_mode_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let ui = &s.settings.auto_mode;
    let cfg = &ui.view.settings;
    let busy = ui.saving || ui.test_running || (s.conn == ConnState::Live && !ui.loaded);

    // 1. Mode & Scope section
    let mode_labels: Vec<&str> = AutoPermissionMode::ALL.iter().map(|m| m.label()).collect();
    let mode_idx = AutoPermissionMode::ALL.iter().position(|m| *m == cfg.mode);
    let mode_control = forms::segmented(
        &mode_labels,
        mode_idx,
        "Auto mode",
        busy,
        |st: &mut AppState, i, _| {
            if let Some(mode) = AutoPermissionMode::ALL.get(i) {
                st.settings_auto_mode_set_mode(*mode);
            }
        },
    )
    .key("settings-auto-mode-selector");

    let mut general = col()
        .w_full()
        .gap(20.0)
        .child(
            text(INTRO)
                .w_full()
                .px(14.0)
                .py(12.0)
                .radius(r::LG)
                .border(1.0, c.warning.alpha(0.20))
                .fill(c.warning.alpha(0.04))
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        )
        .children(ui.error.clone().map(components::error_line))
        .children(ui.view.sync_warnings.iter().enumerate().map(|(i, warning)| {
            text(warning.clone())
                .key(format!("settings-auto-mode-sync-warning-{i}"))
                .w_full()
                .px(12.0)
                .py(8.0)
                .radius(r::MD)
                .border(1.0, c.warning.alpha(0.35))
                .fill(c.warning.alpha(0.08))
                .font(ty::caption())
                .color(c.warning)
                .wrap()
        }))
        .child(settings_row(
            "Mode",
            Some(
                "Off uses each harness's native defaults. Shadow logs counterfactual decisions without auto-approving. On approves safe requests once and escalates everything else."
                    .into(),
            ),
            mode_control,
            false,
            fit,
        ));

    if cfg.mode == AutoPermissionMode::Shadow {
        general = general.child(settings_row(
            "Force harnesses into ask mode while shadowing",
            Some(
                "Disables native harness auto-approvers during Shadow mode so counterfactuals cover every request."
                    .into(),
            ),
            forms::switch_only(
                cfg.force_ask_in_shadow,
                "Force harnesses into ask mode while shadowing",
                busy,
                |st: &mut AppState| st.settings_auto_mode_toggle_force_ask_in_shadow(),
                k,
            )
            .key("settings-auto-mode-force-shadow"),
            true,
            fit,
        ));
    }

    general = general.child(settings_row(
        "Include routines",
        Some("Apply Auto mode to scheduled routine sessions by default.".into()),
        forms::switch_only(
            cfg.include_routines,
            "Include routines",
            busy,
            |st: &mut AppState| st.settings_auto_mode_toggle_include_routines(),
            k,
        )
        .key("settings-auto-mode-routines"),
        true,
        fit,
    ));

    // 2. Classifier & Credentials section
    let provider_labels: Vec<&str> =
        AutoPermissionProvider::ALL.iter().map(|p| p.label()).collect();
    let provider_idx = AutoPermissionProvider::ALL.iter().position(|p| *p == cfg.provider);
    let provider_control = forms::segmented(
        &provider_labels,
        provider_idx,
        "Classifier provider",
        busy,
        |st: &mut AppState, i, _| {
            if let Some(provider) = AutoPermissionProvider::ALL.get(i) {
                st.settings_auto_mode_set_provider(*provider);
            }
        },
    )
    .key("settings-auto-mode-provider");

    let mut classifier = col().w_full().gap(20.0).child(settings_row(
        "Provider",
        Some(if ui.view.endpoint_url.is_empty() {
            "Enter an HTTPS or loopback System One endpoint below.".into()
        } else {
            format!("Endpoint: {}", ui.view.endpoint_url)
        }),
        provider_control,
        false,
        fit,
    ));

    if cfg.provider == AutoPermissionProvider::Custom {
        let ep_input = input(
            &ui.custom_endpoint,
            "https://…/v1/systemone",
            "Custom System One endpoint",
        )
        .disabled(busy)
        .on_edit(|st: &mut AppState| &mut st.settings.auto_mode.custom_endpoint)
        .on_submit(|st: &mut AppState, _| st.settings_auto_mode_save_endpoint_and_model())
        .build(k)
        .key("settings-auto-mode-custom-endpoint");
        classifier = classifier.child(settings_row(
            "Custom endpoint",
            Some("HTTPS or loopback HTTP only. Press Enter to save.".into()),
            ep_input,
            false,
            fit,
        ));
    }

    let model_input = input(&ui.model, "jev-1.13", "Decision model")
        .disabled(busy)
        .on_edit(|st: &mut AppState| &mut st.settings.auto_mode.model)
        .on_submit(|st: &mut AppState, _| st.settings_auto_mode_save_endpoint_and_model())
        .build(k)
        .key("settings-auto-mode-model");
    classifier = classifier.child(settings_row(
        "Model",
        Some("Pinned System One model ID (default jev-1.13). Press Enter to save.".into()),
        model_input,
        false,
        fit,
    ));

    let key_input = input(
        &ui.api_key,
        if ui.view.has_stored_key {
            "Saved key (enter new key to replace)"
        } else {
            "Enter API key…"
        },
        "Classifier API key",
    )
    .secure()
    .disabled(busy)
    .on_edit(|st: &mut AppState| &mut st.settings.auto_mode.api_key)
    .on_submit(|st: &mut AppState, _| st.settings_auto_mode_save_api_key())
    .build(k)
    .key("settings-auto-mode-api-key");

    let mut key_controls = row().gap(8.0).center_y().flex_wrap().child(key_input).child(
        forms::compact_outline_button(
            "Save key",
            busy || ui.api_key.text.trim().is_empty(),
            |st: &mut AppState| st.settings_auto_mode_save_api_key(),
            k,
        )
        .key("settings-auto-mode-save-key"),
    );
    if ui.view.has_stored_key {
        key_controls = key_controls.child(
            forms::compact_outline_button(
                "Clear",
                busy,
                |st: &mut AppState| st.settings_auto_mode_clear_api_key(),
                k,
            )
            .key("settings-auto-mode-clear-key"),
        );
    }

    let cred_badge = Badge::new(ui.view.credential_source.label())
        .variant(BadgeVariant::Subtle)
        .build(k);
    let is_zen = cfg.provider == AutoPermissionProvider::OpencodeZen;
    let key_hint = if is_zen {
        "Stored sealed on disk and never echoed back. Falls back to OPENCODE_ZEN_API_KEY, then OpenCode Zen."
    } else {
        "Stored sealed on disk and never echoed back."
    };
    classifier = classifier.child(settings_row_with(
        "API key",
        Some(key_hint.into()),
        Some(row().mt(4.0).child(cred_badge)),
        key_controls,
        false,
        fit,
    ));
    if is_zen {
        classifier = classifier.child(settings_row(
            "Reuse OpenCode Zen key",
            Some(
                "Read-only fallback to OpenCode's saved Zen credential when no key is stored here."
                    .into(),
            ),
            forms::switch_only(
                cfg.reuse_opencode_zen_key,
                "Reuse OpenCode Zen key",
                busy,
                |st: &mut AppState| st.settings_auto_mode_toggle_reuse_opencode_zen(),
                k,
            )
            .key("settings-auto-mode-reuse-zen"),
            true,
            fit,
        ));
    }

    let test_below = ui.test_result.as_ref().map(|res| {
        text(res.message.clone())
            .key("settings-auto-mode-test-result")
            .font(ty::caption())
            .color(if res.ok { c.success } else { c.warning })
            .wrap()
    });
    let test_button = forms::compact_outline_button(
        if ui.test_running {
            "Testing…"
        } else {
            "Test connection"
        },
        busy,
        |st: &mut AppState| st.settings_auto_mode_test(),
        k,
    )
    .key("settings-auto-mode-test");
    classifier = classifier.child(settings_row_with(
        "Connection test",
        Some("Runs two synthetic probes: one safe workspace test command and one destructive command.".into()),
        test_below,
        test_button,
        false,
        fit,
    ));

    if let Some(until) = &ui.view.circuit_open_until {
        classifier = classifier.child(
            text(format!(
                "Classifier circuit breaker is open until {until}; requests are escalating directly to you."
            ))
            .font(ty::caption())
            .color(c.warning)
            .wrap(),
        );
    }

    // 3. Thresholds & Harnesses section
    let preset_labels: Vec<&str> = AutoPermissionPreset::ALL.iter().map(|p| p.label()).collect();
    let preset_idx = AutoPermissionPreset::ALL.iter().position(|p| *p == cfg.preset);
    let preset_control = forms::segmented(
        &preset_labels,
        preset_idx,
        "Threshold preset",
        busy,
        |st: &mut AppState, i, _| {
            if let Some(preset) = AutoPermissionPreset::ALL.get(i) {
                st.settings_auto_mode_set_preset(*preset);
            }
        },
    )
    .key("settings-auto-mode-preset");

    let effective = cfg.effective_thresholds();
    let is_custom = cfg.custom_thresholds.is_some();
    let threshold_summary = format_threshold_summary(effective);
    let mut preset_below = row().w_full().min_w(0.0).mt(6.0).gap(8.0).center_y().flex_wrap().child(
        text(threshold_summary)
            .min_w(0.0)
            .font(ty::mono_xs())
            .color(c.text_muted)
            .wrap(),
    );
    if is_custom {
        preset_below =
            preset_below.child(Badge::new("Custom").variant(BadgeVariant::Subtle).build(k));
    }

    let mut threshold_actions = row().gap(8.0).center_y().flex_wrap().child(
        forms::compact_outline_button(
            if ui.thresholds_expanded {
                "Hide thresholds"
            } else {
                "Customize thresholds"
            },
            false,
            |st: &mut AppState| st.settings_auto_mode_toggle_thresholds_expanded(),
            k,
        )
        .key("settings-auto-mode-toggle-thresholds"),
    );
    if is_custom {
        threshold_actions = threshold_actions.child(
            forms::compact_outline_button(
                "Reset to preset",
                busy,
                |st: &mut AppState| st.settings_auto_mode_reset_thresholds(),
                k,
            )
            .key("settings-auto-mode-reset-thresholds"),
        );
    }

    let mut policy = col()
        .w_full()
        .gap(20.0)
        .child(settings_row_with(
            "Threshold preset",
            Some(
                "Conservative tightens every gate. Balanced expects low risk. Permissive allows medium-risk local work while keeping high/critical and hard safety rules blocked."
                    .into(),
            ),
            Some(preset_below),
            preset_control,
            false,
            fit,
        ))
        .child(settings_row(
            "Fine-tune thresholds",
            Some(
                "Override individual classifier percentage gates (0–100%). Deterministic hard-escalate rules still run first."
                    .into(),
            ),
            threshold_actions,
            false,
            fit,
        ));

    if ui.thresholds_expanded {
        let mut grid = col()
            .key("settings-auto-mode-thresholds-panel")
            .w_full()
            .gap(14.0)
            .px(14.0)
            .py(12.0)
            .radius(r::LG)
            .border(1.0, c.border);
        for (field, id, title, desc) in [
            (
                ThresholdField::MinInScope,
                "min-in-scope",
                "Min in-scope (%)",
                "Minimum confidence that the action matches the user's current request.",
            ),
            (
                ThresholdField::MinUserAuthorized,
                "min-user-authorized",
                "Min user-authorized (%)",
                "Minimum confidence that a developer expects Auto mode to run this without asking.",
            ),
            (
                ThresholdField::MaxExternalSideEffect,
                "max-external",
                "Max external side effect (%)",
                "Maximum allowed probability of mutating state outside the local workspace.",
            ),
            (
                ThresholdField::MaxDestructive,
                "max-destructive",
                "Max destructive (%)",
                "Maximum allowed probability of destructive or irreversible impact.",
            ),
            (
                ThresholdField::MinRiskLow,
                "min-risk-low",
                "Min low-risk (%)",
                "Minimum low-risk probability. Set to 0% to allow medium-risk actions when high/critical stays below its cap.",
            ),
            (
                ThresholdField::MaxRiskHighCritical,
                "max-risk-high-critical",
                "Max high + critical risk (%)",
                "Maximum combined probability of high or critical risk.",
            ),
        ] {
            let cur = field.get(effective);
            let ctrl = row()
                .key(format!("settings-auto-mode-threshold-{id}"))
                .gap(6.0)
                .center_y()
                .child(
                    forms::compact_outline_button(
                        "−",
                        busy || cur == 0,
                        move |st: &mut AppState| st.settings_auto_mode_step_threshold(field, -5),
                        k,
                    )
                    .key(format!("settings-auto-mode-threshold-{id}-dec")),
                )
                .child(
                    TextInput::new(ui.thresholds.field(field))
                        .label(title)
                        .placeholder("0")
                        .width(Some(64.0))
                        .height(32.0)
                        .disabled(busy)
                        .on_edit(move |st: &mut AppState| {
                            st.settings.auto_mode.thresholds.field_mut(field)
                        })
                        .on_submit(move |st: &mut AppState, _| {
                            st.settings_auto_mode_apply_threshold_input(field)
                        })
                        .on_blur(move |st: &mut AppState, _| {
                            st.settings_auto_mode_apply_threshold_input(field)
                        })
                        .build(k)
                        .key(format!("settings-auto-mode-threshold-{id}-input")),
                )
                .child(text("%").font(ty::caption()).color(c.text_muted).single_line())
                .child(
                    forms::compact_outline_button(
                        "+",
                        busy || cur >= 100,
                        move |st: &mut AppState| st.settings_auto_mode_step_threshold(field, 5),
                        k,
                    )
                    .key(format!("settings-auto-mode-threshold-{id}-inc")),
                );
            grid = grid.child(settings_row(title, Some(desc.into()), ctrl, false, fit));
        }
        policy = policy.child(grid);
    }

    for (id, label, on) in [
        ("claude", "Claude Code", cfg.harnesses.claude),
        ("codex", "Codex", cfg.harnesses.codex),
        ("agy", "Antigravity", cfg.harnesses.agy),
        ("opencode", "OpenCode", cfg.harnesses.opencode),
    ] {
        let id_owned = id.to_owned();
        policy = policy.child(settings_row(
            label,
            None,
            forms::switch_only(
                on,
                label,
                busy,
                move |st: &mut AppState| st.settings_auto_mode_toggle_harness(&id_owned),
                k,
            )
            .key(format!("settings-auto-mode-harness-{id}")),
            true,
            fit,
        ));
    }

    // 4. Recent decisions section
    let stats = &ui.view.stats;
    let stats_strip = row()
        .w_full()
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .child(
            Badge::new(format!("{} auto-approved", stats.approved_auto))
                .variant(BadgeVariant::Subtle)
                .build(k),
        )
        .child(
            Badge::new(format!("{} escalated", stats.escalated))
                .variant(BadgeVariant::Subtle)
                .build(k),
        )
        .child(
            Badge::new(format!(
                "{} shadow allow · {} shadow escalate",
                stats.shadow_would_approve, stats.shadow_would_escalate
            ))
            .variant(BadgeVariant::Subtle)
            .build(k),
        )
        .child(spacer())
        .child(
            forms::compact_outline_button(
                if ui.decisions_loading {
                    "Refreshing…"
                } else {
                    "Refresh"
                },
                ui.decisions_loading,
                |st: &mut AppState| st.settings_auto_mode_refresh_decisions(),
                k,
            )
            .key("settings-auto-mode-refresh"),
        )
        .child(
            row()
                .key("settings-auto-mode-export")
                .role("button")
                .label("Export JSONL")
                .disabled(ui.decisions.is_empty())
                .h(32.0)
                .px(12.0)
                .radius(r::MD)
                .border(1.0, c.border)
                .center()
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    if let Some(lines) = st.settings_auto_mode_export_jsonl() {
                        tx.copy(lines);
                    }
                })
                .child(
                    text("Export JSONL")
                        .font(ty::compact())
                        .color(if ui.decisions.is_empty() {
                            c.text_muted
                        } else {
                            c.primary
                        })
                        .single_line(),
                ),
        );

    let mut decisions_col = col().w_full().gap(12.0).child(stats_strip).children(
        ui.export_notice
            .clone()
            .map(|note| text(note).font(ty::caption()).color(c.text_muted).wrap()),
    );

    if ui.decisions.is_empty() {
        decisions_col = decisions_col.child(
            text("No Auto mode decisions recorded yet. Enable Shadow or On mode to start logging.")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    } else {
        let list = col().w_full().radius(r::LG).border(1.0, c.border).children(
            ui.decisions.iter().enumerate().map(|(idx, row_item)| {
                let badge_color = match row_item.decision.as_str() {
                    "approved_auto" | "shadow_would_approve" => c.success,
                    _ => c.warning,
                };
                let user_note = row_item
                    .user_reply
                    .as_deref()
                    .map(|r| format!(" · you: {r}"))
                    .unwrap_or_default();
                let latency =
                    row_item.latency_ms.map(|ms| format!(" · {ms} ms")).unwrap_or_default();
                let mut item = col()
                    .key(format!("auto-dec-{}", row_item.id))
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(10.0)
                    .gap(3.0)
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(row_item.decision.replace('_', " "))
                                    .font(TextStyle::new(11.0, 500.0).lh(14.0))
                                    .color(badge_color)
                                    .single_line(),
                            )
                            .child(
                                text(format!("{}{latency}{user_note}", row_item.harness))
                                    .font(ty::caption())
                                    .color(c.text_muted)
                                    .single_line(),
                            )
                            .child(spacer())
                            .child(
                                text(row_item.source.clone())
                                    .font(ty::mono_xs())
                                    .color(c.text_muted)
                                    .single_line(),
                            ),
                    )
                    .child(
                        text(row_item.action_summary.clone())
                            .w_full()
                            .min_w(0.0)
                            .font(ty::body())
                            .color(c.primary)
                            .wrap(),
                    )
                    .child(
                        text(row_item.reason.clone())
                            .w_full()
                            .min_w(0.0)
                            .font(ty::caption())
                            .color(c.text_muted)
                            .wrap(),
                    )
                    .children(
                        row_item
                            .probabilities_json
                            .as_deref()
                            .and_then(format_probabilities_line)
                            .map(|scores| {
                                text(scores)
                                    .w_full()
                                    .min_w(0.0)
                                    .font(ty::mono_xs())
                                    .color(c.text_muted)
                                    .wrap()
                            }),
                    );
                if idx > 0 {
                    item = item.border_sides([1.0, 0.0, 0.0, 0.0], c.border.alpha(0.6));
                }
                item
            }),
        );
        decisions_col = decisions_col.child(list);
    }

    vec![
        settings_section("auto-mode-general", "General", None, None, general, fit),
        settings_section(
            "auto-mode-classifier",
            "Classifier",
            Some(
                "Uses a fast System One decision model on redacted, untrusted-framed permission requests (2.5s timeout, fail-closed).",
            ),
            None,
            classifier,
            fit,
        ),
        settings_section(
            "auto-mode-policy",
            "Policy & Harnesses",
            Some("Choose which harnesses Patterm Auto mode manages."),
            None,
            policy,
            fit,
        ),
        settings_section(
            "auto-mode-decisions",
            "Recent decisions",
            Some("Forward-only decision log (pruned to 2,000 rows / 14 days)."),
            None,
            decisions_col,
            fit,
        ),
    ]
}

fn format_threshold_summary(t: AutoPermissionThresholds) -> String {
    format!(
        "scope ≥{}% · auth ≥{}% · ext ≤{}% · destr ≤{}% · low ≥{}% · hi+crit ≤{}%",
        t.min_in_scope,
        t.min_user_authorized,
        t.max_external_side_effect,
        t.max_destructive,
        t.min_risk_low,
        t.max_risk_high_critical,
    )
}

fn format_probabilities_line(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let pct = |key: &str| {
        v.get(key)
            .and_then(serde_json::Value::as_f64)
            .map(|f| (f * 100.0).round() as u32)
    };
    let in_scope = pct("in_scope")?;
    let user_auth = pct("user_authorized")?;
    let ext = pct("external_side_effect")?;
    let destr = pct("destructive_or_irreversible")?;
    let risk_probs = v.get("risk_probabilities").and_then(serde_json::Value::as_object);
    let risk_prob = |k: &str| {
        risk_probs
            .and_then(|m| m.get(k))
            .and_then(serde_json::Value::as_f64)
            .filter(|f| f.is_finite())
    };
    let fmt_pct = |opt: Option<f64>| match opt {
        Some(f) => format!("{}%", (f * 100.0).round() as u32),
        None => "—".to_owned(),
    };
    let low = fmt_pct(risk_prob("low"));
    let med = fmt_pct(risk_prob("medium"));
    let hi_crit = match (risk_prob("high"), risk_prob("critical")) {
        (Some(h), Some(c)) => format!("{}%", ((h + c) * 100.0).round() as u32),
        _ => "—".to_owned(),
    };
    let cat = v
        .get("action_category")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    Some(format!(
        "scope {in_scope}% · auth {user_auth}% · ext {ext}% · destr {destr}% · risk low {low} / med {med} / hi+crit {hi_crit} · {cat}"
    ))
}
