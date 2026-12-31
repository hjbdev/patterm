//! Sandboxed HTML figures (`html_render`) and MCP Apps in transcripts: token
//! splitting, inline Web/Desktop/Android rendering, Source inspector,
//! fullscreen overlay, and host-confirmed answers/messages.

use std::borrow::Cow;
use std::collections::HashSet;

use patterm_protocol::figures::{McpAppCsp, StoredMcpAppFigure};
use rune::{Cx, El, TextStyle, col, row, text};
use serde_json::Value;

use crate::components::forms;
use crate::ds;
use crate::ds::r;
use crate::state::AppState;
use crate::state::figures::{
    FigureAnswerConfirmation, FigureDef, HtmlFigureCardData, HtmlOverlayKind, McpAppCardData,
    valid_figure_id,
};
use crate::state::types::ChatRow;

/// Shown in place of `[patterm_figure:<id>]` for retired native PsychoScript
/// figures from earlier conversations.
pub(crate) const RETIRED_NATIVE_FIGURE_NOTE: &str = "This older native figure is no longer shown.";
const HISTORY_FIGURE_NOTE: &str = "There was a figure here.";

/// One piece of an assistant reply split at standalone `[patterm_figure:id]` lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReplyFigurePart {
    Text(String),
    Figure { id: String },
}

/// Splits an assistant reply on lines that contain only `[patterm_figure:id]`,
/// matching Patterm's transcript token placement rules.
pub(crate) fn split_figure_tokens(source: &str) -> Vec<ReplyFigurePart> {
    let mut parts = Vec::new();
    let mut buffer: Vec<&str> = Vec::new();
    let flush = |buffer: &mut Vec<&str>, parts: &mut Vec<ReplyFigurePart>| {
        if buffer.is_empty() {
            return;
        }
        let text = buffer.join("\n");
        buffer.clear();
        if !text.trim().is_empty() {
            parts.push(ReplyFigurePart::Text(text));
        }
    };
    let mut in_fence = false;
    for line in source.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            buffer.push(line);
            continue;
        }
        if !in_fence
            && let Some(id) = trimmed
                .strip_prefix("[patterm_figure:")
                .and_then(|rest| rest.strip_suffix(']'))
                .filter(|id| valid_figure_id(id))
        {
            flush(&mut buffer, &mut parts);
            parts.push(ReplyFigurePart::Figure { id: id.to_owned() });
            continue;
        }
        buffer.push(line);
    }
    flush(&mut buffer, &mut parts);
    parts
}

/// Replaces standalone figure tokens with a muted note in read-only history
/// previews where tool rows are not loaded.
pub(crate) fn with_figure_notes(rows: &[ChatRow]) -> Vec<Cow<'_, ChatRow>> {
    rows.iter()
        .map(|row| {
            if !row.text.contains("[patterm_figure:") {
                return Cow::Borrowed(row);
            }
            let mut row = row.clone();
            row.text = split_figure_tokens(&row.text)
                .into_iter()
                .map(|part| match part {
                    ReplyFigurePart::Text(text) => text,
                    ReplyFigurePart::Figure { .. } => format!("\n\n*{HISTORY_FIGURE_NOTE}*\n\n"),
                })
                .collect();
            Cow::Owned(row)
        })
        .collect()
}

/// Stable slot/card key for an MCP App figure ID. Both the automatic card and
/// the first explicit `[patterm_figure:<id>]` placement use occurrence `0` so
/// the mounted view preserves unsaved user state when a reply places it.
pub(crate) fn mcp_app_slot_key(key_prefix: &str, figure_id: &str, occurrence: usize) -> String {
    if occurrence == 0 {
        format!("{key_prefix}mcp-app-{figure_id}")
    } else {
        format!("{key_prefix}mcp-app-{figure_id}-{occurrence}")
    }
}

/// Stable slot/card key for an `html_render` figure ID.
pub(crate) fn html_figure_slot_key(key_prefix: &str, figure_id: &str, occurrence: usize) -> String {
    format!("{key_prefix}figure-{figure_id}-{occurrence}")
}

/// One transcript figure reference: an HTML figure, an MCP App, a retired
/// native figure note, or the muted missing-page text.
#[allow(clippy::too_many_arguments)]
pub(crate) fn figure_ref(
    s: &AppState,
    _cx: &Cx<AppState>,
    _mobile: bool,
    def: Option<&FigureDef>,
    figure_id: &str,
    key_prefix: &str,
    expanded: &HashSet<String>,
    on_toggle: fn(&mut AppState, &str),
    _index: usize,
    occurrence: usize,
    token: &str,
) -> El {
    let c = ds::c();
    let Some(def) = def else {
        let key = html_figure_slot_key(key_prefix, figure_id, occurrence);
        let note = if s.retired_native_figure_ids().any(|id| id == figure_id) {
            text(RETIRED_NATIVE_FIGURE_NOTE)
        } else {
            text(token.to_owned()).help(format!("No figure named {figure_id} in this conversation"))
        };
        return col()
            .w_full()
            .min_w(0.0)
            .py(2.0)
            .child(note.key(key).font(crate::ds::ty::caption()).color(c.text_muted).wrap());
    };
    match def {
        FigureDef::McpApp { sha256 } => {
            let app_key = mcp_app_slot_key(key_prefix, figure_id, occurrence);
            mcp_app_card(s, sha256, &app_key, expanded, on_toggle)
        }
        FigureDef::Html { sha256 } => {
            let html_key = html_figure_slot_key(key_prefix, figure_id, occurrence);
            html_figure_card(s, sha256, &html_key, expanded, on_toggle)
        }
    }
}

/// Automatically renders an MCP App figure card below a tool group when the
/// assistant did not place `[patterm_figure:<id>]` manually in its reply.
pub(crate) fn mcp_app_auto_card(
    s: &AppState,
    sha256: &str,
    figure_id: &str,
    key_prefix: &str,
    expanded: &HashSet<String>,
    on_toggle: fn(&mut AppState, &str),
) -> El {
    let key = mcp_app_slot_key(key_prefix, figure_id, 0);
    mcp_app_card(s, sha256, &key, expanded, on_toggle)
}

fn error_card(key: String, message: &str) -> El {
    let c = ds::c();
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(10.0)
        .fill(c.danger.alpha(0.10))
        .border(1.0, c.danger.alpha(0.40))
        .child(
            text("This figure stopped")
                .font(crate::ds::ty::tool_row_medium())
                .color(c.danger),
        )
        .child(
            text(message.to_owned())
                .font(crate::ds::ty::mono_xs())
                .color(c.text_soft)
                .wrap_anywhere()
                .selectable(true),
        )
}

fn html_figure_card(
    s: &AppState,
    sha256: &str,
    key: &str,
    expanded: &HashSet<String>,
    on_toggle: fn(&mut AppState, &str),
) -> El {
    let c = ds::c();
    let k = ds::patterm_kit();
    let source_key = format!("{key}:source");
    let source_open = expanded.contains(&source_key);

    match s.html_figure_card(sha256) {
        HtmlFigureCardData::Loading => col().key(key.to_owned()).w_full().min_w(0.0).py(4.0).child(
            row()
                .key(format!("{key}:loading"))
                .w_full()
                .min_w(0.0)
                .padding(12.0)
                .radius(10.0)
                .fill(c.composer_bg)
                .border(1.0, c.border_subtle)
                .child(text("Loading figure…").font(crate::ds::ty::caption()).color(c.text_muted)),
        ),
        HtmlFigureCardData::Error(message) => col()
            .key(key.to_owned())
            .w_full()
            .min_w(0.0)
            .py(4.0)
            .child(error_card(format!("{key}:error"), &message)),
        HtmlFigureCardData::Ready(doc) => {
            let open_url = s.html_figure_open_url(&doc.sha256);
            let confirmation = s.mcp_app_message_confirmation(key);
            let is_fullscreen = s.mcp_app_is_fullscreen(key);
            let meta_label = doc
                .template
                .as_ref()
                .map(|t| format!("{} v{}", t.name, t.version))
                .unwrap_or_else(|| "HTML".to_owned());

            let mut header = row()
                .key(format!("{key}:header"))
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(doc.title.clone())
                        .key(format!("{key}:title"))
                        .font(TextStyle::new(13.0, 500.0).lh(18.0))
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(meta_label)
                        .font(crate::ds::ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                );

            let inline_capable = cfg!(target_arch = "wasm32")
                || cfg!(target_os = "android")
                || crate::mcp_app_desktop::is_available();
            if inline_capable {
                let fs_key = key.to_owned();
                let fs_label = if is_fullscreen { "Inline" } else { "Expand" };
                header = header.child(header_action_button(
                    format!("{key}:fullscreen-toggle"),
                    fs_label,
                    move |st: &mut AppState, _: &mut rune::Tx| {
                        let next = !st.mcp_app_is_fullscreen(&fs_key);
                        st.mcp_app_set_fullscreen(&fs_key, next);
                    },
                ));
            }

            {
                let url = open_url.clone();
                let open_label = if cfg!(target_arch = "wasm32") {
                    "New tab"
                } else {
                    "Open"
                };
                header = header.child(header_action_button(
                    format!("{key}:open-tab"),
                    open_label,
                    move |_: &mut AppState, tx: &mut rune::Tx| {
                        let _ = tx.open_url_then(&url, |_: &mut AppState, _, _| {});
                    },
                ));
            }

            {
                let toggle_key = source_key.clone();
                let label = if source_open { "Figure" } else { "Source" };
                header = header.child(header_action_button(
                    format!("{key}:source-toggle"),
                    label,
                    move |st: &mut AppState, _: &mut rune::Tx| {
                        on_toggle(st, &toggle_key);
                    },
                ));
            }

            let mut card =
                col().key(key.to_owned()).w_full().min_w(0.0).gap(6.0).py(4.0).child(header);

            let height = s.html_figure_height(key, doc.height);
            let overlay = HtmlOverlayKind::HtmlFigure(doc.clone());
            if source_open {
                card = card.child(source_inspector(
                    format!("{key}:source-view"),
                    doc.source_html.clone(),
                ));
            } else if cfg!(target_arch = "wasm32") || cfg!(target_os = "android") {
                let slot_key = key.to_owned();
                let overlay_for_layout = overlay.clone();
                card = card.child(
                    col()
                        .key(format!("{key}:web-slot"))
                        .w_full()
                        .min_w(0.0)
                        .h(height)
                        .radius(r::MD)
                        .fill(c.composer_bg)
                        .border(1.0, c.border_subtle)
                        .padding(12.0)
                        .on_drawn_layout_tx(move |st: &mut AppState, rect, tx| {
                            st.mcp_app_register_slot(
                                slot_key.clone(),
                                overlay_for_layout.clone(),
                                rect,
                            );
                            tx.live_only();
                        })
                        .child(
                            text(format!("{} · Sandboxed HTML", doc.title))
                                .font(crate::ds::ty::caption())
                                .color(c.text_muted)
                                .wrap(),
                        ),
                );
            } else if crate::mcp_app_desktop::is_available() {
                if is_fullscreen {
                    card = card.child(fullscreen_placeholder(key, height, 1.0));
                } else {
                    card = card.child(desktop_mcp_app_canvas(
                        key,
                        &overlay,
                        "Sandboxed HTML",
                        Some(height),
                        1.0,
                    ));
                }
            } else {
                let url = open_url.clone();
                card = card.child(
                    row()
                        .key(format!("{key}:native-fallback"))
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .padding(12.0)
                        .radius(r::MD)
                        .fill(c.composer_bg)
                        .border(1.0, c.border_subtle)
                        .center_y()
                        .child(
                            text("Sandboxed HTML · Browser engine not installed")
                                .font(crate::ds::ty::caption())
                                .color(c.text_muted)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            forms::xs_primary_button(
                                "Open figure",
                                false,
                                move |_: &mut AppState| {},
                                k,
                            )
                            .key(format!("{key}:native-open-btn"))
                            .on_press(
                                move |_: &mut AppState, tx: &mut rune::Tx| {
                                    let _ = tx.open_url_then(&url, |_: &mut AppState, _, _| {});
                                },
                            ),
                        ),
                );
            }

            if let Some(confirmation) = confirmation {
                card = card.child(mcp_app_message_confirmation_bar(
                    format!("{key}:msg-confirm"),
                    &doc.title,
                    confirmation,
                ));
            }
            card
        }
    }
}

fn mcp_app_card(
    s: &AppState,
    sha256: &str,
    key: &str,
    expanded: &HashSet<String>,
    on_toggle: fn(&mut AppState, &str),
) -> El {
    let c = ds::c();
    let k = ds::patterm_kit();
    let source_key = format!("{key}:source");
    let source_open = expanded.contains(&source_key);

    match s.mcp_app_card(sha256) {
        McpAppCardData::Loading => col().key(key.to_owned()).w_full().min_w(0.0).py(4.0).child(
            row()
                .key(format!("{key}:loading"))
                .w_full()
                .min_w(0.0)
                .padding(12.0)
                .radius(10.0)
                .fill(c.composer_bg)
                .border(1.0, c.border_subtle)
                .child(text("Loading MCP App…").font(crate::ds::ty::caption()).color(c.text_muted)),
        ),
        McpAppCardData::Error(message) => col()
            .key(key.to_owned())
            .w_full()
            .min_w(0.0)
            .py(4.0)
            .child(error_card(format!("{key}:error"), &message)),
        McpAppCardData::Ready(figure) => {
            let open_url = s.mcp_app_open_url(&figure.sha256);
            let csp_label = mcp_app_csp_summary(&figure.csp);
            let confirmation = s.mcp_app_message_confirmation(key);
            let is_fullscreen = s.mcp_app_is_fullscreen(key);

            let mut header = row()
                .key(format!("{key}:header"))
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(figure.title.clone())
                        .key(format!("{key}:title"))
                        .font(TextStyle::new(13.0, 500.0).lh(18.0))
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(format!("MCP App · {}", figure.server_name))
                        .font(crate::ds::ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                );

            let inline_capable = cfg!(target_arch = "wasm32")
                || cfg!(target_os = "android")
                || crate::mcp_app_desktop::is_available();
            if inline_capable {
                let fs_key = key.to_owned();
                let fs_label = if is_fullscreen { "Inline" } else { "Expand" };
                header = header.child(header_action_button(
                    format!("{key}:fullscreen-toggle"),
                    fs_label,
                    move |st: &mut AppState, _: &mut rune::Tx| {
                        let next = !st.mcp_app_is_fullscreen(&fs_key);
                        st.mcp_app_set_fullscreen(&fs_key, next);
                    },
                ));
            }

            {
                let url = open_url.clone();
                let open_label = if cfg!(target_arch = "wasm32") {
                    "New tab"
                } else {
                    "Open app"
                };
                header = header.child(header_action_button(
                    format!("{key}:open-tab"),
                    open_label,
                    move |_: &mut AppState, tx: &mut rune::Tx| {
                        let _ = tx.open_url_then(&url, |_: &mut AppState, _, _| {});
                    },
                ));
            }

            {
                let toggle_key = source_key.clone();
                let label = if source_open { "App" } else { "Source" };
                header = header.child(header_action_button(
                    format!("{key}:source-toggle"),
                    label,
                    move |st: &mut AppState, _: &mut rune::Tx| {
                        on_toggle(st, &toggle_key);
                    },
                ));
            }

            let mut card =
                col().key(key.to_owned()).w_full().min_w(0.0).gap(6.0).py(4.0).child(header);

            let overlay = HtmlOverlayKind::McpApp(figure.clone());
            if source_open {
                let source_text = format!(
                    "Resource: {}\nServer: {} · Tool: {}\nIsolation: {csp_label}\nTool input:\n{}\n\n{}",
                    figure.resource_uri,
                    figure.server_name,
                    figure.tool_name,
                    serde_json::to_string_pretty(&figure.tool_input)
                        .unwrap_or_else(|_| figure.tool_input.to_string()),
                    figure.html,
                );
                card = card.child(source_inspector(format!("{key}:source-view"), source_text));
            } else if cfg!(target_arch = "wasm32") || cfg!(target_os = "android") {
                let slot_key = key.to_owned();
                let overlay_for_layout = overlay.clone();
                let height = s.mcp_app_height(key);
                let border = if figure.prefers_border == Some(false) {
                    0.0
                } else {
                    1.0
                };
                card = card.child(
                    col()
                        .key(format!("{key}:web-slot"))
                        .w_full()
                        .min_w(0.0)
                        .h(height)
                        .radius(r::MD)
                        .fill(c.composer_bg)
                        .border(border, c.border_subtle)
                        .padding(12.0)
                        .on_drawn_layout_tx(move |st: &mut AppState, rect, tx| {
                            st.mcp_app_register_slot(
                                slot_key.clone(),
                                overlay_for_layout.clone(),
                                rect,
                            );
                            tx.live_only();
                        })
                        .child(
                            text(format!("{} · {csp_label}", figure.title))
                                .font(crate::ds::ty::caption())
                                .color(c.text_muted)
                                .wrap(),
                        ),
                );
            } else if crate::mcp_app_desktop::is_available() {
                let height = s.mcp_app_height(key);
                let border = if figure.prefers_border == Some(false) {
                    0.0
                } else {
                    1.0
                };
                if is_fullscreen {
                    card = card.child(fullscreen_placeholder(key, height, border));
                } else {
                    card = card.child(desktop_mcp_app_canvas(
                        key,
                        &overlay,
                        &csp_label,
                        Some(height),
                        border,
                    ));
                }
            } else {
                let preview = mcp_app_fallback_preview(&figure);
                let url = open_url.clone();
                let mut body = col()
                    .key(format!("{key}:native-summary"))
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .padding(12.0)
                    .radius(r::MD)
                    .fill(c.composer_bg)
                    .border(1.0, c.border_subtle)
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(csp_label)
                                    .font(crate::ds::ty::caption())
                                    .color(c.text_muted)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate(),
                            )
                            .child(
                                forms::xs_primary_button(
                                    "Open interactive app",
                                    false,
                                    move |_: &mut AppState| {},
                                    k,
                                )
                                .key(format!("{key}:native-open-btn"))
                                .on_press(
                                    move |_: &mut AppState, tx: &mut rune::Tx| {
                                        let _ = tx.open_url_then(&url, |_: &mut AppState, _, _| {});
                                    },
                                ),
                            ),
                    );
                if let Some(summary) = preview {
                    body = body.child(
                        text(summary)
                            .font(crate::ds::ty::mono_xs())
                            .color(c.text_soft)
                            .wrap_anywhere()
                            .selectable(true),
                    );
                }
                card = card.child(body);
            }

            if let Some(confirmation) = confirmation {
                card = card.child(mcp_app_message_confirmation_bar(
                    format!("{key}:msg-confirm"),
                    &figure.server_name,
                    confirmation,
                ));
            }
            card
        }
    }
}

fn header_action_button(
    key: String,
    label: &str,
    on_press: impl Fn(&mut AppState, &mut rune::Tx) + 'static,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .px(6.0)
        .py(2.0)
        .radius(r::SM)
        .center_y()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(on_press)
        .child(
            text(label.to_owned())
                .font(crate::ds::ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
}

fn source_inspector(key: String, source_text: String) -> El {
    let c = ds::c();
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .max_h(320.0)
        .padding(10.0)
        .radius(r::MD)
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .scroll(rune::ScrollSpec::default())
        .child(
            text(source_text)
                .font(crate::ds::ty::mono_xs())
                .color(c.text_muted)
                .wrap_anywhere()
                .selectable(true),
        )
}

fn fullscreen_placeholder(key: &str, height: f32, border: f32) -> El {
    let c = ds::c();
    col()
        .key(format!("{key}:desktop-fullscreen-placeholder"))
        .w_full()
        .min_w(0.0)
        .h(height)
        .radius(r::MD)
        .fill(c.composer_bg)
        .border(border, c.border_subtle)
        .padding(12.0)
        .center()
        .child(
            text("Expanded to fullscreen")
                .font(crate::ds::ty::caption())
                .color(c.text_muted),
        )
}

fn mcp_app_message_confirmation_bar(
    key: String,
    source_name: &str,
    confirmation: FigureAnswerConfirmation,
) -> El {
    let c = ds::c();
    let k = ds::patterm_kit();
    let token = confirmation.token;
    col()
        .key(key.clone())
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(10.0)
        .radius(r::MD)
        .fill(c.composer_bg)
        .border(1.0, c.border_strong)
        .child(
            text(format!("Send this message from {source_name} to the agent?"))
                .font(crate::ds::ty::tool_row_medium())
                .color(c.primary),
        )
        .child(
            text(confirmation.text)
                .key(format!("{key}:text"))
                .font(crate::ds::ty::body())
                .color(c.primary)
                .wrap_anywhere()
                .selectable(true),
        )
        .child(
            text("This sends the exact message above as you.")
                .font(crate::ds::ty::caption())
                .color(c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    forms::xs_secondary_button(
                        "Cancel",
                        false,
                        move |st: &mut AppState| {
                            st.mcp_app_cancel_message(token);
                        },
                        k,
                    )
                    .key(format!("{key}:cancel")),
                )
                .child(
                    forms::xs_primary_button(
                        "Send message",
                        false,
                        move |st: &mut AppState| {
                            st.mcp_app_confirm_message(token);
                        },
                        k,
                    )
                    .key(format!("{key}:send")),
                ),
        )
}

/// Desktop inline CEF OSR pixel canvas inside Rune (`el().pixels_fit`).
fn desktop_mcp_app_canvas(
    key: &str,
    overlay: &HtmlOverlayKind,
    csp_label: &str,
    fixed_height: Option<f32>,
    border: f32,
) -> El {
    let c = ds::c();
    let slot_key_layout = key.to_owned();
    let overlay_for_layout = overlay.clone();

    let mut stage = rune::el()
        .key(format!("{key}:desktop-osr"))
        .w_full()
        .min_w(0.0)
        .radius(if fixed_height.is_some() { r::MD } else { 0.0 })
        .fill(c.composer_bg)
        .border(border, c.border_subtle)
        .focusable(true)
        .focus_on_press()
        .on_drawn_layout_tx(move |st: &mut AppState, rect, tx| {
            st.mcp_app_register_slot(slot_key_layout.clone(), overlay_for_layout.clone(), rect);
            tx.live_only();
        });

    if let Some(h) = fixed_height {
        stage = stage.h(h);
    } else {
        stage = stage.grow(1.0).min_h(0.0);
    }

    if let Some((pixels, [fw, fh])) = crate::mcp_app_desktop::slot_frame(key) {
        let drag_key = key.to_owned();
        let move_key = key.to_owned();
        let wheel_key = key.to_owned();
        let key_slot = key.to_owned();
        stage = stage
            .role("img")
            .label(overlay.title().to_owned())
            .pixels_fit(&pixels, rune::SurfaceFit::Fill)
            .on_drag(move |_: &mut AppState, drag: &mut rune::Drag, tx: &mut rune::Tx| {
                let (x, y) = map_osr_point(drag.x, drag.y, drag.w, drag.h, fw, fh);
                let clicks = drag.clicks.clamp(1, 3) as i32;
                match drag.phase {
                    rune::Phase::Down => {
                        crate::mcp_app_desktop::send_focus(&drag_key, true);
                        crate::mcp_app_desktop::send_mouse_button(
                            &drag_key,
                            x,
                            y,
                            patterm_protocol::figures::McpAppMouseButton::Left,
                            false,
                            clicks,
                            0,
                        );
                    }
                    rune::Phase::Move => {
                        crate::mcp_app_desktop::send_mouse_move(&drag_key, x, y, false, 16);
                        tx.instant();
                    }
                    rune::Phase::Up => {
                        crate::mcp_app_desktop::send_mouse_button(
                            &drag_key,
                            x,
                            y,
                            patterm_protocol::figures::McpAppMouseButton::Left,
                            true,
                            clicks,
                            0,
                        );
                    }
                }
            })
            .on_pointer_move_local(
                move |_: &mut AppState, ev: rune::PointerEvent, _: &mut rune::Tx| {
                    if !ev.pressing && !ev.touch() {
                        let (x, y) = map_osr_point(ev.x, ev.y, ev.w, ev.h, fw, fh);
                        crate::mcp_app_desktop::send_mouse_move(&move_key, x, y, false, 0);
                    }
                },
            )
            .on_wheel(move |st: &mut AppState, ev: rune::WheelEvent, _: &mut rune::Tx| {
                let (x, y) = match st.mcp_app_slot_rect(&wheel_key) {
                    Some([_, _, sw, sh]) => map_osr_point(ev.x, ev.y, sw, sh, fw, fh),
                    None => (ev.x.round().max(0.0) as i32, ev.y.round().max(0.0) as i32),
                };
                let dx = ev.dx.round().clamp(-2000.0, 2000.0) as i32;
                let dy = ev.dy.round().clamp(-2000.0, 2000.0) as i32;
                crate::mcp_app_desktop::send_wheel(
                    &wheel_key,
                    x,
                    y,
                    dx,
                    dy,
                    cef_modifiers(&ev.mods),
                );
                true
            })
            .on_key(move |_: &mut AppState, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                forward_osr_key(&key_slot, ev)
            });
    } else if let Some(err) = crate::mcp_app_desktop::slot_error(key) {
        stage = stage.padding(12.0).child(
            text(format!("Browser engine error: {err}"))
                .font(crate::ds::ty::caption())
                .color(c.danger)
                .wrap(),
        );
    } else {
        stage = stage.padding(12.0).child(
            text(format!("Starting sandboxed view… · {csp_label}"))
                .font(crate::ds::ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    stage
}

/// Full-window Rune overlay when a desktop CEF OSR figure/app enters fullscreen.
#[cfg_attr(any(target_arch = "wasm32", target_os = "android"), allow(dead_code))]
pub(crate) fn desktop_mcp_app_fullscreen_layer(
    s: &AppState,
    key: &str,
    overlay: &HtmlOverlayKind,
) -> El {
    let c = ds::c();
    let exit_key = key.to_owned();
    let csp_label = match overlay {
        HtmlOverlayKind::McpApp(fig) => mcp_app_csp_summary(&fig.csp),
        HtmlOverlayKind::HtmlFigure(_) => "Sandboxed HTML".to_owned(),
    };
    let subtitle = overlay.subtitle();
    let confirmation = s.mcp_app_message_confirmation(key);
    let mut layer = col()
        .key(format!("{key}:desktop-fullscreen"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(c.frame)
        .child(
            row()
                .w_full()
                .h(44.0)
                .px(16.0)
                .gap(10.0)
                .center_y()
                .fill(c.surface)
                .child(
                    text(overlay.title().to_owned())
                        .font(TextStyle::new(14.0, 560.0).lh(20.0))
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(format!("{subtitle} · {csp_label}"))
                        .font(crate::ds::ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(
                    row()
                        .key(format!("{key}:desktop-fs-exit"))
                        .role("button")
                        .label("Exit fullscreen")
                        .focusable(true)
                        .px(10.0)
                        .py(4.0)
                        .radius(r::SM)
                        .fill(c.composer_bg)
                        .border(1.0, c.border_strong)
                        .hover_fill(c.row_hover)
                        .on_press(move |st: &mut AppState, _: &mut rune::Tx| {
                            st.mcp_app_set_fullscreen(&exit_key, false);
                        })
                        .child(
                            text("Exit fullscreen")
                                .font(crate::ds::ty::caption())
                                .color(c.primary)
                                .single_line(),
                        ),
                ),
        )
        .child(rune::el().w_full().h(1.0).fill(c.border_subtle))
        .child(desktop_mcp_app_canvas(key, overlay, &csp_label, None, 0.0));
    if let Some(confirmation) = confirmation {
        layer = layer.child(col().w_full().padding(12.0).fill(c.surface).child(
            mcp_app_message_confirmation_bar(
                format!("{key}:fs-msg-confirm"),
                &subtitle,
                confirmation,
            ),
        ));
    }
    layer
}

fn map_osr_point(x: f32, y: f32, w: f32, h: f32, fw: u32, fh: u32) -> (i32, i32) {
    let px = if w > 0.0 {
        ((x / w).clamp(0.0, 1.0) * fw as f32).round() as i32
    } else {
        x.round() as i32
    };
    let py = if h > 0.0 {
        ((y / h).clamp(0.0, 1.0) * fh as f32).round() as i32
    } else {
        y.round() as i32
    };
    (px.max(0), py.max(0))
}

fn cef_modifiers(mods: &rune::Mods) -> u32 {
    (if mods.shift { 1 << 1 } else { 0 })
        | (if mods.ctrl { 1 << 2 } else { 0 })
        | (if mods.alt { 1 << 3 } else { 0 })
        | (if mods.logo { 1 << 7 } else { 0 })
}

fn forward_osr_key(slot_key: &str, ev: &rune::KeyEvent) -> bool {
    use patterm_protocol::figures::McpAppKeyKind;
    let mods = cef_modifiers(&ev.mods);
    let shortcut = ev.mods.ctrl || ev.mods.logo;
    match &ev.key {
        rune::Key::Text(t) if t.chars().count() > 1 => {
            crate::mcp_app_desktop::send_text(slot_key, t.clone());
            true
        }
        rune::Key::Text(t) => {
            let Some(ch) = t.chars().next() else {
                return false;
            };
            let vk = if ch == ' ' {
                32
            } else if ch.is_ascii_alphanumeric() {
                ch.to_ascii_uppercase() as i32
            } else {
                ch as i32
            };
            crate::mcp_app_desktop::send_key(slot_key, McpAppKeyKind::KeyDown, vk, None, mods);
            if !shortcut {
                crate::mcp_app_desktop::send_key(
                    slot_key,
                    McpAppKeyKind::Char,
                    ch as i32,
                    Some(ch),
                    mods,
                );
            }
            crate::mcp_app_desktop::send_key(slot_key, McpAppKeyKind::KeyUp, vk, None, mods);
            true
        }
        rune::Key::Enter => {
            crate::mcp_app_desktop::send_key(slot_key, McpAppKeyKind::KeyDown, 13, None, mods);
            crate::mcp_app_desktop::send_key(slot_key, McpAppKeyKind::Char, 13, Some('\r'), mods);
            crate::mcp_app_desktop::send_key(slot_key, McpAppKeyKind::KeyUp, 13, None, mods);
            true
        }
        rune::Key::Backspace => send_special_key(slot_key, 8, mods),
        rune::Key::Tab => send_special_key(slot_key, 9, mods),
        rune::Key::Escape => false,
        rune::Key::Left => send_special_key(slot_key, 37, mods),
        rune::Key::Up => send_special_key(slot_key, 38, mods),
        rune::Key::Right => send_special_key(slot_key, 39, mods),
        rune::Key::Down => send_special_key(slot_key, 40, mods),
        rune::Key::Home => send_special_key(slot_key, 36, mods),
        rune::Key::End => send_special_key(slot_key, 35, mods),
        rune::Key::PageUp => send_special_key(slot_key, 33, mods),
        rune::Key::PageDown => send_special_key(slot_key, 34, mods),
        rune::Key::Delete => send_special_key(slot_key, 46, mods),
        _ => false,
    }
}

fn send_special_key(slot_key: &str, vk: i32, mods: u32) -> bool {
    use patterm_protocol::figures::McpAppKeyKind;
    crate::mcp_app_desktop::send_key(slot_key, McpAppKeyKind::KeyDown, vk, None, mods);
    crate::mcp_app_desktop::send_key(slot_key, McpAppKeyKind::KeyUp, vk, None, mods);
    true
}

fn mcp_app_csp_summary(csp: &McpAppCsp) -> String {
    let mut parts = Vec::new();
    if !csp.connect_domains.is_empty() {
        parts.push(format!("connect: {}", csp.connect_domains.len()));
    }
    if !csp.resource_domains.is_empty() {
        parts.push(format!("assets: {}", csp.resource_domains.len()));
    }
    if !csp.frame_domains.is_empty() {
        parts.push(format!("frames: {}", csp.frame_domains.len()));
    }
    if parts.is_empty() {
        "Sandboxed HTML · No network access".to_owned()
    } else {
        format!("Sandboxed HTML · {}", parts.join(", "))
    }
}

fn mcp_app_fallback_preview(figure: &StoredMcpAppFigure) -> Option<String> {
    let mut lines = Vec::new();
    if let Some(content) = figure.tool_result.get("content").and_then(Value::as_array) {
        for block in content {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(Value::as_str)
                && !text.trim().is_empty()
            {
                lines.push(text.trim().to_owned());
            }
        }
    }
    if lines.is_empty()
        && let Some(structured) = figure.tool_result.get("structuredContent")
        && !structured.is_null()
        && let Ok(pretty) = serde_json::to_string_pretty(structured)
    {
        lines.push(pretty);
    }
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    let max_chars = 360;
    if joined.chars().count() > max_chars {
        let clipped: String = joined.chars().take(max_chars).collect();
        Some(format!("{clipped}…"))
    } else {
        Some(joined)
    }
}
