//! Settings › About updates: status, channel/automatic checks, and the pinned install
//! confirmation dialog.

use patterm_protocol::updates::{UpdateChannel, UpdateStatus};
use rune::{El, Span, col, row, text};
use rune_kit::Kit;

use super::{Fit, dialog_width, settings_row};
use crate::components::{self, forms};
use crate::ds::{self, ty};
use crate::state::AppState;
use crate::state::routines::now_secs;
use crate::state::settings::updates::{
    can_apply_here, confirmation_message, confirmation_stale, update_status_line,
};

/// The Updates rows, placed with the version in About's Version section.
pub(super) fn about_block(s: &AppState, k: &Kit, fit: Fit) -> El {
    let c = ds::c();
    let updates = &s.settings.updates;
    let state = updates.state.as_ref();
    let remote = s.settings.host.selected();
    let status = update_status_line(state, remote, now_secs());
    let mut control: Option<El> = None;
    if let Some(state) = state.filter(|state| state.supported) {
        if can_apply_here(state, remote) {
            control = Some(
                forms::compact_primary_button(
                    "Restart to update",
                    false,
                    |st: &mut AppState| st.settings_update_open_confirm(),
                    k,
                )
                .key("settings-update-restart"),
            );
        } else if state.status != UpdateStatus::Installing {
            let checking = updates.checking || state.status == UpdateStatus::Checking;
            let mut button = forms::xs_ghost_button(
                if checking { "Checking…" } else { "Check now" },
                |st: &mut AppState| st.settings_update_check(),
                k,
            )
            .key("settings-update-check");
            if checking {
                button = button.disabled(true).opacity(0.5);
            }
            control = Some(button);
        }
    }
    let mut left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text("Updates").font(ty::tool_row()).color(c.primary).wrap());
    if !status.is_empty() {
        left = left.child(text(status).font(ty::caption()).color(c.text_muted).wrap());
    }
    if let Some(latest) = state.and_then(|state| state.latest.as_ref()) {
        let label = "Release notes";
        left = left.child(
            text(label)
                .key("settings-update-notes")
                .role("link")
                .label(label)
                .focusable(true)
                .font(ty::caption())
                .color(c.text_muted)
                .spans([Span::new(0, label.len()).underline(c.text_muted)])
                .href(latest.notes_url.clone()),
        );
    }
    let row_el = if fit.roomy {
        row()
            .w_full()
            .gap(24.0)
            .center_y()
            .child(left)
            .children(control)
    } else {
        col().w_full().gap(10.0).child(left).children(control)
    };
    let mut stack = col()
        .key("settings-updates-block")
        .w_full()
        .gap(20.0)
        .child(row_el.key("settings-updates-row"));
    if let Some(state) = state.filter(|state| state.supported) {
        stack = stack
            .child(
                settings_row(
                    "Check automatically",
                    Some("Looks for a new release on GitHub every few hours.".into()),
                    forms::switch_only(
                        state.settings.auto_check,
                        "Check automatically",
                        |st: &mut AppState| st.settings_update_toggle_auto_check(),
                        k,
                    )
                    .key("settings-update-auto-check"),
                    true,
                    fit,
                )
                .key("settings-update-auto-row"),
            )
            .child(
                settings_row(
                    "Include pre-releases",
                    Some("Offers beta releases as well as stable ones.".into()),
                    forms::switch_only(
                        state.settings.channel == UpdateChannel::Prerelease,
                        "Include pre-releases",
                        |st: &mut AppState| {
                            let on = st.settings.updates.state.as_ref().is_some_and(|state| {
                                state.settings.channel == UpdateChannel::Prerelease
                            });
                            st.settings_update_set_prerelease(!on);
                        },
                        k,
                    )
                    .key("settings-update-prerelease"),
                    true,
                    fit,
                )
                .key("settings-update-prerelease-row"),
            );
    }
    stack
}

/// Mount the install confirmation when one is open. Escape/outside cancels only while no
/// install request is in flight.
pub(super) fn mount_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(confirm) = s.settings.updates.confirm.as_ref() else {
        return;
    };
    let state = s.settings.updates.state.as_ref();
    let stale = confirmation_stale(confirm, state);
    let description = state
        .map(|state| state.restart_detail.clone())
        .filter(|detail| !detail.is_empty());
    let mut body = col().key("settings-update-dialog").w_full().gap(12.0);
    if stale {
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(confirmation_message(confirm, state))
                        .font(ty::caption())
                        .color(ds::c().text_muted)
                        .wrap(),
                )
                .child(
                    forms::xs_ghost_button(
                        "Use the latest package",
                        |st: &mut AppState| st.settings_update_refresh_confirm(),
                        k,
                    )
                    .key("settings-update-refresh"),
                ),
        );
    }
    if let Some(error) = confirm.error.as_deref() {
        body = body.child(
            text(error.to_owned())
                .key("settings-update-apply-error")
                .role("alert")
                .font(ty::compact())
                .color(ds::c().danger)
                .wrap(),
        );
    }
    let footer = row()
        .gap(8.0)
        .center_y()
        .child(
            forms::compact_secondary_button(
                "Cancel",
                confirm.applying,
                |st: &mut AppState| st.settings_update_cancel_confirm(),
                k,
            )
            .key("settings-update-cancel"),
        )
        .child(
            forms::compact_primary_button(
                if confirm.applying {
                    "Restarting…"
                } else {
                    "Restart and update"
                },
                confirm.applying || stale,
                |st: &mut AppState| st.settings_update_apply(),
                k,
            )
            .key("settings-update-apply"),
        );
    components::modal_dialog(
        "settings-update-confirm",
        format!("Update to Patterm {}?", confirm.version),
        description,
        true,
        dialog_width(mobile),
        body,
        Some(footer),
        |st: &mut AppState| st.settings_update_cancel_confirm(),
        k,
        layer,
    );
}
