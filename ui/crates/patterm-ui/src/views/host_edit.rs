//! Settings › Hosts: one paired host's row and its editable linked projects, matching
//! `HostSettings.vue`. The peer's name and endpoint stay read-only; only this host's name
//! is editable in Settings, and pairing is not reimplemented here.

use patterm_protocol::hosts::{HostOverview, LinkableProject, PeerHost, PeerLinkState};
use rune::{Color, El, col, el, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement, Switch};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, sz, ty};
use crate::state::host_edit::{
    LinkForm, PeerUi, link_local_options, link_remote_options,
};
use crate::state::AppState;

/// `SettingsItem` list row with a multi-line linked-projects area. `self_name` is this
/// host's name, shown in the "On …" column heading and project choice labels.
#[allow(clippy::too_many_arguments)]
pub(crate) fn peer_item(
    s: &AppState,
    overview: &HostOverview,
    peer: &PeerHost,
    roomy: bool,
    mobile: bool,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let ui = s.settings.peer_edit.peer(&peer.host_id);
    let busy = ui.is_some_and(PeerUi::busy);
    let expanded = ui.is_some_and(|ui| ui.expanded);
    let (state_label, tone) = match peer.link.state {
        PeerLinkState::Connected => ("Connected", c.success),
        PeerLinkState::Connecting => ("Connecting…", c.warning),
        PeerLinkState::Offline => ("Offline", c.text_faint),
    };

    let mut meta = peer
        .url
        .clone()
        .unwrap_or_else(|| "Paired from the other host".into());
    if let Some(seen) = peer.last_connected_at.as_deref() {
        meta.push_str(&format!(" · last connected {}", short_timestamp(seen)));
    }
    let meta_help = meta.clone();
    let meta_el = text(meta)
        .font(ty::caption())
        .color(c.text_muted)
        .truncate()
        .help(meta_help);

    let main = row()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(el().w(7.0).h(7.0).radius(3.5).fill(tone).help(state_label))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(peer.name.clone())
                                .font(ty::tool_row_medium())
                                .color(c.primary)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            text(state_label)
                                .font(ty::meta_11())
                                .color(if peer.link.state == PeerLinkState::Connected {
                                    c.text_muted
                                } else {
                                    c.warning
                                })
                                .single_line(),
                        ),
                )
                .child(meta_el),
        );

    let show_id = peer.host_id.clone();
    let switch = Switch::new(peer.show_agents)
        .flat()
        .label(format!("Show agents here for {}", peer.name))
        .hide_label()
        .disabled(busy)
        .on_toggle(move |st: &mut AppState| st.host_edit_toggle_show_agents(&show_id))
        .build(k)
        .key(format!("settings-peer-{}-show", peer.host_id));
    let show_group = row()
        .gap(8.0)
        .center_y()
        .help("Its agents can still message this host’s agents while hidden.")
        .child(
            text("Show agents here")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
        .child(switch);
    let unpair_id = peer.host_id.clone();
    let unpair_name = peer.name.clone();
    let unpair = text_action(
        format!("settings-peer-{}-unpair", peer.host_id),
        "Unpair".into(),
        format!("Unpair {}", peer.name),
        c.danger,
        busy,
        move |st: &mut AppState| {
            st.settings_ask(crate::state::settings::SettingsConfirm::Unpair {
                host_id: unpair_id.clone(),
                name: unpair_name.clone(),
            })
        },
    );

    let header = if roomy && !mobile {
        row()
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(12.0)
            .center_y()
            .child(col().grow(1.0).min_w(0.0).child(main))
            .child(show_group)
            .child(unpair)
    } else {
        col()
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(8.0)
            .child(row().w_full().min_w(0.0).child(main.grow(1.0)))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(show_group)
                    .child(spacer())
                    .child(unpair),
            )
    };

    let indent = if mobile { 18.0 } else { 24.0 };
    let mut errors: Vec<El> = Vec::new();
    if let Some(link_error) = peer.link.error.as_deref() {
        errors.push(
            text(link_error.to_owned())
                .key(format!("settings-peer-{}-link-warning", peer.host_id))
                .font(ty::caption())
                .color(c.warning)
                .wrap(),
        );
    }
    if let Some(error) = ui.and_then(|ui| ui.error.as_deref()) {
        errors.push(
            text(error.to_owned())
                .key(format!("settings-peer-{}-error", peer.host_id))
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }

    let mut item = col().key(format!("settings-peer-{}", peer.host_id)).w_full().min_w(0.0);
    item = item.child(header);
    if !errors.is_empty() {
        item = item.child(
            col()
                .w_full()
                .pl(indent)
                .pr(14.0)
                .pb(6.0)
                .gap(2.0)
                .children(errors),
        );
    }
    item = item.child(links_area(
        s, overview, peer, ui, busy, expanded, indent, roomy, mobile, k, layer,
    ));
    item
}

#[allow(clippy::too_many_arguments)]
fn links_area(
    s: &AppState,
    overview: &HostOverview,
    peer: &PeerHost,
    ui: Option<&PeerUi>,
    busy: bool,
    expanded: bool,
    indent: f32,
    roomy: bool,
    mobile: bool,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let suggestions = ui.map(|ui| ui.suggestions(peer)).unwrap_or_default();
    let linked = peer.projects.len();
    let summary = link_summary(linked, suggestions.len());
    let toggle_id = peer.host_id.clone();
    let toggle = row()
        .key(format!("settings-peer-{}-links-toggle", peer.host_id))
        .role("button")
        .label(summary.clone())
        .expanded(expanded)
        .focusable(true)
        .h(28.0)
        .px(4.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .hover_fill(c.row_hover)
        .press_scale(0.98)
        .on_press(move |st: &mut AppState| st.host_edit_toggle_peer(&toggle_id))
        .child(
            icon(&icons::CHEVRON_RIGHT, 14.0)
                .color(c.text_muted)
                .rotate(if expanded {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.0
                })
                .rotate_motion(crate::motion::ACCORDION),
        )
        .child(
            text(summary)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );

    let host = peer.name.clone();
    let host_id = peer.host_id.clone();
    let mcp = text_action(
        format!("settings-peer-{host_id}-mcp"),
        "MCP servers".into(),
        format!("MCP servers on {host}"),
        c.primary,
        peer.link.state != PeerLinkState::Connected,
        move |st: &mut AppState| {
            if st.settings.hosts.as_ref().is_some_and(|h| h.peers.iter().any(|p| {
                p.name == host && p.host_id == host_id && p.link.state == PeerLinkState::Connected
            })) {
                st.settings_choose_host(Some(host.clone()));
            }
        },
    );
    let body = expanded.then(|| {
        links_body(
            overview,
            peer,
            ui,
            busy,
            suggestions,
            roomy,
            mobile,
            s.sheet_bottom_inset(),
            k,
            layer,
        )
    });
    col()
        .w_full()
        .pl(if mobile { indent - 4.0 } else { indent - 6.0 })
        .pr(14.0)
        .pb(12.0)
        .gap(2.0)
        .child(
            row().w_full().center_y().flex_wrap().gap(4.0)
                .child(toggle.opacity(if peer.show_agents { 1.0 } else { 0.6 }))
                .child(mcp),
        )
        .children(body)
}

#[allow(clippy::too_many_arguments)]
fn links_body(
    overview: &HostOverview,
    peer: &PeerHost,
    ui: Option<&PeerUi>,
    busy: bool,
    suggestions: Vec<crate::state::host_edit::SuggestionRow<'_>>,
    roomy: bool,
    mobile: bool,
    bottom_pad: f32,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let form = ui.and_then(|ui| ui.link_form.as_ref());
    let mut body = col()
        .key(format!("settings-peer-{}-links", peer.host_id))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(
            text(
                "Optional. Linking combines matching repositories into one project and lets agents message across machines."
                    .to_owned(),
            )
            .font(ty::caption())
            .color(c.text_muted)
            .max_w(520.0)
            .wrap(),
        );

    if !peer.projects.is_empty() || !suggestions.is_empty() || form.is_some() {
        body = body.child(
            row()
                .w_full()
                .h(18.0)
                .gap(6.0)
                .center_y()
                .a11y_hidden()
                .child(column_label(format!("On {}", overview.identity.name)))
                .child(el().w(12.0))
                .child(column_label(format!("On {}", peer.name)))
                .child(el().w(52.0)),
        );
    }

    if !peer.projects.is_empty() {
        let mut linked_rows = col().w_full().min_w(0.0).gap(2.0);
        for link in &peer.projects {
            let id = peer.host_id.clone();
            let project_id = link.project_id.clone();
            let action = text_action(
                format!("settings-peer-{}-unlink-{}", peer.host_id, link.project_id),
                "Unlink".into(),
                format!("Unlink {}", link.project_name),
                c.danger,
                busy,
                move |st: &mut AppState| st.host_edit_ask_unlink(&id, &project_id),
            );
            linked_rows = linked_rows.child(
                link_grid_row(
                    link.project_name.clone(),
                    link.remote_project_name.clone(),
                    false,
                    action,
                )
                .key(format!(
                    "settings-peer-{}-link-{}",
                    peer.host_id, link.project_id
                )),
            );
        }
        body = body.child(linked_rows);
    }

    if form.is_none() && peer.link.state == PeerLinkState::Connected && !suggestions.is_empty() {
        let mut suggested_rows = col().w_full().min_w(0.0).gap(2.0);
        for suggestion in suggestions {
            let id = peer.host_id.clone();
            let local_id = suggestion.local.id.clone();
            let remote_id = suggestion.remote.id.clone();
            let action = text_action(
                format!(
                    "settings-peer-{}-suggest-link-{}",
                    peer.host_id, suggestion.local.id
                ),
                "Link".into(),
                format!("Link {} with {}", suggestion.local.name, peer.name),
                c.primary,
                busy,
                move |st: &mut AppState| {
                    st.host_edit_link_suggestion(&id, &local_id, &remote_id)
                },
            );
            let row_el = link_grid_row(
                suggestion.local.name.clone(),
                suggestion.remote.name.clone(),
                true,
                action,
            )
            .key(format!(
                "settings-peer-{}-suggestion-{}",
                peer.host_id, suggestion.local.id
            ));
            let row_el = match suggestion.git_remote {
                Some(remote) => row_el.help(format!("Both projects use the git remote {remote}")),
                None => row_el,
            };
            suggested_rows = suggested_rows.child(row_el);
        }
        body = body.child(suggested_rows);
    }

    if let Some(form) = form {
        body = body.child(link_form(
            overview, peer, ui, form, busy, roomy, mobile, bottom_pad, k, layer,
        ));
    } else if peer.link.state == PeerLinkState::Connected {
        let loading = ui.is_some_and(PeerUi::loading_link_form);
        let id = peer.host_id.clone();
        body = body.child(text_action(
            format!("settings-peer-{}-link-start", peer.host_id),
            if loading {
                "Loading projects…".into()
            } else {
                "Link a project…".into()
            },
            format!("Link a project with {}", peer.name),
            c.primary,
            busy || loading,
            move |st: &mut AppState| st.host_edit_start_linking(&id),
        ));
    } else if peer.projects.is_empty() {
        body = body.child(
            text(format!("Connect to {} to link projects.", peer.name))
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }

    body
}

#[allow(clippy::too_many_arguments)]
fn link_form(
    overview: &HostOverview,
    peer: &PeerHost,
    ui: Option<&PeerUi>,
    form: &LinkForm,
    busy: bool,
    roomy: bool,
    mobile: bool,
    bottom_pad: f32,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let projects = ui
        .and_then(|ui| ui.projects.as_ref())
        .filter(|projects| projects.host_id == peer.host_id);
    let local_projects: Vec<&LinkableProject> = projects
        .map(|projects| link_local_options(peer, projects))
        .unwrap_or_default();
    let remote_projects: Vec<&LinkableProject> = projects
        .map(|projects| link_remote_options(peer, projects))
        .unwrap_or_default();
    let local_options: Vec<ComboboxOption> = local_projects
        .iter()
        .map(|project| {
            ComboboxOption::new(project.id.clone(), project.name.clone()).detail(project.path.clone())
        })
        .collect();
    let remote_options: Vec<ComboboxOption> = remote_projects
        .iter()
        .map(|project| {
            ComboboxOption::new(project.id.clone(), project.name.clone()).detail(project.path.clone())
        })
        .collect();
    let local_current = form.local.as_deref().filter(|id| {
        local_projects.iter().any(|project| project.id == *id)
    }).map(str::to_owned);
    let remote_current = form.remote.as_deref().filter(|id| {
        remote_projects.iter().any(|project| project.id == *id)
    }).map(str::to_owned);
    let local_label = local_current
        .as_deref()
        .and_then(|id| local_projects.iter().find(|project| project.id == id))
        .map(|project| project.name.clone())
        .unwrap_or_else(|| "Project here".into());
    let remote_label = remote_current
        .as_deref()
        .and_then(|id| remote_projects.iter().find(|project| project.id == id))
        .map(|project| project.name.clone())
        .unwrap_or_else(|| format!("Project on {}", peer.name));

    let side = roomy && !mobile;
    let choice_w = if side {
        180.0
    } else if mobile {
        280.0
    } else {
        260.0
    };
    let menu_w = if side { 240.0 } else { 280.0 };

    let local_id = peer.host_id.clone();
    let local_access = peer.host_id.clone();
    let local_key = format!("settings-peer-{}-link-local", peer.host_id);
    let choose_local = move |st: &mut AppState, value: &str, _: &mut rune::Tx| {
        st.host_edit_pick_local(&local_id, value);
    };
    let local_select = if mobile {
        components::searchable_select_mobile(
            &local_key,
            &form.local_combo,
            &local_options,
            move |st: &mut AppState| {
                &mut st
                    .settings
                    .peer_edit
                    .peers
                    .get_mut(&local_access)
                    .and_then(|ui| ui.link_form.as_mut())
                    .expect("link form")
                    .local_combo
            },
            local_current.as_deref(),
            "Project on this host",
            "Search projects…",
            menu_w,
            Placement::BottomStart,
            Some(choice_trigger(
                local_label,
                local_current.is_none(),
                choice_w,
            )),
            None,
            choose_local,
            k,
            layer,
            bottom_pad,
        )
    } else {
        components::searchable_select(
            &local_key,
            &form.local_combo,
            &local_options,
            move |st: &mut AppState| {
                &mut st
                    .settings
                    .peer_edit
                    .peers
                    .get_mut(&local_access)
                    .and_then(|ui| ui.link_form.as_mut())
                    .expect("link form")
                    .local_combo
            },
            local_current.as_deref(),
            "Project on this host",
            "Search projects…",
            menu_w,
            Placement::BottomStart,
            Some(choice_trigger(
                local_label,
                local_current.is_none(),
                choice_w,
            )),
            None,
            choose_local,
            k,
            layer,
        )
    };
    let remote_id = peer.host_id.clone();
    let remote_access = peer.host_id.clone();
    let remote_key = format!("settings-peer-{}-link-remote", peer.host_id);
    let remote_label_text = format!("Project on {}", peer.name);
    let choose_remote = move |st: &mut AppState, value: &str, _: &mut rune::Tx| {
        st.host_edit_pick_remote(&remote_id, value);
    };
    let remote_select = if mobile {
        components::searchable_select_mobile(
            &remote_key,
            &form.remote_combo,
            &remote_options,
            move |st: &mut AppState| {
                &mut st
                    .settings
                    .peer_edit
                    .peers
                    .get_mut(&remote_access)
                    .and_then(|ui| ui.link_form.as_mut())
                    .expect("link form")
                    .remote_combo
            },
            remote_current.as_deref(),
            remote_label_text.clone(),
            "Search projects…",
            menu_w,
            Placement::BottomStart,
            Some(choice_trigger(
                remote_label,
                remote_current.is_none(),
                choice_w,
            )),
            None,
            choose_remote,
            k,
            layer,
            bottom_pad,
        )
    } else {
        components::searchable_select(
            &remote_key,
            &form.remote_combo,
            &remote_options,
            move |st: &mut AppState| {
                &mut st
                    .settings
                    .peer_edit
                    .peers
                    .get_mut(&remote_access)
                    .and_then(|ui| ui.link_form.as_mut())
                    .expect("link form")
                    .remote_combo
            },
            remote_current.as_deref(),
            remote_label_text.as_str(),
            "Search projects…",
            menu_w,
            Placement::BottomStart,
            Some(choice_trigger(
                remote_label,
                remote_current.is_none(),
                choice_w,
            )),
            None,
            choose_remote,
            k,
            layer,
        )
    };

    let choices = if side {
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(col().min_w(0.0).child(local_select))
            .child(icon(&icons::LINK_2, 12.0).color(c.text_muted).a11y_hidden())
            .child(col().min_w(0.0).child(remote_select))
    } else {
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(format!("On {}", overview.identity.name))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(local_select)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(icon(&icons::LINK_2, 12.0).color(c.text_muted).a11y_hidden())
                    .child(
                        text(format!("On {}", peer.name))
                            .font(ty::caption())
                            .color(c.text_muted)
                            .single_line(),
                    ),
            )
            .child(remote_select)
    };

    let mut form_col = col()
        .key(format!("settings-peer-{}-link-form", peer.host_id))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .pt(2.0)
        .child(choices);
    if form.from_suggestion {
        form_col = form_col.child(
            text("Suggested from the git remote. Pick other projects to link a plain directory.")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    if let Some(error) = ui.and_then(|ui| ui.link_error.as_deref()) {
        form_col = form_col.child(
            text(error.to_owned())
                .key(format!("settings-peer-{}-link-error", peer.host_id))
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    let submit_id = peer.host_id.clone();
    let cancel_id = peer.host_id.clone();
    let allocate = local_current.is_none() || remote_current.is_none();
    form_col = form_col.child(
        row()
            .gap(8.0)
            .center_y()
            .child(
                forms::compact_primary_button(
                    if busy { "Linking…" } else { "Link" },
                    busy || allocate,
                    move |st: &mut AppState| st.host_edit_submit_link(&submit_id),
                    k,
                )
                .key(format!("settings-peer-{}-link-submit", peer.host_id)),
            )
            .child(
                forms::compact_outline_button(
                    "Cancel",
                    busy,
                    move |st: &mut AppState| st.host_edit_cancel_linking(&cancel_id),
                    k,
                )
                .key(format!("settings-peer-{}-link-cancel", peer.host_id)),
            ),
    );
    form_col
}

fn column_label(label: String) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(label)
                .font(ty::micro())
                .color(ds::c().text_muted)
                .truncate(),
        )
}

fn link_grid_row(local: String, remote: String, suggestion: bool, action: El) -> El {
    let c = ds::c();
    row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .min_h(24.0)
        .center_y()
        .px(4.0)
        .py(2.0)
        .radius(r::SM)
        .child(
            col().grow(1.0).min_w(0.0).child(
                text(local)
                    .font(ty::caption())
                    .color(if suggestion { c.text_muted } else { c.primary })
                    .truncate(),
            ),
        )
        .child(
            icon(&icons::LINK_2, 12.0)
                .color(if suggestion {
                    c.text_muted.alpha(0.40)
                } else {
                    c.text_muted
                })
                .a11y_hidden(),
        )
        .child(
            col().grow(1.0).min_w(0.0).child(
                text(remote)
                    .font(ty::caption())
                    .color(if suggestion { c.text_muted } else { c.primary })
                    .truncate(),
            ),
        )
        .child(row().w(52.0).center_y().child(action))
}

fn text_action(
    key: String,
    label: String,
    accessible: String,
    color: Color,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let action = row()
        .key(key)
        .role("button")
        .label(accessible)
        .focusable(!disabled)
        .h(sz::BTN_XS - 4.0)
        .px(6.0)
        .radius(r::SM)
        .center()
        .child(
            text(label)
                .font(ty::compact())
                .color(color)
                .single_line(),
        );
    if disabled {
        action.opacity(0.45)
    } else {
        action
            .hover_fill(if color == c.danger {
                c.danger.alpha(0.10)
            } else {
                c.row_hover
            })
            .press_fill(if color == c.danger {
                c.danger.alpha(0.16)
            } else {
                c.muted
            })
            .press_scale(0.97)
            .on_press(on_press)
    }
}

fn choice_trigger(label: String, placeholder: bool, width: f32) -> El {
    let c = ds::c();
    row()
        .role("button")
        .focusable(true)
        .label(label.clone())
        .w(width)
        .h(sz::BTN_SM)
        .px(12.0)
        .gap(8.0)
        .radius(r::MD)
        .center_y()
        .border(1.0, c.border)
        .hover_fill(c.row_hover)
        .press_scale(0.99)
        .child(
            text(label)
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

fn link_summary(linked: usize, suggestions: usize) -> String {
    let linked_label = if linked == 1 {
        "1 linked repository".to_owned()
    } else {
        format!("{linked} linked repositories")
    };
    if linked > 0 && suggestions > 0 {
        format!("{linked_label} · {suggestions} suggested")
    } else if linked > 0 {
        linked_label
    } else if suggestions > 0 {
        format!("Link matching repositories ({suggestions} suggested)")
    } else {
        "Link matching repositories".into()
    }
}

fn short_timestamp(value: &str) -> String {
    let date = value.get(0..10);
    let time = value.get(11..16);
    if let (Some(date), Some(time)) = (date, time)
        && date.get(4..5) == Some("-")
        && date.get(7..8) == Some("-")
    {
        let year = date.get(0..4);
        let month = date.get(5..7);
        let day = date.get(8..10);
        if let (Some(year), Some(month), Some(day)) = (year, month, day)
            && year.bytes().all(|b| b.is_ascii_digit())
            && month.bytes().all(|b| b.is_ascii_digit())
            && day.bytes().all(|b| b.is_ascii_digit())
        {
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            if let Ok(month) = month.parse::<usize>()
                && (1..=12).contains(&month)
            {
                return format!(
                    "{} {} {} UTC",
                    day.trim_start_matches('0'),
                    MONTHS[month - 1],
                    time
                );
            }
        }
    }
    value.to_owned()
}

/// The unlink confirmation dialog, mounted into the root layer by Settings.
pub(crate) fn mount_modals(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(confirm) = s.settings.peer_edit.confirm_unlink.as_ref() else {
        return;
    };
    components::confirm_dialog(
        "settings-confirm-unlink",
        format!("Unlink {}?", confirm.project_name),
        format!(
            "Unlink {} from {} on {}?",
            confirm.project_name, confirm.remote_project_name, confirm.peer_name
        ),
        Some("The projects stay on their hosts. Only the link is removed.".into()),
        "Unlink",
        true,
        true,
        mobile,
        |st: &mut AppState| st.host_edit_cancel_unlink(),
        |st: &mut AppState| st.host_edit_confirm_unlink(),
        k,
        layer,
    );
}
