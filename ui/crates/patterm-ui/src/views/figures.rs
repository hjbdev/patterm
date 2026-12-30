//! Native Rune figure cards in transcripts and their split from reply Markdown.

use std::borrow::Cow;
use std::collections::HashSet;

use rune::{Cx, El, TextStyle, col, row, text};

use crate::components::forms;
use crate::ds::{self, r};
use crate::figure::valid_figure_id;
use crate::state::figures::{FigureAnswerConfirmation, FigureCardData, FigureDef, McpAppCardData};
use crate::state::{AppState, ChatRow};
use patterm_protocol::conversation::Role;
use patterm_protocol::figures::{McpAppCsp, StoredMcpAppFigure};
use serde_json::Value;

/// One reply part split at top-level `[patterm_figure:id]` lines.
pub(crate) enum ReplyFigurePart {
    Text(String),
    Figure { id: String },
}

/// Splits a reply's source around standalone `[patterm_figure:id]` lines,
/// leaving tokens in code fences as literal Markdown. An empty result means
/// the reply has no figure tokens and can use the plain Markdown cache.
pub(crate) fn split_figure_tokens(source: &str) -> Vec<ReplyFigurePart> {
    if !source.contains("[patterm_figure:") {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut fence: Option<(u8, usize)> = None;
    for raw_line in source.split_inclusive('\n') {
        let without_newline = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line = without_newline.strip_suffix('\r').unwrap_or(without_newline);
        let marker = fence_marker(line);
        let was_inside = fence.is_some();
        match (fence, marker) {
            (Some((ch, len)), Some((marker_ch, marker_len, info)))
                if ch == marker_ch && marker_len >= len && info.trim().is_empty() =>
            {
                fence = None;
            }
            (Some(_), _) => {}
            (None, Some((marker_ch, marker_len, _))) => fence = Some((marker_ch, marker_len)),
            (None, None) => {}
        }
        if !was_inside
            && fence.is_none()
            && marker.is_none()
            && let Some(id) = token_line(line)
        {
            if !current.trim().is_empty() {
                parts.push(ReplyFigurePart::Text(std::mem::take(&mut current)));
            } else {
                current.clear();
            }
            parts.push(ReplyFigurePart::Figure { id });
            continue;
        }
        current.push_str(raw_line);
    }
    if !current.trim().is_empty() || parts.is_empty() {
        parts.push(ReplyFigurePart::Text(current));
    }
    parts
}

fn token_line(line: &str) -> Option<String> {
    let inner = line.trim().strip_prefix("[patterm_figure:")?.strip_suffix(']')?;
    valid_figure_id(inner).then(|| inner.to_owned())
}

fn fence_marker(line: &str) -> Option<(u8, usize, &str)> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ch = *rest.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = rest.bytes().take_while(|byte| *byte == ch).count();
    let info = &rest[len..];
    (len >= 3 && !(ch == b'`' && info.contains('`'))).then_some((ch, len, info))
}

/// Stands where an HTML figure from before native figures was placed.
pub(crate) const HTML_FIGURE_NOTE: &str =
    "There was an HTML figure here. Patterm no longer shows them.";
const HISTORY_FIGURE_NOTE: &str = "There was a figure here. History doesn't show figures.";

/// History's rows, with a note where a reply placed a figure. They don't record
/// which kind it was, and the call that made it may be on another page.
pub(crate) fn with_figure_notes(rows: &[ChatRow]) -> Vec<Cow<'_, ChatRow>> {
    rows.iter()
        .map(|row| {
            if row.role != Role::Assistant || !row.text.contains("[patterm_figure:") {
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
/// the mounted web iframe preserves unsaved user state when a reply places it.
pub(crate) fn mcp_app_slot_key(key_prefix: &str, figure_id: &str, occurrence: usize) -> String {
    if occurrence == 0 {
        format!("{key_prefix}mcp-app-{figure_id}")
    } else {
        format!("{key_prefix}mcp-app-{figure_id}-{occurrence}")
    }
}

/// One transcript figure reference: the resolved native figure card, a
/// loading placeholder, an error, or the muted missing-page text.
#[allow(clippy::too_many_arguments)]
pub(crate) fn figure_ref(
    s: &AppState,
    cx: &Cx<AppState>,
    _mobile: bool,
    def: Option<&FigureDef>,
    figure_id: &str,
    key_prefix: &str,
    expanded: &HashSet<String>,
    on_toggle: fn(&mut AppState, &str),
    index: usize,
    mcp_app_occurrence: usize,
    token: &str,
) -> El {
    let c = ds::c();
    let key = format!("{key_prefix}figure-{figure_id}-{index}");
    let Some(def) = def else {
        let note = if s.html_figure_ids().any(|id| id == figure_id) {
            text(HTML_FIGURE_NOTE)
        } else {
            text(token.to_owned()).help(format!("No page named {figure_id} in this conversation"))
        };
        return col()
            .w_full()
            .min_w(0.0)
            .py(2.0)
            .child(note.key(key).font(crate::ds::ty::caption()).color(c.text_muted).wrap());
    };
    if let FigureDef::McpApp { sha256 } = def {
        let app_key = mcp_app_slot_key(key_prefix, figure_id, mcp_app_occurrence);
        return mcp_app_card(s, sha256, &app_key, expanded, on_toggle);
    }
    let title = match def {
        FigureDef::Inline(create) => create.title.clone(),
        FigureDef::Stored { .. } | FigureDef::McpApp { .. } => "Figure".to_owned(),
    };
    let (title, content, source, confirmation) = match s.figure_card(def) {
        FigureCardData::Loading => (
            title,
            row()
                .key(format!("{key}:loading"))
                .w_full()
                .min_w(0.0)
                .padding(12.0)
                .radius(10.0)
                .fill(c.composer_bg)
                .border(1.0, c.border_subtle)
                .child(text("Loading figure…").font(crate::ds::ty::caption()).color(c.text_muted)),
            None,
            None,
        ),
        FigureCardData::Error(message) => {
            (title, error_card(format!("{key}:error"), &message), None, None)
        }
        FigureCardData::Ready(host) => {
            let title = host.title().to_owned();
            let source = Some(host.source().to_owned());
            let confirmation = s.figure_answer_confirmation(&host);
            let body = if let Some(error) = host.error() {
                error_card(format!("{key}:stopped"), &error)
            } else {
                let canvas =
                    col().key(format!("{key}:canvas")).w_full().min_w(0.0).child(host.view(cx));
                if host.dismissed.get() {
                    canvas.on_any_press(move |_: &mut AppState, _, _, _| host.dismissed.set(false))
                } else {
                    canvas
                }
            };
            (title, body, source, confirmation)
        }
    };
    let source_key = format!("{key}:source-toggle");
    let source_open = expanded.contains(&format!("{key}:source"));
    let mut card = col().key(key.clone()).w_full().min_w(0.0).gap(6.0).py(4.0).child(
        row()
            .key(format!("{key}:header"))
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(
                text(title.clone())
                    .key(format!("{key}:title"))
                    .font(TextStyle::new(13.0, 500.0).lh(18.0))
                    .color(c.primary)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .children(source.as_ref().map(|_| {
                let toggle_key = format!("{key}:source");
                let label = if source_open { "Page" } else { "Source" };
                row()
                    .key(source_key)
                    .role("button")
                    .label(label.to_owned())
                    .help(if source_open {
                        "Show the figure page"
                    } else {
                        "Show the figure source"
                    })
                    .focusable(true)
                    .px(6.0)
                    .py(2.0)
                    .radius(r::SM)
                    .center_y()
                    .hover_fill(c.row_hover)
                    .press_fill(c.row_active)
                    .on_press(move |st: &mut AppState, _: &mut rune::Tx| {
                        on_toggle(st, &toggle_key);
                    })
                    .child(
                        text(label.to_owned())
                            .font(crate::ds::ty::caption())
                            .color(c.text_muted)
                            .single_line(),
                    )
            })),
    );
    if source_open {
        if let Some(source) = source {
            card = card.child(
                col()
                    .key(format!("{key}:source-view"))
                    .w_full()
                    .min_w(0.0)
                    .max_h(320.0)
                    .padding(10.0)
                    .radius(r::MD)
                    .fill(c.composer_bg)
                    .border(1.0, c.border_subtle)
                    .scroll(rune::ScrollSpec::default())
                    .child(
                        text(source)
                            .font(crate::ds::ty::mono_xs())
                            .color(c.text_muted)
                            .wrap_anywhere()
                            .selectable(true),
                    ),
            );
        } else {
            card = card.child(content);
        }
    } else {
        card = card.child(content);
    }
    if let Some(confirmation) = confirmation {
        card = card.child(answer_confirmation(format!("{key}:answer-confirm"), confirmation));
    }
    card
}

/// Host-rendered confirmation for a figure's staged answer. The exact plain
/// text comes from Patterm, never from the sandboxed script, and only these
/// host buttons can send or cancel it.
fn answer_confirmation(key: String, confirmation: FigureAnswerConfirmation) -> El {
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
            text("Send this answer to the agent?")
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
                            st.figure_cancel_answer(token);
                        },
                        k,
                    )
                    .key(format!("{key}:cancel")),
                )
                .child(
                    forms::xs_primary_button(
                        "Send answer",
                        false,
                        move |st: &mut AppState| {
                            st.figure_confirm_answer(token);
                        },
                        k,
                    )
                    .key(format!("{key}:send")),
                ),
        )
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

            if cfg!(target_arch = "wasm32") {
                let fs_key = key.to_owned();
                let fs_label = if is_fullscreen { "Inline" } else { "Expand" };
                header = header.child(
                    row()
                        .key(format!("{key}:fullscreen-toggle"))
                        .role("button")
                        .label(fs_label.to_owned())
                        .focusable(true)
                        .px(6.0)
                        .py(2.0)
                        .radius(r::SM)
                        .center_y()
                        .hover_fill(c.row_hover)
                        .press_fill(c.row_active)
                        .on_press(move |st: &mut AppState, _: &mut rune::Tx| {
                            let next = !st.mcp_app_is_fullscreen(&fs_key);
                            st.mcp_app_set_fullscreen(&fs_key, next);
                        })
                        .child(
                            text(fs_label.to_owned())
                                .font(crate::ds::ty::caption())
                                .color(c.text_muted)
                                .single_line(),
                        ),
                );
            }

            {
                let url = open_url.clone();
                let open_label = if cfg!(target_arch = "wasm32") {
                    "New tab"
                } else {
                    "Open app"
                };
                header = header.child(
                    row()
                        .key(format!("{key}:open-tab"))
                        .role("button")
                        .label(open_label.to_owned())
                        .focusable(true)
                        .px(6.0)
                        .py(2.0)
                        .radius(r::SM)
                        .center_y()
                        .hover_fill(c.row_hover)
                        .press_fill(c.row_active)
                        .on_press(move |_: &mut AppState, tx: &mut rune::Tx| {
                            let _ = tx.open_url_then(&url, |_: &mut AppState, _, _| {});
                        })
                        .child(
                            text(open_label.to_owned())
                                .font(crate::ds::ty::caption())
                                .color(c.text_muted)
                                .single_line(),
                        ),
                );
            }

            {
                let toggle_key = source_key.clone();
                let label = if source_open { "App" } else { "Source" };
                header = header.child(
                    row()
                        .key(format!("{key}:source-toggle"))
                        .role("button")
                        .label(label.to_owned())
                        .focusable(true)
                        .px(6.0)
                        .py(2.0)
                        .radius(r::SM)
                        .center_y()
                        .hover_fill(c.row_hover)
                        .press_fill(c.row_active)
                        .on_press(move |st: &mut AppState, _: &mut rune::Tx| {
                            on_toggle(st, &toggle_key);
                        })
                        .child(
                            text(label.to_owned())
                                .font(crate::ds::ty::caption())
                                .color(c.text_muted)
                                .single_line(),
                        ),
                );
            }

            let mut card =
                col().key(key.to_owned()).w_full().min_w(0.0).gap(6.0).py(4.0).child(header);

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
                card = card.child(
                    col()
                        .key(format!("{key}:source-view"))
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
                        ),
                );
            } else if cfg!(target_arch = "wasm32") {
                let slot_key = key.to_owned();
                let fig_for_layout = figure.clone();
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
                                fig_for_layout.clone(),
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

fn mcp_app_message_confirmation_bar(
    key: String,
    server_name: &str,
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
            text(format!("Send this message from {server_name} to the agent?"))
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
