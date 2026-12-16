//! Settings › Usage (`UsagePlanSettings.vue`): subscription prices, billing currency,
//! hand-entered dollar rate and the runaway quota alert switch. Values load from and
//! save to the host chosen in Settings; the controls stay disabled until they arrive.

use patterm_protocol::usage::PlanHarness;
use rune::{El, InputMode, TextEdit, Tx, col, row, text};
use rune_kit::{Kit, Switch, TextInput};

use crate::ds::{self, ty};
use crate::state::AppState;

use super::{Fit, settings_row, settings_section};

/// One plan row: its label and description plus a numeric input and currency suffix.
fn plan_row(
    s: &AppState,
    harness: PlanHarness,
    label: &str,
    description: &str,
    edit: &TextEdit,
    key: &str,
    fit: Fit,
    k: &Kit,
) -> El {
    let c = ds::c();
    let loaded = s.settings.usage.loaded;
    let suffix = format!("{} a month", s.settings.usage.currency_label());
    let input = TextInput::new(edit)
        .placeholder("Not set")
        .label(label.to_owned())
        .width(Some(112.0))
        .height(32.0)
        .disabled(!loaded)
        .input_mode(InputMode::Decimal)
        .on_edit(move |st: &mut AppState| match harness {
            PlanHarness::Claude => &mut st.settings.usage.claude,
            PlanHarness::Codex => &mut st.settings.usage.codex,
            PlanHarness::Agy => &mut st.settings.usage.agy,
        })
        .on_change(|st: &mut AppState, tx: &mut Tx| st.settings_usage_text_changed(tx))
        .on_submit(|st: &mut AppState, _| st.settings_usage_flush_typing())
        .on_blur(|st: &mut AppState, _| st.settings_usage_flush_typing())
        .build(k)
        .key(key.to_owned());
    let control = row().gap(8.0).center_y().child(input).child(
        text(suffix)
            .key(format!("{key}-suffix"))
            .w(80.0)
            .font(ty::caption())
            .color(c.text_muted)
            .single_line(),
    );
    settings_row(label, Some(description.to_owned()), control, false, fit)
}

/// The three-letter billing currency input (`w-20`, `maxlength=3`, uppercase as typed).
fn currency_input(s: &AppState, fit: Fit, k: &Kit) -> El {
    let loaded = s.settings.usage.loaded;
    let control = TextInput::new(&s.settings.usage.currency)
        .label("Currency")
        .width(Some(80.0))
        .height(32.0)
        .max_len(3)
        .disabled(!loaded)
        .on_edit(|st: &mut AppState| &mut st.settings.usage.currency)
        .on_change(|st: &mut AppState, tx: &mut Tx| st.settings_usage_text_changed(tx))
        .on_submit(|st: &mut AppState, _| st.settings_usage_flush_typing())
        .on_blur(|st: &mut AppState, _| st.settings_usage_flush_typing())
        .build(k)
        .key("settings-usage-currency");
    settings_row(
        "Currency",
        Some("The three-letter code your plans are billed in, such as GBP.".into()),
        row().w(80.0).child(control),
        false,
        fit,
    )
}

/// The hand-entered value of one US dollar in the plan's currency.
fn rate_input(s: &AppState, fit: Fit, k: &Kit) -> El {
    let loaded = s.settings.usage.loaded;
    let control = TextInput::new(&s.settings.usage.usd_rate)
        .label("Value of a US dollar")
        .width(Some(112.0))
        .height(32.0)
        .disabled(!loaded)
        .input_mode(InputMode::Decimal)
        .on_edit(|st: &mut AppState| &mut st.settings.usage.usd_rate)
        .on_change(|st: &mut AppState, tx: &mut Tx| st.settings_usage_text_changed(tx))
        .on_submit(|st: &mut AppState, _| st.settings_usage_flush_typing())
        .on_blur(|st: &mut AppState, _| st.settings_usage_flush_typing())
        .build(k)
        .key("settings-usage-rate");
    settings_row(
        "Value of a US dollar",
        Some(
            "How much of your currency a dollar buys, to convert API prices. Patterm doesn't \
             look up exchange rates; update it yourself."
                .into(),
        ),
        row().w(112.0).child(control),
        false,
        fit,
    )
}

/// The runaway alert switch (`draft?.runawayAlerts ?? true`, disabled until loaded).
fn alerts_row(s: &AppState, fit: Fit, k: &Kit) -> El {
    let loaded = s.settings.usage.loaded;
    let checked = if loaded {
        s.settings.usage.runaway_alerts
    } else {
        true
    };
    let toggle = Switch::new(checked)
        .flat()
        .label("Runaway threads")
        .hide_label()
        .disabled(!loaded)
        .on_toggle(|st: &mut AppState| st.settings_usage_toggle_alerts())
        .build(k)
        .key("settings-usage-runaway");
    settings_row(
        "Runaway threads",
        Some(
            "Notify you when one thread uses about 5% of a weekly quota in an hour, or keeps \
             going for over 6 hours and uses 5% of the week. Once per thread and window."
                .into(),
        ),
        toggle,
        true,
        fit,
    )
}

pub(super) fn sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let plans = col()
        .w_full()
        .gap(20.0)
        .child(plan_row(
            s,
            PlanHarness::Claude,
            "Claude",
            "Your Claude subscription, which Claude Code uses.",
            &s.settings.usage.claude,
            "settings-usage-plan-claude",
            fit,
            k,
        ))
        .child(plan_row(
            s,
            PlanHarness::Codex,
            "ChatGPT",
            "Your ChatGPT plan, which Codex and OpenCode's GPT models use.",
            &s.settings.usage.codex,
            "settings-usage-plan-codex",
            fit,
            k,
        ))
        .child(plan_row(
            s,
            PlanHarness::Agy,
            "Google AI",
            "Your Google AI plan, which Antigravity uses.",
            &s.settings.usage.agy,
            "settings-usage-plan-agy",
            fit,
            k,
        ))
        .child(currency_input(s, fit, k))
        .child(rate_input(s, fit, k));
    vec![
        settings_section("usage-plans", "Plans", None, None, plans, fit),
        settings_section(
            "usage-alerts",
            "Alerts",
            None,
            None,
            alerts_row(s, fit, k),
            fit,
        ),
    ]
}
