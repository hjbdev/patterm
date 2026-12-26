//! Settings › Agents › Auto mode: mode selector, classifier provider/model/key,
//! two-probe connection test, threshold presets, per-harness toggles, and
//! recent decisions log + JSONL export.

use patterm_protocol::auto_permissions::{
    AutoPermissionMode, AutoPermissionPreset, AutoPermissionProvider,
};
use rune::{El, TextStyle, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Kit};

use super::{Fit, input, settings_row, settings_row_with, settings_section};
use crate::components::{self, forms};
use crate::ds::{self, r, ty};
use crate::state::AppState;

const INTRO: &str = "When enabled, Patterm centrally owns permission approvals across your integrated harnesses and code-mode MCP tools. Harnesses are forced into ask-Patterm mode, deterministic rules block destructive or secret-bearing actions before any network call, and uncertain requests fail closed to your permission card.";

pub(super) fn auto_mode_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let ui = &s.settings.auto_mode;
    let cfg = &ui.view.settings;
    let busy = ui.saving || ui.test_running;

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
        ui.test_running,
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

    let mut policy = col()
        .w_full()
        .gap(20.0)
        .child(settings_row(
            "Threshold preset",
            Some(
                "Balanced requires >=85% scope/authorization and >=80% low risk. Conservative tightens every threshold."
                    .into(),
            ),
            preset_control,
            false,
            fit,
        ));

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
