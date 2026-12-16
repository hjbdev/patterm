//! Settings › Usage telemetry: the PostHog opt-in fields and the feedback form.

use patterm_protocol::telemetry::{Sentiment, TelemetryHost};
use rune::{Autofill, El, col, row, text};
use rune_kit::{Kit, TextArea, TextInput};

use super::{Fit, settings_row, settings_section};
use crate::components::forms;
use crate::ds::{self, ty};
use crate::state::AppState;

pub(super) const DESCRIPTION: &str = "Off unless you turn it on. Patterm then sends counts of the features you use to your own PostHog project, so you can find what you never use. It sends tool, page, and component names, settings you changed from their defaults (names only), and table row counts. It never sends prompts, terminal or conversation text, file paths, or project, branch, or agent names.";

pub(super) fn sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let telemetry = &s.settings.telemetry;
    let loaded = telemetry.loaded;
    let key = TextInput::new(&telemetry.api_key)
        .placeholder("phc_…")
        .label("Project API key")
        .width(None)
        .height(32.0)
        .input_budget(rune::InputBudget::utf16_user(200))
        .autofill(Autofill::Off)
        .spellcheck(false)
        .disabled(!loaded)
        .on_edit(|st: &mut AppState| &mut st.settings.telemetry.api_key)
        .on_change(|st: &mut AppState, _| st.settings_telemetry_key_changed())
        .on_submit(|st: &mut AppState, _| st.settings_telemetry_apply_key())
        .on_blur(|st: &mut AppState, _| st.settings_telemetry_apply_key())
        .build(k)
        .key("settings-telemetry-key");
    let region_idx = match telemetry.host {
        TelemetryHost::Us => 0,
        TelemetryHost::Eu => 1,
    };
    let region = if loaded {
        forms::segmented(
            &["US", "EU"],
            None,
            Some(region_idx),
            "PostHog region",
            |st: &mut AppState, i, _| {
                st.settings_telemetry_set_host(if i == 0 {
                    TelemetryHost::Us
                } else {
                    TelemetryHost::Eu
                });
            },
            k,
        )
    } else {
        forms::segmented_disabled(&["US", "EU"], Some(region_idx), "PostHog region", k)
    }
    .key("settings-telemetry-region");
    let enable_disabled = !loaded || (!telemetry.enabled && !telemetry.can_enable());
    let mut enabled_switch = forms::switch_only(
        telemetry.enabled,
        "Send usage telemetry",
        |st: &mut AppState| {
            let on = st.settings.telemetry.enabled;
            st.settings_telemetry_set_enabled(!on);
        },
        k,
    )
    .key("settings-telemetry-enabled");
    if enable_disabled {
        enabled_switch = enabled_switch.disabled(true).opacity(0.5);
    }
    let posthog = col()
        .w_full()
        .gap(20.0)
        .child(settings_row(
            "Project API key",
            Some("Your PostHog project's key, which starts with phc_. Turning telemetry on needs one.".into()),
            key,
            false,
            fit,
        ))
        .child(settings_row(
            "Region",
            None,
            region,
            false,
            fit,
        ))
        .child(settings_row(
            "Send usage telemetry",
            Some("Each time you turn it on, Patterm makes a new random ID, so earlier data can't be linked to it.".into()),
            enabled_switch,
            true,
            fit,
        ));
    let mut out = vec![settings_section(
        "posthog", "PostHog", None, None, posthog, fit,
    )];
    if telemetry.saved.enabled {
        let sending = telemetry.sending_feedback;
        let note = TextArea::new(&telemetry.note)
            .label("Feedback note")
            .placeholder("What works, what gets in the way…")
            .width(None)
            .rows(3)
            .input_budget(rune::InputBudget::utf16_user(2000))
            .spellcheck(true)
            .on_edit(|st: &mut AppState| &mut st.settings.telemetry.note)
            .build(k)
            .key("settings-telemetry-note");
        let like = forms::compact_outline_button(
            "Like",
            sending,
            |st: &mut AppState| st.settings_send_telemetry_feedback(Sentiment::Like),
            k,
        )
        .key("settings-telemetry-like");
        let dislike = forms::compact_outline_button(
            "Dislike",
            sending,
            |st: &mut AppState| st.settings_send_telemetry_feedback(Sentiment::Dislike),
            k,
        )
        .key("settings-telemetry-dislike");
        let mut actions = row().gap(8.0).center_y().child(like).child(dislike);
        if let Some(status) = telemetry.feedback_status.as_deref() {
            actions = actions.child(
                text(status.to_owned())
                    .key("settings-telemetry-feedback-status")
                    .role("status")
                    .font(ty::caption())
                    .color(ds::c().text_muted)
                    .wrap(),
            );
        }
        out.push(settings_section(
            "feedback",
            "Feedback",
            Some("Say what you like or dislike. The note is sent as you write it."),
            None,
            col().w_full().gap(8.0).child(note).child(actions),
            fit,
        ));
    }
    out
}
