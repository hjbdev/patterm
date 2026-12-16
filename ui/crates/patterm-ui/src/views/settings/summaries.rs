//! Settings › Auto-summaries: provider availability, catalogue model and reasoning choices,
//! connection test, and partial saves against the selected host.

use patterm_protocol::auto_summaries::{SUMMARY_INTERVALS, SummaryProvider};
use rune::{El, col, row, text};
use rune_kit::{Kit, Placement, Switch};

use super::{Fit, field_trigger};
use crate::components::{self, forms};
use crate::ds::{self, r, ty};
use crate::state::AppState;
use crate::views::settings::settings_section;

const INTRO: &str = "Enabling this sends conversation prose and a compact recap to the selected provider and consumes its usage allowance. Tools and reasoning are excluded from agent recaps. Redaction is best-effort: this text can still contain secrets. Shell summaries use recent terminal output. Large existing conversations begin with partial coverage; rebuild them deliberately from Session context.";

fn summary_row(
    label: &str,
    description: Option<String>,
    below: Option<El>,
    control: El,
    toggle: bool,
    fit: Fit,
) -> El {
    let c = ds::c();
    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(ty::tool_row())
                .color(c.primary)
                .wrap(),
        )
        .children(description.map(|d| text(d).font(ty::caption()).color(c.text_muted).wrap()))
        .children(below);
    if toggle || fit.roomy {
        row()
            .w_full()
            .gap(if toggle { 16.0 } else { 24.0 })
            .center_y()
            .child(left)
            .child(control)
    } else {
        col().w_full().gap(10.0).child(left).child(control)
    }
}

fn summary_switch(
    checked: bool,
    label: &str,
    disabled: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    Switch::new(checked)
        .flat()
        .label(label)
        .hide_label()
        .disabled(disabled)
        .on_toggle(on_toggle)
        .build(k)
}

pub(super) fn summary_sections(s: &AppState, k: &Kit, fit: Fit, layer: &mut Vec<El>) -> Vec<El> {
    let c = ds::c();
    let st = &s.settings;
    let a = &st.auto_summaries;
    let loading = s.summary_loading();
    let busy = s.summary_busy();
    let controls_disabled = s.summary_controls_disabled();

    let general = col()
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
        .child(summary_row(
            "Enable auto-summaries",
            None,
            None,
            summary_switch(
                a.enabled,
                "Enable auto-summaries",
                s.summary_enable_disabled(),
                |st| st.settings_toggle_auto_summaries(),
                k,
            )
            .key("settings-summary-enabled"),
            true,
            fit,
        ))
        .child(summary_row(
            "Generate titles",
            Some(
                "Names agents you haven't named from the same request. Names you or an agent choose always win."
                    .into(),
            ),
            None,
            summary_switch(
                a.titles,
                "Generate titles",
                controls_disabled,
                |st| st.settings_toggle_summary_titles(),
                k,
            )
            .key("settings-summary-titles"),
            true,
            fit,
        ));

    let provider_reason = s
        .summary_provider_state(a.provider)
        .and_then(|provider| provider.reason.clone())
        .map(|reason| {
            text(reason)
                .key("settings-summary-provider-reason")
                .font(ty::caption())
                .color(c.warning)
                .wrap()
        });
    let provider_labels: Vec<&str> = SummaryProvider::ALL.iter().map(|p| p.label()).collect();
    let provider_idx = SummaryProvider::ALL.iter().position(|p| *p == a.provider);
    let provider_control = if controls_disabled {
        forms::segmented_disabled(&provider_labels, provider_idx, "Summary provider", k)
            .key("settings-summary-provider")
    } else {
        forms::segmented(
            &provider_labels,
            None,
            provider_idx,
            "Summary provider",
            |st: &mut AppState, i, _| {
                if let Some(provider) = SummaryProvider::ALL.get(i) {
                    st.settings_set_summary_provider(*provider);
                }
            },
            k,
        )
        .key("settings-summary-provider")
    };

    let catalog_models = s.summary_models();
    let has_catalog = !catalog_models.is_empty();
    let trigger_w = if fit.roomy { 224.0 } else { 260.0 };
    let (model_control, model_row_key, model_note) = if has_catalog {
        let current = a.models.of(a.provider).to_owned();
        let label = s.summary_model_label();
        let options = s.summary_model_options();
        let trigger = field_trigger(&label, trigger_w);
        let control = if controls_disabled {
            field_trigger(&label, trigger_w).disabled(true).opacity(0.5)
        } else if fit.mobile {
            components::searchable_select_mobile(
                "settings-summary-model-select",
                &st.summary_ui.model_combo,
                &options,
                |st: &mut AppState| &mut st.settings.summary_ui.model_combo,
                Some(current.as_str()),
                "Summary model",
                "Search models…",
                trigger_w,
                Placement::BottomEnd,
                Some(trigger),
                None,
                |st: &mut AppState, value: &str, _| st.settings_set_summary_model(value),
                k,
                layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::searchable_select(
                "settings-summary-model-select",
                &st.summary_ui.model_combo,
                &options,
                |st: &mut AppState| &mut st.settings.summary_ui.model_combo,
                Some(current.as_str()),
                "Summary model",
                "Search models…",
                trigger_w,
                Placement::BottomEnd,
                Some(trigger),
                None,
                |st: &mut AppState, value: &str, _| st.settings_set_summary_model(value),
                k,
                layer,
            )
        };
        (control, Some("settings-summary-model"), None)
    } else {
        let input = super::input(&st.summary_model, "Summary model", "Summary model")
            .disabled(controls_disabled)
            .on_edit(|st: &mut AppState| &mut st.settings.summary_model)
            .on_change(|st: &mut AppState, _| st.settings_note_summary_model_edited())
            .on_submit(|st: &mut AppState, _| st.settings_apply_summary_model())
            .build(k)
            .key("settings-summary-model");
        (input, None, Some("Press Enter to save.".to_owned()))
    };
    let model_note_el =
        model_note.map(|note| text(note).font(ty::caption()).color(c.text_muted).wrap());
    let catalog_error = s.summary_catalog_error().map(|message| {
        text(message)
            .key("settings-summary-catalog-error")
            .font(ty::caption())
            .color(c.warning)
            .wrap()
    });
    let model_below = match (model_note_el, catalog_error) {
        (Some(note), Some(error)) => Some(col().gap(2.0).child(note).child(error)),
        (Some(note), None) => Some(note),
        (None, Some(error)) => Some(error),
        (None, None) => None,
    };

    let mut summariser = col()
        .w_full()
        .gap(20.0)
        .child(summary_row(
            "Provider",
            None,
            provider_reason,
            provider_control,
            false,
            fit,
        ))
        .child({
            let mut model_row = summary_row("Model", None, model_below, model_control, false, fit);
            if let Some(key) = model_row_key {
                model_row = model_row.key(key);
            }
            model_row
        });

    if a.provider != SummaryProvider::Opencode {
        let reasoning_current = s.summary_reasoning_value().unwrap_or("").to_owned();
        let reasoning_label = s.summary_reasoning_label();
        let reasoning_options = s.summary_reasoning_choices();
        let reasoning_disabled = s.summary_reasoning_disabled();
        let reasoning_trigger = field_trigger(&reasoning_label, trigger_w);
        let reasoning_control = if reasoning_disabled {
            field_trigger(&reasoning_label, trigger_w)
                .disabled(true)
                .opacity(0.5)
        } else if fit.mobile {
            components::searchable_select_mobile(
                "settings-summary-reasoning-select",
                &st.summary_ui.reasoning_combo,
                &reasoning_options,
                |st: &mut AppState| &mut st.settings.summary_ui.reasoning_combo,
                Some(reasoning_current.as_str()),
                "Summary reasoning",
                "Search levels…",
                trigger_w,
                Placement::BottomEnd,
                Some(reasoning_trigger),
                None,
                |st: &mut AppState, value: &str, _| st.settings_set_summary_reasoning(value),
                k,
                layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::searchable_select(
                "settings-summary-reasoning-select",
                &st.summary_ui.reasoning_combo,
                &reasoning_options,
                |st: &mut AppState| &mut st.settings.summary_ui.reasoning_combo,
                Some(reasoning_current.as_str()),
                "Summary reasoning",
                "Search levels…",
                trigger_w,
                Placement::BottomEnd,
                Some(reasoning_trigger),
                None,
                |st: &mut AppState, value: &str, _| st.settings_set_summary_reasoning(value),
                k,
                layer,
            )
        };
        summariser = summariser.child(
            summary_row("Reasoning", None, None, reasoning_control, false, fit)
                .key("settings-summary-reasoning"),
        );
    }

    let interval_labels: Vec<&str> = SUMMARY_INTERVALS
        .iter()
        .map(|seconds| match seconds {
            15 => "15 seconds",
            30 => "30 seconds",
            _ => "1 minute",
        })
        .collect();
    let interval_idx = SUMMARY_INTERVALS
        .iter()
        .position(|seconds| *seconds == a.interval_seconds);
    let interval_control = if controls_disabled {
        forms::segmented_disabled(&interval_labels, interval_idx, "Minimum interval", k)
            .key("settings-summary-interval")
    } else {
        forms::segmented(
            &interval_labels,
            None,
            interval_idx,
            "Minimum interval",
            |st: &mut AppState, index, _| {
                if let Some(seconds) = SUMMARY_INTERVALS.get(index) {
                    st.settings_set_summary_interval(*seconds);
                }
            },
            k,
        )
        .key("settings-summary-interval")
    };
    summariser = summariser.child(summary_row(
        "Minimum interval",
        Some("The shortest time between two summaries of one agent.".into()),
        None,
        interval_control,
        false,
        fit,
    ));

    let test_disabled = loading || busy || !s.summary_selected_available();
    let mut test_control = row().gap(12.0).center_y();
    if st.summary_ui.test_passed {
        test_control = test_control.child(
            text("Test passed")
                .key("settings-summary-test-passed")
                .font(ty::caption())
                .color(c.success)
                .single_line(),
        );
    }
    test_control = test_control.child(
        forms::compact_outline_button(
            if busy {
                "Testing…"
            } else {
                "Test summariser"
            },
            test_disabled,
            |st: &mut AppState| st.settings_test_summaries(),
            k,
        )
        .key("settings-summary-test"),
    );
    let test_error = st.summary_ui.test_error.clone().map(|error| {
        text(error)
            .key("settings-summary-test-error")
            .font(ty::caption())
            .color(c.danger)
            .wrap()
    });
    summariser = summariser.child(summary_row(
        "Connection test",
        Some("Makes one model request using synthetic text only.".into()),
        test_error,
        test_control,
        false,
        fit,
    ));

    summariser = summariser.children(st.summary_last_error.clone().map(|error| {
        text(format!("Last background error: {error}"))
            .key("settings-summary-last-error")
            .font(ty::caption())
            .color(c.text_muted)
            .wrap()
    }));

    vec![
        settings_section(
            "summaries-general",
            "General",
            Some(
                "Summaries begin after you message a top-level agent. Imported conversation history can take a few minutes to arrive. Child agents are skipped.",
            ),
            None,
            general,
            fit,
        ),
        settings_section(
            "summariser",
            "Summariser",
            Some(
                "Uses the selected CLI’s native login and model, without automatic fallback. Summaries have no tools or MCP access and do not create resumable conversations.",
            ),
            None,
            summariser,
            fit,
        ),
    ]
}
