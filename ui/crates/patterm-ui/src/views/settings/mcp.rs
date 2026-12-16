//! Settings › MCP servers (`McpServerSettings.vue`): the local or paired host's servers,
//! import result, OAuth sign-in lifecycle, credential editing, destination review and
//! code-mode tool permissions.

use patterm_protocol::mcp_servers::{
    McpAuth, McpDelivery, McpImportResult, McpRedirect, McpServerView, McpSignInVia,
    McpToolPermission, McpToolPolicy, McpTransport,
};
use rune::{Color, El, Span, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, Placement, SelectOption, Switch, TextArea,
    TextInput,
};

use super::{Fit, settings_list};
use crate::components::{self, forms};
use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::settings::mcp::{
    KeyValueField, McpEditor, McpKind, McpTestState, harness_label_for_import,
};

// ── Panel actions and sections ────────────────────────────────────────────

pub(super) fn panel_actions(s: &AppState, k: &Kit) -> Option<El> {
    let import_busy = s.settings.mcp.import_busy;
    let import = forms::compact_outline_button(
        if import_busy {
            "Importing…"
        } else {
            "Import from agents"
        },
        import_busy,
        |st: &mut AppState| st.mcp_import(),
        k,
    )
    .key("settings-mcp-import");
    let add = forms::compact_primary_button(
        "Add server",
        false,
        |st: &mut AppState| st.settings_add_mcp(),
        k,
    )
    .key("settings-mcp-add");
    Some(
        row()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(import)
            .child(add),
    )
}

pub(super) fn sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    vec![
        servers_section(s, k, fit),
        patterm_permissions_section(s, k, fit),
    ]
}

fn servers_section(s: &AppState, k: &Kit, fit: Fit) -> El {
    let st = &s.settings.mcp;
    let mut content = col().w_full().min_w(0.0).gap(12.0);
    if let Some(result) = &st.import_result {
        content = content.child(import_result_card(result, k));
    }
    let items: Vec<El> = st
        .servers
        .iter()
        .map(|server| server_item(s, server, k, fit))
        .collect();
    let empty = if !st.loaded && st.servers.is_empty() {
        "Loading MCP servers…"
    } else {
        "No MCP servers yet. Add one, or import the servers your agents already use."
    };
    content = content.child(settings_list("mcp", items, empty));
    super::settings_section(
        "servers",
        "Servers",
        Some(
            "Code-mode servers run through Patterm's hub with per-tool permissions for Antigravity, Codex, and Claude. OpenCode uses its own built-in code mode.",
        ),
        None,
        content,
        fit,
    )
}

fn import_result_card(result: &McpImportResult, k: &Kit) -> El {
    let c = ds::c();
    let heading = if result.added.is_empty() {
        "No new servers found".to_owned()
    } else {
        format!(
            "Imported {} {}",
            result.added.len(),
            if result.added.len() == 1 {
                "server"
            } else {
                "servers"
            }
        )
    };
    let mut card = col()
        .key("mcp-import-result")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(6.0)
        .radius(r::LG)
        .border(1.0, Color::WHITE.alpha(0.06))
        .fill(Color::WHITE.alpha(0.02))
        .role("status")
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .center_y()
                .child(
                    text(heading)
                        .font(ty::tool_row_medium())
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(components::icon_button(
                    "mcp-import-dismiss",
                    &icons::CLOSE,
                    "Dismiss import result",
                    24.0,
                    |st: &mut AppState| st.mcp_dismiss_import_result(),
                )),
        );
    if !result.added.is_empty() {
        let mut list = col().w_full().gap(4.0);
        for item in &result.added {
            let from: Vec<String> = item
                .from
                .iter()
                .map(|harness| harness_label_for_import(harness))
                .collect();
            list = list.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .flex_wrap()
                    .child(
                        text(item.name.clone())
                            .font(ty::compact())
                            .color(c.primary)
                            .single_line(),
                    )
                    .child(
                        text(format!("from {}", from.join(", ")))
                            .font(ty::caption())
                            .color(c.text_muted)
                            .wrap(),
                    ),
            );
        }
        card = card.child(list);
    }
    if !result.skipped.is_empty() {
        let mut skipped = col().w_full().gap(4.0).child(
            text("Skipped")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
        for item in &result.skipped {
            let harness = item
                .harness
                .as_deref()
                .map(harness_label_for_import)
                .map(|label| format!(" ({label})"))
                .unwrap_or_default();
            skipped = skipped.child(
                text(format!("{}{}: {}", item.name, harness, item.reason))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            );
        }
        card = card.child(skipped);
    }
    let _ = k;
    card
}

fn transport_summary(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Http { url, .. } => url.clone(),
        McpTransport::Stdio { command, args, .. } => std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn sign_in_status(server: &McpServerView) -> Option<(&'static str, Color)> {
    let state = server.sign_in.as_ref()?;
    if state.pending.is_some() {
        Some(("Signing in…", ds::c().text_muted))
    } else if state.signed_in {
        Some(("Signed in", ds::c().success))
    } else {
        Some(("Not signed in", ds::c().warning))
    }
}

fn row_item_shell(key: String, main: El, actions: Vec<El>, control: Option<El>, fit: Fit) -> El {
    let actions_row =
        (!actions.is_empty()).then(|| row().gap(2.0).center_y().flex_wrap().children(actions));
    let header = if fit.roomy {
        row()
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(12.0)
            .center_y()
            .child(main)
            .children(actions_row)
            .children(control)
    } else {
        col()
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(main)
                    .children(control),
            )
            .children(actions_row.map(|actions| actions.ml(-8.0)))
    };
    col().key(key).w_full().min_w(0.0).child(header)
}

fn xs_ghost(
    key: String,
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
        .key(key)
}

fn xs_danger(
    key: String,
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let label = label.into();
    let mut button = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(!disabled)
        .h(sz::BTN_XS)
        .px(8.0)
        .radius(r::MD)
        .center()
        .opacity(if disabled { 0.5 } else { 1.0 })
        .child(
            text(label)
                .font(ty::compact())
                .color(c.danger)
                .single_line(),
        );
    if !disabled {
        button = button
            .hover_fill(c.danger.alpha(0.10))
            .press_fill(c.danger.alpha(0.16))
            .press_scale(0.97)
            .on_press(on_press);
    }
    button
}

fn toggle_switch(server: &McpServerView, busy: bool, k: &Kit) -> El {
    let id = server.id.clone();
    Switch::new(server.enabled)
        .flat()
        .label(format!("Give {} to agents", server.name))
        .hide_label()
        .disabled(busy)
        .on_toggle(move |st: &mut AppState| st.settings_toggle_mcp(&id))
        .build(k)
        .key(format!("settings-mcp-toggle-{}", server.id))
}

fn server_item(s: &AppState, server: &McpServerView, k: &Kit, fit: Fit) -> El {
    let c = ds::c();
    let st = &s.settings.mcp;
    let busy = st.busy_action(&server.id);
    let mut title = row().min_w(0.0).gap(8.0).center_y().flex_wrap().child(
        text(server.name.clone())
            .font(ty::tool_row_medium())
            .color(if server.enabled {
                c.primary
            } else {
                c.text_muted
            })
            .min_w(0.0)
            .truncate(),
    );
    if let Some((label, color)) = sign_in_status(server) {
        title = title.child(text(label).font(ty::meta_11()).color(color).single_line());
    }
    if server.delivery == McpDelivery::Direct {
        title = title.child(
            text("Direct")
                .font(ty::meta_11())
                .color(c.text_muted)
                .single_line(),
        );
    }
    if !server.enabled {
        title = title.child(
            text("Disabled")
                .font(ty::meta_11())
                .color(c.text_muted)
                .single_line(),
        );
    }

    let summary = transport_summary(&server.transport);
    let mut main = col().grow(1.0).min_w(0.0).gap(2.0).child(title).child(
        text(summary.clone())
            .font(ty::mono_xs())
            .color(c.text_muted)
            .truncate()
            .help(summary),
    );
    if let Some(test) = st.tests.get(&server.id)
        && let Some((ok, line)) = test.summary()
    {
        let mut result = text(line)
            .key(format!("settings-mcp-test-result-{}", server.id))
            .font(ty::caption())
            .color(if ok { c.text_muted } else { c.danger })
            .min_w(0.0)
            .truncate();
        if let Some(hover) = test.title().filter(|title| !title.is_empty()) {
            result = result.help(hover);
        }
        main = main.child(result);
    }

    let mut actions = Vec::new();
    if let Some(sign_in) = &server.sign_in
        && sign_in.pending.is_none()
    {
        let id = server.id.clone();
        if sign_in.signed_in {
            actions.push(xs_ghost(
                format!("settings-mcp-signout-{}", server.id),
                "Sign out",
                busy,
                move |st: &mut AppState| st.mcp_sign_out(&id),
                k,
            ));
        } else {
            actions.push(xs_ghost(
                format!("settings-mcp-signin-{}", server.id),
                "Sign in",
                busy,
                move |st: &mut AppState| st.mcp_start_sign_in(&id, McpSignInVia::Auto),
                k,
            ));
        }
    }
    if server.delivery != McpDelivery::Direct {
        let id = server.id.clone();
        let name = server.name.clone();
        let label = if server.override_count > 0 {
            format!("Permissions ({})", server.override_count)
        } else {
            "Permissions".to_owned()
        };
        actions.push(xs_ghost(
            format!("settings-mcp-permissions-{}", server.id),
            label,
            false,
            move |st: &mut AppState| st.mcp_open_permissions(&id, &name),
            k,
        ));
    }
    let testing = matches!(st.tests.get(&server.id), Some(McpTestState::Running));
    let test_id = server.id.clone();
    actions.push(xs_ghost(
        format!("settings-mcp-test-{}", server.id),
        if testing { "Testing…" } else { "Test" },
        testing,
        move |st: &mut AppState| st.settings_test_mcp(&test_id),
        k,
    ));
    let edit_id = server.id.clone();
    actions.push(xs_ghost(
        format!("settings-mcp-edit-{}", server.id),
        "Edit",
        busy,
        move |st: &mut AppState| st.settings_edit_mcp(&edit_id),
        k,
    ));
    let rm_id = server.id.clone();
    let rm_name = server.name.clone();
    actions.push(xs_danger(
        format!("settings-mcp-delete-{}", server.id),
        "Delete",
        busy,
        move |st: &mut AppState| {
            let pin = st.settings.host.pin();
            st.settings_ask(crate::state::settings::SettingsConfirm::RemoveMcp {
                id: rm_id.clone(),
                name: rm_name.clone(),
                pin,
            })
        },
    ));

    let control = toggle_switch(server, busy, k);
    let mut item = row_item_shell(
        format!("settings-mcp-{}", server.id),
        main,
        actions,
        Some(control),
        fit,
    );
    if server
        .sign_in
        .as_ref()
        .is_some_and(|state| state.pending.is_some())
    {
        item = item.child(
            col()
                .w_full()
                .px(14.0)
                .pb(12.0)
                .child(sign_in_panel(s, server, k)),
        );
    }
    item
}

fn underline_action(
    key: String,
    label: String,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let len = label.len();
    let mut button = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(!disabled)
        .center_y()
        .opacity(if disabled { 0.5 } else { 1.0 })
        .child(
            text(label)
                .font(ty::caption())
                .color(c.text_muted)
                .spans(vec![Span::new(0, len).underline(c.text_muted)]),
        );
    if !disabled {
        button = button.on_press(on_press);
    }
    button
}

fn sign_in_panel(s: &AppState, server: &McpServerView, k: &Kit) -> El {
    let c = ds::c();
    let Some(pending) = server
        .sign_in
        .as_ref()
        .and_then(|state| state.pending.as_ref())
    else {
        return col();
    };
    let st = &s.settings.mcp;
    let busy = st.busy_action(&server.id);
    let explanation = if st.redirect == McpRedirect::Origin && !pending.loopback {
        "Finish signing in in the new tab. You'll come back to Patterm automatically."
    } else {
        "If the browser can't open the page it's sent back to, copy that page's full address and paste it here."
    };
    let open_id = server.id.clone();
    let open_row = row()
        .key(format!("settings-mcp-signin-open-{}", server.id))
        .role("button")
        .label("Open the sign-in page again")
        .focusable(true)
        .center_y()
        .on_press(move |st: &mut AppState, tx: &mut Tx| st.mcp_open_sign_in_page(&open_id, tx))
        .child(
            text("Open the sign-in page again")
                .font(ty::caption())
                .color(c.text_muted)
                .spans(vec![
                    Span::new(0, "Open the sign-in page again".len()).underline(c.text_muted),
                ]),
        );

    let pasted = st.pasted.get(&server.id).cloned().unwrap_or_default();
    let can_submit = !busy && !pasted.text.trim().is_empty();
    let id_edit = server.id.clone();
    let id_submit = server.id.clone();
    let input = TextInput::new(&pasted)
        .placeholder("http://127.0.0.1:…/callback?code=…")
        .label(format!("Sign-in address for {}", server.name))
        .width(None)
        .height(32.0)
        .text_style(ty::mono_xs())
        .on_edit(move |st: &mut AppState| {
            st.settings.mcp.pasted.entry(id_edit.clone()).or_default()
        })
        .on_submit(move |st: &mut AppState, _| st.mcp_complete_sign_in(&id_submit))
        .build(k)
        .key(format!("settings-mcp-signin-url-{}", server.id));
    let submit_id = server.id.clone();
    let submit = forms::compact_primary_button(
        "Submit",
        !can_submit,
        move |st: &mut AppState| st.mcp_complete_sign_in(&submit_id),
        k,
    )
    .key(format!("settings-mcp-signin-submit-{}", server.id));

    let cancel_id = server.id.clone();
    let cancel = underline_action(
        format!("settings-mcp-signin-cancel-{}", server.id),
        "Cancel".into(),
        busy,
        move |st: &mut AppState| st.mcp_cancel_sign_in(&cancel_id),
    );
    let mut footer = row()
        .w_full()
        .gap(12.0)
        .flex_wrap()
        .center_y()
        .child(cancel);
    if st.redirect == McpRedirect::Origin && !pending.loopback {
        let loop_id = server.id.clone();
        footer = footer.child(underline_action(
            format!("settings-mcp-signin-loopback-{}", server.id),
            "Service rejected the redirect? Sign in with paste instead".into(),
            busy,
            move |st: &mut AppState| st.mcp_start_sign_in(&loop_id, McpSignInVia::Loopback),
        ));
    }

    col()
        .key(format!("settings-mcp-signin-panel-{}", server.id))
        .w_full()
        .min_w(256.0)
        .gap(8.0)
        .padding(12.0)
        .radius(r::MD)
        .border(1.0, Color::WHITE.alpha(0.10))
        .fill(Color::WHITE.alpha(0.03))
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(explanation)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .wrap(),
                )
                .child(open_row),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(input)
                        .key(format!("settings-mcp-signin-form-{}", server.id)),
                )
                .child(submit),
        )
        .child(footer)
}

fn patterm_permissions_section(s: &AppState, k: &Kit, fit: Fit) -> El {
    let c = ds::c();
    let count = s.settings.mcp.patterm_override_count;
    let label = if count > 0 {
        format!("Permissions ({count})")
    } else {
        "Permissions".to_owned()
    };
    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text("Patterm tools")
                .font(ty::tool_row_medium())
                .color(c.primary)
                .truncate(),
        )
        .child(
            text("Peripheral Patterm tools invoked via code mode")
                .font(ty::caption())
                .color(c.text_muted)
                .truncate(),
        );
    let action = xs_ghost(
        "settings-mcp-patterm-permissions".into(),
        label,
        false,
        |st: &mut AppState| st.mcp_open_permissions("patterm", "Patterm"),
        k,
    );
    let item = row_item_shell(
        "settings-mcp-patterm-tools".into(),
        main,
        vec![action],
        None,
        fit,
    );
    let content = settings_list("mcp-patterm-tools", vec![item], "");
    super::settings_section(
        "mcp-permissions",
        "Code mode permissions",
        Some(
            "External servers auto-allow read-only tools and ask for writes or unannotated tools. Patterm's own peripheral tools auto-allow non-destructive calls and ask on destructive ones.",
        ),
        None,
        content,
        fit,
    )
}

// ── Dialogs ───────────────────────────────────────────────────────────────

pub(super) fn mount_dialogs(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    editor_dialog(s, k, mobile, layer);
    permissions_dialog(s, k, mobile, layer);
}

fn checkbox_disabled(
    checked: bool,
    label: &str,
    disabled: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    Checkbox::new(checked)
        .label(label)
        .disabled(disabled)
        .on_toggle(on_toggle)
        .build(k)
}

fn editor_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(ed) = s.settings.mcp.editor.as_ref() else {
        return;
    };
    let c = ds::c();
    let mut picker_layer = Vec::new();
    let editing = ed.original.is_some();
    let name_for_title = if ed.name.text.trim().is_empty() {
        ed.original
            .as_ref()
            .map(|server| server.name.clone())
            .unwrap_or_default()
    } else {
        ed.name.text.trim().to_owned()
    };
    let base_title = if editing {
        format!("Edit {name_for_title}")
    } else {
        "Add MCP server".to_owned()
    };
    let title = match ed.pin.host.as_deref() {
        Some(host) => format!("{base_title} on {host}"),
        None => base_title,
    };

    let body = if ed.loading {
        col().key("mcp-editor").w_full().gap(12.0).child(
            text("Loading server details…")
                .font(ty::body())
                .color(c.text_muted)
                .wrap(),
        )
    } else if !ed.loaded {
        col()
            .key("mcp-editor")
            .w_full()
            .gap(12.0)
            .children(error_line(&ed.error))
            .child(
                text("Close this dialog and try opening the server again.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            )
    } else {
        editor_body(s, ed, k, mobile, &mut picker_layer)
    };

    let footer = if ed.loaded && !ed.loading {
        let can_submit = !ed.busy && ed.destination_review.is_none();
        let cancel = forms::compact_outline_button(
            "Cancel",
            ed.busy,
            |st: &mut AppState| st.settings_close_mcp_editor(),
            k,
        )
        .key("mcp-editor-cancel");
        let save_label = if ed.busy {
            "Saving…"
        } else if editing {
            "Save"
        } else {
            "Add server"
        };
        let save = forms::compact_primary_button(
            save_label,
            !can_submit,
            |st: &mut AppState| st.settings_apply_mcp_editor(),
            k,
        )
        .key("mcp-editor-submit");
        Some(row().gap(8.0).center_y().child(cancel).child(save))
    } else {
        let cancel = forms::compact_outline_button(
            "Cancel",
            false,
            |st: &mut AppState| st.settings_close_mcp_editor(),
            k,
        )
        .key("mcp-editor-cancel");
        Some(row().gap(8.0).center_y().child(cancel))
    };

    components::modal_dialog(
        "mcp-dialog",
        title,
        Some("Agents see this server under the name you give it.".into()),
        true,
        super::dialog_width(mobile),
        body,
        footer,
        |st: &mut AppState| st.settings_close_mcp_editor(),
        k,
        layer,
    );
    layer.extend(picker_layer);
}

fn error_line(err: &Option<String>) -> Option<El> {
    err.clone()
        .map(|e| text(e).font(ty::caption()).color(ds::c().danger).wrap())
}

fn editor_body(
    s: &AppState,
    ed: &McpEditor,
    k: &Kit,
    mobile: bool,
    picker_layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let mut body = col().key("mcp-editor").w_full().gap(14.0);
    if let Some(review) = destination_review_panel(ed, k) {
        body = body.child(review);
    }

    let name = TextInput::new(&ed.name)
        .placeholder("linear")
        .label("Server name")
        .width(None)
        .height(32.0)
        .autofocus()
        .disabled(ed.busy)
        .on_edit(|st: &mut AppState| {
            let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
            ed.error = None;
            &mut ed.name
        })
        .build(k)
        .key("mcp-server-name");
    body = body.child(super::field("Name", name));

    let labels = ["Remote URL", "Local command"];
    let selected = if ed.kind == McpKind::Http { 0 } else { 1 };
    let transport = if ed.busy {
        forms::segmented_disabled(&labels, Some(selected), "Server type", k)
    } else {
        forms::segmented(
            &labels,
            None,
            Some(selected),
            "Server type",
            |st: &mut AppState, index, _| {
                st.settings_mcp_editor_set_kind(if index == 0 {
                    McpKind::Http
                } else {
                    McpKind::Stdio
                })
            },
            k,
        )
    }
    .key("mcp-server-transport");
    body = body.child(super::field("Type", transport));

    if ed.kind == McpKind::Http {
        let url = TextInput::new(&ed.url)
            .placeholder("https://mcp.example.com/mcp")
            .label("URL")
            .width(None)
            .height(32.0)
            .text_style(ty::mono_xs())
            .disabled(ed.busy)
            .on_edit(|st: &mut AppState| {
                let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
                &mut ed.url
            })
            .on_submit(|st: &mut AppState, _| st.settings_apply_mcp_editor())
            .build(k)
            .key("mcp-server-url");
        body = body.child(super::field("URL", url));

        let options = [
            SelectOption::new("oauth", "OAuth sign-in"),
            SelectOption::new("none", "None"),
        ];
        let current = if ed.auth == McpAuth::Oauth {
            "oauth"
        } else {
            "none"
        };
        let key = "mcp-server-auth";
        let auth_select = if mobile {
            components::inline_select_mobile(
                key,
                &ed.auth_select,
                &options,
                |st: &mut AppState| {
                    &mut st
                        .settings
                        .mcp
                        .editor
                        .as_mut()
                        .expect("mcp editor")
                        .auth_select
                },
                Some(current),
                "Authentication",
                Placement::BottomStart,
                |st: &mut AppState, value: &str, _: &mut Tx| st.settings_mcp_editor_set_auth(value),
                k,
                picker_layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::inline_select(
                key,
                &ed.auth_select,
                &options,
                |st: &mut AppState| {
                    &mut st
                        .settings
                        .mcp
                        .editor
                        .as_mut()
                        .expect("mcp editor")
                        .auth_select
                },
                Some(current),
                "Authentication",
                Placement::BottomStart,
                |st: &mut AppState, value: &str, _: &mut Tx| st.settings_mcp_editor_set_auth(value),
                k,
                picker_layer,
            )
        };
        body = body.child(super::field("Authentication", auth_select));

        body = body.child(key_value_editor(
            ed,
            RowKind::Headers,
            "Headers",
            "Header",
            "Value",
            "Add header",
            mobile,
            k,
        ));

        if ed.auth == McpAuth::Oauth {
            let toggle = row()
                .key("mcp-advanced-toggle")
                .role("button")
                .label("Advanced")
                .expanded(ed.advanced_open)
                .focusable(true)
                .h(28.0)
                .gap(6.0)
                .center_y()
                .on_press(|st: &mut AppState| st.settings_mcp_editor_toggle_advanced())
                .child(
                    icon(&icons::CHEVRON_RIGHT, 14.0)
                        .color(c.text_muted)
                        .rotate(if ed.advanced_open {
                            std::f32::consts::FRAC_PI_2
                        } else {
                            0.0
                        })
                        .rotate_motion(crate::motion::ACCORDION),
                )
                .child(
                    text("Advanced")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                );
            let mut advanced = col().w_full().gap(10.0).child(toggle);
            if ed.advanced_open {
                let client_id = TextInput::new(&ed.oauth_client_id)
                    .label("Client ID")
                    .width(None)
                    .height(32.0)
                    .text_style(ty::mono_xs())
                    .disabled(ed.busy)
                    .on_edit(|st: &mut AppState| {
                        let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                        ed.error = None;
                        &mut ed.oauth_client_id
                    })
                    .build(k)
                    .key("mcp-server-client-id");
                let client_secret = TextInput::new(&ed.oauth_client_secret)
                    .label("Client secret")
                    .secure()
                    .width(None)
                    .height(32.0)
                    .text_style(ty::mono_xs())
                    .disabled(ed.busy)
                    .on_edit(|st: &mut AppState| {
                        let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                        ed.error = None;
                        &mut ed.oauth_client_secret
                    })
                    .build(k)
                    .key("mcp-server-client-secret");
                let scopes = TextInput::new(&ed.oauth_scopes)
                    .placeholder("read write")
                    .label("Scopes")
                    .width(None)
                    .height(32.0)
                    .text_style(ty::mono_xs())
                    .disabled(ed.busy)
                    .on_edit(|st: &mut AppState| {
                        let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                        ed.error = None;
                        &mut ed.oauth_scopes
                    })
                    .build(k)
                    .key("mcp-server-scopes");
                advanced = advanced
                    .child(
                        text("Only for services that don't let Patterm register itself, such as GitHub and Slack.")
                            .font(ty::caption())
                            .color(c.text_muted)
                            .wrap(),
                    )
                    .child(super::field("Client ID", client_id))
                    .child(super::field("Client secret", client_secret))
                    .child(super::field("Scopes", scopes));
            }
            body = body.child(advanced.key("mcp-advanced"));
        }
    } else {
        let command = TextInput::new(&ed.command)
            .placeholder("npx")
            .label("Command")
            .width(None)
            .height(32.0)
            .text_style(ty::mono_xs())
            .disabled(ed.busy)
            .on_edit(|st: &mut AppState| {
                let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
                &mut ed.command
            })
            .on_submit(|st: &mut AppState, _| st.settings_apply_mcp_editor())
            .build(k)
            .key("mcp-server-command");
        body = body.child(super::field("Command", command));
        let args = TextArea::new(&ed.args)
            .placeholder("-y\n@example/mcp-server")
            .label("Arguments")
            .rows(3)
            .return_inserts_newline(true)
            .width(None)
            .disabled(ed.busy)
            .on_edit(|st: &mut AppState| {
                let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
                &mut ed.args
            })
            .build(k)
            .key("mcp-server-args");
        body = body.child(
            super::field("Arguments", args).child(
                text("One argument per line.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            ),
        );
        body = body.child(key_value_editor(
            ed,
            RowKind::Env,
            "Environment",
            "NAME",
            "Value",
            "Add variable",
            mobile,
            k,
        ));
    }

    let delivery_labels = ["Code mode", "Direct"];
    let delivery_selected = if ed.delivery == McpDelivery::Codemode {
        0
    } else {
        1
    };
    let delivery = if ed.busy {
        forms::segmented_disabled(&delivery_labels, Some(delivery_selected), "Delivery", k)
    } else {
        forms::segmented(
            &delivery_labels,
            None,
            Some(delivery_selected),
            "Delivery",
            |st: &mut AppState, index, _| {
                st.settings_mcp_editor_set_delivery(if index == 1 {
                    McpDelivery::Direct
                } else {
                    McpDelivery::Codemode
                })
            },
            k,
        )
    }
    .key("mcp-server-delivery");
    body = body.child(
        super::field("Delivery", delivery).child(
            text("Code mode pools this server in Patterm with per-tool permissions for Antigravity, Codex, and Claude. Use Direct for local servers that depend on the agent's working directory.")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        ),
    );

    body = body.child(
        checkbox_disabled(
            ed.enabled,
            "Enabled",
            ed.busy,
            |st: &mut AppState| st.settings_mcp_editor_toggle_enabled(),
            k,
        )
        .key("mcp-enabled"),
    );

    body = body.children(error_line(&ed.error));
    body
}

#[derive(Clone, Copy)]
enum RowKind {
    Headers,
    Env,
}

impl RowKind {
    fn rows<'a>(&self, ed: &'a McpEditor) -> &'a [KeyValueField] {
        match self {
            Self::Headers => &ed.headers,
            Self::Env => &ed.env,
        }
    }

    fn rows_mut<'a>(&self, ed: &'a mut McpEditor) -> &'a mut Vec<KeyValueField> {
        match self {
            Self::Headers => &mut ed.headers,
            Self::Env => &mut ed.env,
        }
    }

    fn mut_row<'a>(&self, ed: &'a mut McpEditor, index: usize) -> &'a mut KeyValueField {
        &mut self.rows_mut(ed)[index]
    }

    fn add(&self, st: &mut AppState) {
        match self {
            Self::Headers => st.settings_mcp_editor_add_header(),
            Self::Env => st.settings_mcp_editor_add_env(),
        }
    }

    fn remove(&self, st: &mut AppState, index: usize) {
        match self {
            Self::Headers => st.settings_mcp_editor_remove_header(index),
            Self::Env => st.settings_mcp_editor_remove_env(index),
        }
    }

    fn slug(&self) -> &'static str {
        match self {
            Self::Headers => "header",
            Self::Env => "env",
        }
    }

    fn key<'a>(&self, row: &'a KeyValueField) -> &'a rune::TextEdit {
        &row.key
    }

    fn value<'a>(&self, row: &'a KeyValueField) -> &'a rune::TextEdit {
        &row.value
    }

    fn set_key<'a>(&self, ed: &'a mut McpEditor, index: usize) -> &'a mut rune::TextEdit {
        &mut self.mut_row(ed, index).key
    }

    fn set_value<'a>(&self, ed: &'a mut McpEditor, index: usize) -> &'a mut rune::TextEdit {
        &mut self.mut_row(ed, index).value
    }
}

fn key_value_editor(
    ed: &McpEditor,
    kind: RowKind,
    label: &str,
    key_placeholder: &str,
    value_placeholder: &str,
    add_label: &str,
    mobile: bool,
    k: &Kit,
) -> El {
    let c = ds::c();
    let rows = kind.rows(ed);
    let mut editor = col().w_full().min_w(0.0).gap(8.0).child(
        text(label.to_owned())
            .font(ty::caption())
            .color(c.text_muted)
            .single_line(),
    );
    let mut row_elements = col().w_full().gap(8.0);
    for index in 0..rows.len() {
        let row_state = &rows[index];
        let key_edit = kind.key(row_state);
        let value_edit = kind.value(row_state);
        let key_input = TextInput::new(key_edit)
            .placeholder(key_placeholder)
            .label(format!("{label} {} name", index + 1))
            .width(Some(if mobile { 96.0 } else { 140.0 }))
            .height(32.0)
            .text_style(ty::mono_xs())
            .disabled(ed.busy)
            .on_edit(move |st: &mut AppState| {
                let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
                kind.set_key(ed, index)
            })
            .build(k)
            .key(format!("mcp-{}-key-{}", kind.slug(), index + 1));
        let value_input = TextInput::new(value_edit)
            .placeholder(value_placeholder)
            .label(format!("{label} {} value", index + 1))
            .width(None)
            .height(32.0)
            .text_style(ty::mono_xs())
            .disabled(ed.busy)
            .on_edit(move |st: &mut AppState| {
                let ed = st.settings.mcp.editor.as_mut().expect("mcp editor");
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
                kind.set_value(ed, index)
            })
            .build(k)
            .key(format!("mcp-{}-value-{}", kind.slug(), index + 1));
        let remove = components::icon_button(
            format!("mcp-{}-remove-{}", kind.slug(), index + 1),
            &icons::CLOSE,
            format!("Remove {} {}", label.to_lowercase(), index + 1),
            32.0,
            move |st: &mut AppState| kind.remove(st, index),
        );
        row_elements = row_elements.child(
            row()
                .key(format!("mcp-{}-row-{}", kind.slug(), index + 1))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(key_input)
                .child(col().grow(1.0).min_w(0.0).child(value_input))
                .child(remove),
        );
    }
    if !rows.is_empty() {
        editor = editor.child(row_elements);
    }
    editor = editor.child(
        forms::compact_outline_button(add_label, ed.busy, move |st: &mut AppState| kind.add(st), k)
            .key(format!("mcp-add-{}", kind.slug())),
    );
    editor
}

fn destination_review_panel(ed: &McpEditor, k: &Kit) -> Option<El> {
    let review = ed.destination_review.as_ref()?;
    let c = ds::c();
    Some(
        col()
            .key("mcp-destination-review")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .padding(12.0)
            .radius(r::MD)
            .border(1.0, c.warning.alpha(0.35))
            .fill(c.warning.alpha(0.08))
            .role("alert")
            .child(
                text("Destination changed")
                    .font(ty::tool_row_medium())
                    .color(c.warning)
                    .single_line(),
            )
            .child(
                text("This server's saved credentials were for the old destination. Confirm before sending them to the new destination.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            )
            .child(
                text(format!("Saved for the old destination: {}", review.old))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            )
            .child(
                text(format!("This save includes: {}", review.current))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .flex_wrap()
                    .center_y()
                    .child(
                        forms::compact_outline_button(
                            "Back",
                            false,
                            |st: &mut AppState| st.settings_mcp_editor_cancel_destination_review(),
                            k,
                        )
                        .key("mcp-destination-back"),
                    )
                    .child(
                        forms::compact_outline_button(
                            "Remove credentials and save",
                            false,
                            |st: &mut AppState| st.settings_mcp_editor_resolve_destination(true),
                            k,
                        )
                        .key("mcp-destination-remove"),
                    )
                    .child(
                        forms::compact_primary_button(
                            "Keep credentials and save",
                            false,
                            |st: &mut AppState| st.settings_mcp_editor_resolve_destination(false),
                            k,
                        )
                        .key("mcp-destination-keep"),
                    ),
            ),
    )
}

fn policy_wire(policy: McpToolPolicy) -> &'static str {
    match policy {
        McpToolPolicy::Allow => "allow",
        McpToolPolicy::Ask => "ask",
        McpToolPolicy::Deny => "deny",
    }
}

fn tool_annotation(tool: &McpToolPermission) -> (&'static str, Color) {
    let c = ds::c();
    if tool
        .annotations
        .as_ref()
        .and_then(|hints| hints.destructive_hint)
        == Some(true)
    {
        ("Destructive", c.danger)
    } else if tool
        .annotations
        .as_ref()
        .and_then(|hints| hints.read_only_hint)
        == Some(true)
    {
        ("Read-only", c.success)
    } else if tool
        .annotations
        .as_ref()
        .and_then(|hints| hints.read_only_hint)
        == Some(false)
    {
        ("Write", c.text_muted)
    } else {
        ("Unannotated", c.text_muted)
    }
}

fn permissions_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(perms) = s.settings.mcp.permissions.as_ref() else {
        return;
    };
    let c = ds::c();
    let mut picker_layer = Vec::new();
    let filter = TextInput::new(&perms.filter)
        .placeholder("Filter tools…")
        .label("Filter tools")
        .width(None)
        .height(32.0)
        .on_edit(|st: &mut AppState| {
            &mut st
                .settings
                .mcp
                .permissions
                .as_mut()
                .expect("mcp permissions")
                .filter
        })
        .build(k)
        .key("mcp-permissions-filter");
    let mut filter_row = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(col().grow(1.0).min_w(0.0).child(filter));
    if perms.server_key != "patterm" {
        filter_row = filter_row.child(
            forms::compact_outline_button(
                if perms.loading {
                    "Refreshing…"
                } else {
                    "Refresh tools"
                },
                perms.loading,
                |st: &mut AppState| st.mcp_refresh_permissions(),
                k,
            )
            .key("mcp-permissions-refresh"),
        );
    }
    let mut body = col()
        .key("mcp-permissions-editor")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(filter_row)
        .children(error_line(&perms.error));

    let query = perms.filter.text.trim().to_lowercase();
    let tools: Vec<&McpToolPermission> = perms
        .tools
        .iter()
        .filter(|tool| {
            query.is_empty()
                || tool.name.to_lowercase().contains(&query)
                || tool.description.to_lowercase().contains(&query)
        })
        .collect();
    if perms.loading && perms.tools.is_empty() {
        body = body.child(
            text("Loading tools…")
                .font(ty::caption())
                .color(c.text_muted)
                .w_full()
                .py(16.0)
                .center()
                .wrap(),
        );
    } else if tools.is_empty() {
        let message = if perms.tools.is_empty() {
            "No tools discovered yet."
        } else {
            "No matching tools."
        };
        body = body.child(
            text(message)
                .font(ty::caption())
                .color(c.text_muted)
                .w_full()
                .py(16.0)
                .center()
                .wrap(),
        );
    } else {
        let mut list = col()
            .w_full()
            .min_w(0.0)
            .gap(0.0)
            .radius(r::MD)
            .border(1.0, c.border_shell);
        let count = tools.len();
        for (index, tool) in tools.iter().enumerate() {
            let saving = perms.saving.as_deref() == Some(tool.name.as_str());
            let (annotation, annotation_color) = tool_annotation(tool);
            let current = tool.override_policy.map(policy_wire).unwrap_or("default");
            let options = [
                SelectOption::new(
                    "default",
                    format!("Default ({})", policy_wire(tool.default_policy)),
                ),
                SelectOption::new("allow", "Always allow"),
                SelectOption::new("ask", "Ask"),
                SelectOption::new("deny", "Deny"),
            ];
            let select_key = format!("mcp-permission-policy-{}", tool.name);
            let access_name = tool.name.clone();
            let choose_name = tool.name.clone();
            let fallback = rune_kit::SelectState::default();
            let state_ref = perms.selects.get(&tool.name).unwrap_or(&fallback);
            let choose = move |st: &mut AppState, value: &str, _: &mut Tx| {
                st.mcp_set_tool_policy(&choose_name, value)
            };
            let select = if mobile {
                components::inline_select_mobile(
                    select_key,
                    state_ref,
                    &options,
                    move |st: &mut AppState| {
                        st.settings
                            .mcp
                            .permissions
                            .as_mut()
                            .expect("mcp permissions")
                            .selects
                            .entry(access_name.clone())
                            .or_default()
                    },
                    Some(current),
                    format!("Permission for {}", tool.name),
                    Placement::BottomEnd,
                    choose,
                    k,
                    &mut picker_layer,
                    s.sheet_bottom_inset(),
                )
            } else {
                components::inline_select(
                    select_key,
                    state_ref,
                    &options,
                    move |st: &mut AppState| {
                        st.settings
                            .mcp
                            .permissions
                            .as_mut()
                            .expect("mcp permissions")
                            .selects
                            .entry(access_name.clone())
                            .or_default()
                    },
                    Some(current),
                    format!("Permission for {}", tool.name),
                    Placement::BottomEnd,
                    choose,
                    k,
                    &mut picker_layer,
                )
            };
            let left = col().grow(1.0).min_w(0.0).gap(4.0).child(
                row()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        text(tool.name.clone())
                            .font(ty::mono_sm())
                            .color(c.primary)
                            .single_line(),
                    )
                    .child(
                        text(annotation)
                            .font(ty::meta_11())
                            .color(annotation_color)
                            .px(6.0)
                            .py(2.0)
                            .radius(r::SM)
                            .fill(Color::WHITE.alpha(0.06))
                            .single_line(),
                    ),
            );
            let left = if tool.description.is_empty() {
                left
            } else {
                left.child(
                    text(tool.description.clone())
                        .font(ty::caption())
                        .color(c.text_muted)
                        .wrap(),
                )
            };
            let mut entry = row()
                .key(format!("mcp-permission-{}", tool.name))
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .items_start()
                .px(12.0)
                .py(10.0)
                .child(left)
                .child(col().shrink_by(0.0).child(select));
            if saving {
                entry = entry.opacity(0.55);
            }
            list = list.child(entry);
            if index + 1 < count {
                list = list.child(el().w_full().h(1.0).fill(c.border_shell));
            }
        }
        body = body.child(list);
    }

    let width = if mobile { 356.0 } else { 640.0 };
    components::modal_dialog(
        "mcp-permissions-dialog",
        format!("{} tool permissions", perms.server_name),
        Some(
            "Control how code-mode scripts may call each tool. Rules apply across all projects and harnesses."
                .into(),
        ),
        true,
        width,
        body,
        None,
        |st: &mut AppState| st.mcp_close_permissions(),
        k,
        layer,
    );
    layer.extend(picker_layer);
}
