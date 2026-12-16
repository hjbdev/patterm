//! Settings › Hosts (`HostSettings.vue`) and Settings › Remote access
//! (`ServerAccessSettings.vue`), using the shared Settings rows, sections, inputs,
//! switches, segmented controls and the phone bottom-sheet picker.

use patterm_protocol::bots::ASSISTANT_BOT_ID;
use patterm_protocol::remote::{RemoteAccessMode, TailscaleView};
use rune::{El, col, icon, row, text};
use rune_kit::{ComboboxOption, Kit, Placement, Switch, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::AppState;
use crate::state::settings::access::{
    leaves_this_browser, minutes_left, mode_description, mode_from_index, mode_index, page_origin,
};

use super::{Fit, settings_row, settings_section};

pub(super) fn host_actions(s: &AppState, k: &Kit) -> Option<El> {
    let h = s.settings.hosts.as_ref();
    let a = &s.settings.access;
    let mut actions: Vec<El> = Vec::new();
    if h.is_some_and(|h| h.accepts_pairing) && a.code.is_none() {
        actions.push(
            forms::compact_outline_button(
                "Show pairing code",
                a.code_pending,
                |st: &mut AppState| st.access_show_pairing_code(),
                k,
            )
            .key("settings-hosts-show-code"),
        );
    }
    if !a.pairing_open {
        let blocked = h.is_none() || h.is_some_and(|h| h.pairing_blocked.is_some());
        actions.push(
            forms::compact_outline_button(
                "Pair with a host",
                blocked,
                |st: &mut AppState| st.access_open_pairing(),
                k,
            )
            .key("settings-hosts-pair-toggle"),
        );
    }
    if actions.is_empty() {
        None
    } else {
        Some(row().gap(8.0).flex_wrap().children(actions))
    }
}

pub(super) fn host_sections(s: &AppState, fit: Fit, k: &Kit, layer: &mut Vec<El>) -> Vec<El> {
    let c = ds::c();
    let a = &s.settings.access;
    let h = s.settings.hosts.as_ref();
    let mut content = col().w_full().gap(20.0);

    if let Some(error) = &a.hosts_error {
        content = content.child(
            text(error.clone())
                .key("settings-hosts-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    if let Some(h) = h {
        if let Some(blocked) = &h.pairing_blocked {
            content = content.child(
                text(blocked.clone())
                    .key("settings-hosts-blocked")
                    .role("status")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        } else if h.password_set {
            content = content.child(
                text("Pairing gives the other host full control of this one, and it doesn’t use this password. Set a password on the other host too.")
                    .key("settings-hosts-password-note")
                    .role("note")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        }
    }

    if let Some(code) = &a.code {
        let minutes = minutes_left(code, jiff::Timestamp::now().as_millisecond());
        let minute_label = if minutes == 1 { "minute" } else { "minutes" };
        let code_text = text(code.code.clone())
            .key("settings-hosts-pairing-code")
            .font(rune::TextStyle::new(18.0, 500.0).mono().lh(24.0))
            .color(c.primary)
            .single_line();
        let hint = text(format!(
            "Enter this code on the other host within {minutes} {minute_label}. It works once."
        ))
        .key("settings-hosts-code-hint")
        .font(ty::caption())
        .color(c.text_muted)
        .wrap();
        let done = forms::xs_ghost_button("Done", |st: &mut AppState| st.access_hide_code(), k)
            .key("settings-hosts-code-done");
        let code_box = if fit.mobile {
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(code_text)
                .child(hint)
                .child(row().child(done))
        } else {
            row()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .center_y()
                .child(code_text)
                .child(hint.grow(1.0).min_w(0.0))
                .child(done)
        };
        content = content.child(
            code_box
                .key("settings-hosts-code")
                .padding(14.0)
                .radius(r::LG)
                .fill(c.muted.alpha(0.40))
                .border(1.0, c.border_shell),
        );
    }

    if a.pairing_open {
        content = content.child(pair_form(s, fit, k));
    }

    let name_desc = match h {
        Some(h) => format!(
            "Agents on other hosts address this host’s agents by this name, as in {}:process_7.",
            h.identity.name
        ),
        None => {
            "Agents on other hosts address this host’s agents by this name, as in server:process_7."
                .into()
        }
    };
    let name_input = TextInput::new(&s.settings.access.host_name)
        .placeholder("workstation")
        .label("Name")
        .width(if fit.mobile { None } else { Some(176.0) })
        .height(32.0)
        .disabled(h.is_none())
        .on_edit(|st: &mut AppState| &mut st.settings.access.host_name)
        .on_blur(|st: &mut AppState, _| st.access_save_name())
        .on_submit(|st: &mut AppState, _| st.access_save_name())
        .build(k)
        .key("settings-hosts-name");
    content = content.child(settings_row(
        "Name",
        Some(name_desc),
        name_input,
        false,
        fit,
    ));
    if let Some(error) = &a.host_name_error {
        content = content.child(
            text(error.clone())
                .key("settings-hosts-name-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }

    if let Some(h) = h
        && !h.peers.is_empty()
        && let Some(assistant) = s
            .settings
            .bots
            .iter()
            .find(|bot| bot.id == ASSISTANT_BOT_ID)
    {
        let toggle = Switch::new(assistant.enabled)
            .flat()
            .label("Local assistant")
            .hide_label()
            .disabled(a.assistant_pending)
            .on_toggle(|st: &mut AppState| st.access_toggle_local_assistant())
            .build(k)
            .key("settings-hosts-local-assistant");
        content = content.child(settings_row(
            "Local assistant",
            Some("Turn off to stop and hide this machine’s built-in assistant when you use another host’s instead.".into()),
            toggle,
            true,
            fit,
        ));
        if let Some(error) = &a.assistant_error {
            content = content.child(
                text(error.clone())
                    .key("settings-hosts-local-assistant-error")
                    .role("alert")
                    .font(ty::caption())
                    .color(c.danger)
                    .wrap(),
            );
        }
    }

    let Some(h) = h else {
        content = content.child(
            text("Host details load when Patterm is connected.")
                .key("settings-hosts-loading")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
        return vec![settings_section(
            "hosts",
            "This host",
            None,
            None,
            content,
            fit,
        )];
    };

    if h.peers.is_empty() && !a.pairing_open && a.code.is_none() {
        content = content.child(
            text("No paired hosts yet. Show a pairing code on one host and enter it on the other.")
                .key("settings-hosts-empty")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }

    if !h.peers.is_empty() {
        let peers: Vec<El> = h
            .peers
            .iter()
            .map(|peer| {
                super::super::host_edit::peer_item(s, h, peer, fit.roomy, fit.mobile, k, layer)
            })
            .collect();
        content = content.child(super::settings_list("peers", peers, ""));
    }

    vec![settings_section(
        "hosts",
        "This host",
        None,
        None,
        content,
        fit,
    )]
}

fn pair_form(s: &AppState, fit: Fit, k: &Kit) -> El {
    let c = ds::c();
    let a = &s.settings.access;
    let url_input = TextInput::new(&a.pair_url)
        .placeholder("https://patterm.example.ts.net")
        .label("Address of the other host")
        .width(None)
        .height(32.0)
        .on_edit(|st: &mut AppState| &mut st.settings.access.pair_url)
        .on_submit(|st: &mut AppState, _| st.access_pair())
        .build(k)
        .key("settings-hosts-pair-url");
    let code_input = TextInput::new(&a.pair_code)
        .placeholder("ABCD-EFGH")
        .label("Pairing code")
        .width(if fit.mobile { None } else { Some(128.0) })
        .height(32.0)
        .on_edit(|st: &mut AppState| &mut st.settings.access.pair_code)
        .on_submit(|st: &mut AppState, _| st.access_pair())
        .build(k)
        .key("settings-hosts-pair-code");
    let busy = a.pairing_pending;
    let can_pair =
        !busy && !a.pair_url.text.trim().is_empty() && !a.pair_code.text.trim().is_empty();
    let submit = forms::compact_primary_button(
        if busy { "Pairing…" } else { "Pair" },
        !can_pair,
        |st: &mut AppState| st.access_pair(),
        k,
    )
    .key("settings-hosts-pair-submit");
    let cancel = forms::compact_outline_button(
        "Cancel",
        busy,
        |st: &mut AppState| st.access_cancel_pairing(),
        k,
    )
    .key("settings-hosts-pair-cancel");

    let fields = if fit.mobile {
        col()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(url_input)
            .child(code_input)
            .child(row().gap(8.0).center_y().child(submit).child(cancel))
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .flex_wrap()
            .center_y()
            .child(row().grow(1.0).min_w(200.0).child(url_input))
            .child(code_input)
            .child(submit)
            .child(cancel)
    };

    col()
        .key("settings-hosts-pair-form")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .padding(14.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.40))
        .border(1.0, c.border_shell)
        .child(
            text("On the other host, open Settings → Hosts and choose Show pairing code. Then enter its address and the code here.")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        )
        .child(fields)
        .children(a.pair_error.as_ref().map(|error| {
            text(error.clone())
                .key("settings-hosts-pair-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap()
        }))
}

pub(super) fn remote_sections(s: &AppState, fit: Fit, k: &Kit, layer: &mut Vec<El>) -> Vec<El> {
    let c = ds::c();
    let a = &s.settings.access;
    let view = s.settings.remote.as_ref();
    let draft_mode = a.draft.mode;
    let mode_desc = mode_description(draft_mode);
    let mode_idx = mode_index(draft_mode);
    let mode_control = if view.is_none() {
        forms::segmented_disabled(
            &["This machine", "Tailscale", "Network"],
            Some(mode_idx),
            "Where browsers can open Patterm from",
            k,
        )
    } else {
        forms::segmented(
            &["This machine", "Tailscale", "Network"],
            None,
            Some(mode_idx),
            "Where browsers can open Patterm from",
            |st: &mut AppState, index, tx| {
                if let Some(mode) = mode_from_index(index) {
                    st.access_set_remote_mode(mode);
                    tx.instant();
                }
            },
            k,
        )
    }
    .key("settings-remote-mode");

    let mut reach = col().w_full().gap(20.0);
    if let Some(error) = &a.remote_error {
        reach = reach.child(
            text(error.clone())
                .key("settings-remote-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    reach = reach.child(settings_row(
        "Open from",
        Some(mode_desc.into()),
        mode_control,
        false,
        fit,
    ));

    if draft_mode == RemoteAccessMode::Tailscale
        && let Some(view) = view
    {
        match &view.tailscale {
            TailscaleView::Unavailable { error } => {
                reach = reach.child(
                    text(error.clone())
                        .key("settings-remote-tailscale-error")
                        .role("status")
                        .font(ty::caption())
                        .color(c.warning)
                        .wrap(),
                );
            }
            TailscaleView::Connected {
                hostname,
                owner_login,
            } => {
                reach = reach.child(
                    text(format!(
                        "Patterm serves https://{hostname} and adds only its own route to Tailscale Serve, leaving other apps’ routes alone. Funnel is always refused."
                    ))
                    .key("settings-remote-url")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
                );
                let login = owner_login.clone();
                let desc = match &login {
                    Some(login) => format!(
                        "Refuse requests Tailscale says come from anyone but {login}. Tagged devices send no login, so your tailnet’s rules or a password decide those."
                    ),
                    None => "This machine is tagged, so Tailscale cannot say whose it is.".into(),
                };
                let toggle = Switch::new(a.draft.owner_login.is_some())
                    .flat()
                    .label("Only me")
                    .hide_label()
                    .disabled(login.is_none())
                    .on_toggle(|st: &mut AppState| st.access_toggle_remote_owner())
                    .build(k)
                    .key("settings-remote-owner");
                reach = reach.child(col().w_full().pl(24.0).child(settings_row(
                    "Only me",
                    Some(desc),
                    toggle,
                    true,
                    fit,
                )));
            }
        }
    }

    if draft_mode == RemoteAccessMode::Network
        && let Some(view) = view
    {
        let addresses = &view.addresses;
        let options: Vec<ComboboxOption> = addresses
            .iter()
            .map(|address| ComboboxOption::new(address.clone(), address.clone()))
            .collect();
        let current = a
            .draft
            .bind
            .as_deref()
            .filter(|bind| addresses.iter().any(|address| address == bind));
        let label = current.unwrap_or("Choose an address");
        let placeholder = current.is_none();
        let trigger_w = if fit.roomy { 224.0 } else { 280.0 };
        let trigger = bind_trigger(label, placeholder, trigger_w);
        let choose = |st: &mut AppState, value: &str, _: &mut rune::Tx| {
            st.access_pick_remote_bind(value);
        };
        let select = if fit.mobile {
            components::searchable_select_mobile(
                "settings-remote-bind",
                &a.bind_combo,
                &options,
                |st: &mut AppState| &mut st.settings.access.bind_combo,
                current,
                "Address to listen on",
                "Search addresses…",
                280.0,
                Placement::BottomStart,
                Some(trigger),
                None,
                choose,
                k,
                layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::searchable_select(
                "settings-remote-bind",
                &a.bind_combo,
                &options,
                |st: &mut AppState| &mut st.settings.access.bind_combo,
                current,
                "Address to listen on",
                "Search addresses…",
                280.0,
                Placement::BottomStart,
                Some(trigger),
                None,
                choose,
                k,
                layer,
            )
        };
        reach = reach
            .child(
                col()
                    .w_full()
                    .pl(24.0)
                    .child(settings_row(
                        "Address",
                        Some("Browsers on that network open Patterm at this address.".into()),
                        select,
                        false,
                        fit,
                    )),
            )
            .child(
                text("The connection is not encrypted, so use this only on networks you trust. Copying from terminals needs HTTPS, so it works only on this machine.")
                    .key("settings-remote-network-warning")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        if !a.password_set() {
            reach = reach.child(
                text("Set a password below first. Anyone on the network could use Patterm without one.")
                    .key("settings-remote-network-password-warning")
                    .role("status")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        }
    }

    if let Some(view) = view {
        for warning in &view.running.warnings {
            reach = reach.child(
                text(warning.clone())
                    .key("settings-remote-warning")
                    .role("status")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        }
        if a.remote_changed(view) {
            let applicable = a.remote_applicable(Some(view));
            let busy = a.applying_remote;
            let label = if busy {
                "Applying…"
            } else if view.can_restart {
                "Apply and restart"
            } else {
                "Save"
            };
            let mut actions = row()
                .w_full()
                .gap(12.0)
                .center_y()
                .flex_wrap()
                .child(
                    forms::compact_primary_button(
                        label,
                        busy || !applicable,
                        |st: &mut AppState| st.access_apply_remote(),
                        k,
                    )
                    .key("settings-remote-apply"),
                )
                .child(
                    forms::compact_outline_button(
                        "Cancel",
                        busy,
                        |st: &mut AppState| st.access_reset_remote_draft(),
                        k,
                    )
                    .key("settings-remote-cancel"),
                );
            if leaves_this_browser(s, &a.draft) {
                actions = actions.child(
                    text(format!(
                        "This browser uses {}, which stops working after this change.",
                        page_origin(s)
                    ))
                    .key("settings-remote-leaves")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
                );
            }
            reach = reach.child(actions);
        }
    } else if a.remote_error.is_none() {
        reach = reach.child(
            text("Remote access loads when Patterm is connected.")
                .key("settings-remote-loading")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    if let Some(notice) = &a.remote_notice {
        reach = reach.child(
            text(notice.clone())
                .key("settings-remote-notice")
                .role("status")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }

    // Password section.
    let password_set = a.password_set();
    let session_ready = a.session.is_some();
    let mut password_content = col().w_full().gap(20.0);
    if let Some(error) = &a.session_error {
        password_content = password_content.child(
            text(error.clone())
                .key("settings-remote-session-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    let password_desc = if password_set {
        "Set. Changing or removing it signs out every browser."
    } else {
        "Not set. Anyone who can reach this server can use it."
    };
    let password_controls = if !a.editing_password {
        let edit = forms::compact_outline_button(
            if password_set {
                "Change"
            } else {
                "Set password"
            },
            !session_ready || a.password_pending,
            |st: &mut AppState| st.access_start_password_edit(),
            k,
        )
        .key("settings-remote-password-edit");
        if password_set {
            row().gap(8.0).center_y().child(edit).child(
                forms::xs_ghost_danger_button("Remove", |st: &mut AppState| {
                    st.access_start_password_remove()
                })
                .key("settings-remote-password-remove"),
            )
        } else {
            row().child(edit)
        }
    } else {
        row()
    };
    password_content = password_content.child(
        settings_row(
            "Password",
            Some(password_desc.into()),
            password_controls,
            false,
            fit,
        )
        .key("settings-remote-password"),
    );
    if a.editing_password {
        password_content = password_content.child(password_form(s, fit, k));
    }

    if password_set {
        password_content = password_content.child(settings_row(
            "This browser",
            Some("Sign out here. To sign out everywhere, change the password.".into()),
            forms::compact_outline_button(
                "Sign out",
                a.signing_out,
                |st: &mut AppState| st.access_sign_out(),
                k,
            )
            .key("settings-remote-signout"),
            false,
            fit,
        ));
        if let Some(error) = &a.sign_out_error {
            password_content = password_content.child(
                text(error.clone())
                    .key("settings-remote-signout-error")
                    .role("alert")
                    .font(ty::caption())
                    .color(c.danger)
                    .wrap(),
            );
        }
    }
    if a.session
        .as_ref()
        .is_some_and(|session| session.tailnet && !session.password_set)
    {
        password_content = password_content.child(
            text("Tailscale can't say who is using a tagged device, so your tailnet's access rules decide who reaches Patterm from those. Set a password to be sure it's you.")
                .key("settings-remote-tailnet-note")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }

    vec![
        settings_section(
            "access-reach",
            "Reach",
            Some(
                "Where browsers can open Patterm from. Applying a change restarts Patterm’s web server; agents and terminals keep running.",
            ),
            None,
            reach,
            fit,
        ),
        settings_section(
            "access-password",
            "Password",
            Some(
                "Optional. With a password, every browser signs in once and stays signed in for a year.",
            ),
            None,
            password_content,
            fit,
        ),
    ]
}

fn password_form(s: &AppState, fit: Fit, k: &Kit) -> El {
    let c = ds::c();
    let a = &s.settings.access;
    let password_set = a.password_set();
    let mut fields = col().w_full().max_w(320.0).gap(10.0);
    if password_set {
        fields = fields.child(
            TextInput::new(&a.current_password)
                .secure()
                .placeholder("Current password")
                .label("Current password")
                .width(None)
                .height(32.0)
                .on_edit(|st: &mut AppState| &mut st.settings.access.current_password)
                .on_submit(|st: &mut AppState, _| st.access_save_password())
                .build(k)
                .key("settings-remote-current-password"),
        );
    }
    if !a.removing_password {
        fields = fields
            .child(
                TextInput::new(&a.new_password)
                    .secure()
                    .placeholder("New password, at least 8 characters")
                    .label("New password")
                    .width(None)
                    .height(32.0)
                    .on_edit(|st: &mut AppState| &mut st.settings.access.new_password)
                    .on_submit(|st: &mut AppState, _| st.access_save_password())
                    .build(k)
                    .key("settings-remote-new-password"),
            )
            .child(
                TextInput::new(&a.repeat_password)
                    .secure()
                    .placeholder("New password again")
                    .label("New password again")
                    .width(None)
                    .height(32.0)
                    .on_edit(|st: &mut AppState| &mut st.settings.access.repeat_password)
                    .on_submit(|st: &mut AppState, _| st.access_save_password())
                    .build(k)
                    .key("settings-remote-repeat-password"),
            );
    }
    if let Some(error) = &a.password_error {
        fields = fields.child(
            text(error.clone())
                .key("settings-remote-password-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    let busy = a.password_pending;
    let ready = a.password_ready();
    let submit_label = if busy {
        "Saving…"
    } else if a.removing_password {
        "Remove password"
    } else {
        "Save password"
    };
    let actions = row()
        .gap(8.0)
        .center_y()
        .child(
            forms::compact_primary_button(
                submit_label,
                busy || !ready,
                |st: &mut AppState| st.access_save_password(),
                k,
            )
            .key("settings-remote-password-submit"),
        )
        .child(
            forms::compact_outline_button(
                "Cancel",
                busy,
                |st: &mut AppState| st.access_stop_password_edit(),
                k,
            )
            .key("settings-remote-password-cancel"),
        );
    let mut body = col().w_full().gap(10.0).child(fields).child(actions);
    if !fit.mobile {
        body = body.max_w(384.0);
    }
    col()
        .key("settings-remote-password-form")
        .w_full()
        .min_w(0.0)
        .padding(14.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.40))
        .border(1.0, c.border_shell)
        .child(body)
}

fn bind_trigger(label: &str, placeholder: bool, width: f32) -> El {
    let c = ds::c();
    row()
        .role("button")
        .focusable(true)
        .label(label.to_owned())
        .w(width)
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .radius(r::MD)
        .center_y()
        .border(1.0, c.border)
        .hover_fill(c.row_hover)
        .press_scale(0.99)
        .child(
            text(label.to_owned())
                .font(ty::compact())
                .color(if placeholder { c.text_muted } else { c.primary })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            icon(&icons::CHEVRON_DOWN, 14.0)
                .color(c.text_muted)
                .a11y_hidden(),
        )
}
