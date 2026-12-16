//! Settings › Conversation history (`HistorySettings.vue` + `SemanticSearchSettings.vue`).
//! Local-only, like Vue's typed server UI: a paired host shows only the note that imports
//! and semantic search are managed on that host.

use rune::{Color, El, col, el, icon, row, text};
use rune_kit::{Kit, Switch};

use super::{Fit, settings_row, settings_section};
use crate::components::forms;
use crate::ds::{self, r, ty};
use crate::state::AppState;
use crate::state::settings::SettingsConfirm;
use crate::state::settings::history::SemanticModelInstall;
use crate::theme::icons;

const IMPORT_REMOTE_NOTE: &str = "History imports are managed directly on that host.";
const SEMANTIC_REMOTE_NOTE: &str = "Semantic search is managed directly on that host.";
const SEMANTIC_DESCRIPTION: &str = "Find conversations by meaning as well as by their words. The model and index stay on this host and run on its CPU.";

pub(super) fn sections(s: &AppState, k: &Kit, fit: Fit, _layer: &mut Vec<El>) -> Vec<El> {
    if s.settings.host.selected().is_some() {
        let note = |key: &'static str, message: &'static str| -> El {
            col().w_full().child(
                text(message)
                    .key(key)
                    .font(ty::caption())
                    .color(ds::c().text_muted)
                    .wrap(),
            )
        };
        return vec![
            settings_section(
                "history-import",
                "Import",
                None,
                None,
                note("settings-history-remote-import-note", IMPORT_REMOTE_NOTE),
                fit,
            ),
            settings_section(
                "history-semantic",
                "Semantic search",
                Some(SEMANTIC_DESCRIPTION),
                None,
                note(
                    "settings-history-remote-semantic-note",
                    SEMANTIC_REMOTE_NOTE,
                ),
                fit,
            ),
        ];
    }
    vec![
        settings_section(
            "history-import",
            "Import",
            None,
            None,
            import_content(s, k, fit),
            fit,
        ),
        settings_section(
            "history-semantic",
            "Semantic search",
            Some(SEMANTIC_DESCRIPTION),
            None,
            semantic_content(s, k, fit),
            fit,
        ),
    ]
}

fn alert(key: &str, message: &str) -> El {
    text(message.to_owned())
        .key(key)
        .role("alert")
        .w_full()
        .font(ty::caption())
        .color(ds::c().danger)
        .wrap()
}

fn import_content(s: &AppState, k: &Kit, fit: Fit) -> El {
    let c = ds::c();
    let history = &s.settings.history;
    let busy = history.import_busy();
    let mut content = col().w_full().gap(20.0).child(settings_row(
        "Import now",
        Some("Check every agent CLI for new conversations.".into()),
        forms::compact_outline_button(
            if busy { "Importing…" } else { "Import now" },
            busy,
            |st: &mut AppState| st.settings_history_import_now(),
            k,
        )
        .key("settings-history-import-now"),
        false,
        fit,
    ));
    if !history.status.batches.is_empty() || !history.status.files.is_empty() {
        let open = history.recent_open;
        let toggle = row()
            .key("settings-history-recent")
            .role("button")
            .label("Recent import results")
            .focusable(true)
            .w_full()
            .h(24.0)
            .gap(4.0)
            .center_y()
            .radius(r::SM)
            .hover_fill(c.row_hover)
            .on_press(|st: &mut AppState| st.settings_history_toggle_recent())
            .child(
                text("Recent import results")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(
                icon(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    14.0,
                )
                .color(c.text_muted),
            );
        let mut recent_col = col().w_full().gap(6.0).child(toggle);
        if open {
            let mut lines = col()
                .key("settings-history-recent-list")
                .w_full()
                .padding(12.0)
                .gap(6.0)
                .radius(r::MD)
                .fill(Color::BLACK.alpha(0.20));
            for batch in history.status.batches.iter().take(3) {
                lines = lines.child(
                    text(format!(
                        "{} · {} conversations · {} errors",
                        batch.status, batch.conversations_imported, batch.error_count
                    ))
                    .key(format!("settings-history-batch-{}", batch.id))
                    .w_full()
                    .font(ty::meta_11())
                    .color(c.text_muted)
                    .wrap(),
                );
            }
            for file in history.status.files.iter().take(3) {
                lines = lines.child(
                    text(format!("{} · {}", file.status, file.path))
                        .key(format!("settings-history-file-{}", file.id))
                        .help(file.path.clone())
                        .w_full()
                        .font(ty::meta_11())
                        .color(c.warning)
                        .single_line()
                        .truncate(),
                );
            }
            recent_col = recent_col.child(lines);
        }
        content = content.child(recent_col);
    }
    let toasts = s.settings.appearance.history_import_toasts;
    let toast_switch = Switch::new(toasts)
        .flat()
        .label("Import notifications")
        .hide_label()
        .on_toggle(|st: &mut AppState| {
            let on = !st.settings.appearance.history_import_toasts;
            st.settings_set_import_toasts(on);
        })
        .build(k)
        .key("settings-history-import-toasts");
    content = content
        .child(settings_row(
            "Import notifications",
            Some("Notify when imports start, complete, or fail.".into()),
            toast_switch,
            true,
            fit,
        ))
        .child(settings_row(
            "Reset imported history",
            Some(
                "Clear imported conversations and import them again. Agent CLIs’ own history files are not touched."
                    .into(),
            ),
            forms::compact_outline_button(
                "Reset and re-import…",
                busy,
                |st: &mut AppState| {
                    let pin = st.settings.host.pin();
                    st.settings_ask(SettingsConfirm::ResetHistoryImports { pin });
                },
                k,
            )
            .key("settings-history-reset"),
            false,
            fit,
        ));
    if let Some(error) = &history.import_error {
        content = content.child(alert("settings-history-import-error", error));
    }
    content
}

fn semantic_content(s: &AppState, k: &Kit, fit: Fit) -> El {
    let c = ds::c();
    let history = &s.settings.history;
    let busy = history.semantic_busy;
    let state_present = history.semantic.is_some();
    let install = history.install().cloned();
    let (model_label, model_disabled) = match &install {
        Some(SemanticModelInstall::Downloading { .. }) => ("Cancel", busy),
        Some(SemanticModelInstall::Installed) => ("Remove…", busy),
        Some(SemanticModelInstall::Verifying) => ("Install", true),
        Some(SemanticModelInstall::Error { .. }) => ("Retry", busy || !state_present),
        Some(SemanticModelInstall::Absent) => ("Install", busy || !state_present),
        None => ("Install", true),
    };
    let model_row = settings_row(
        "Embedding model",
        Some(history.model_description()),
        forms::compact_outline_button(
            model_label,
            model_disabled,
            |st: &mut AppState| st.settings_history_model_action(),
            k,
        )
        .key("settings-history-model-action"),
        false,
        fit,
    );
    let mut model_col = col().w_full().gap(12.0).child(model_row);
    if matches!(install, Some(SemanticModelInstall::Downloading { .. })) {
        let fraction = (history.percent() as f32 / 100.0).clamp(0.0, 1.0);
        model_col = model_col.child(
            row()
                .key("settings-history-model-progress")
                .role("progressbar")
                .label("Model download")
                .w_full()
                .h(4.0)
                .radius(r::FULL)
                .clip_soft(0.0)
                .fill(c.muted)
                .child(
                    el().key("settings-history-model-progress-fill")
                        .w_frac(fraction)
                        .h_full()
                        .radius(r::FULL)
                        .fill(c.primary.alpha(0.60)),
                ),
        );
    }
    if let Some(error) = history.model_error() {
        model_col = model_col.child(alert("settings-history-model-error", &error));
    }

    let enabled = history.enabled();
    let can_toggle = history.can_toggle();
    let semantic_switch = Switch::new(enabled)
        .flat()
        .label("Use semantic search")
        .hide_label()
        .disabled(!can_toggle)
        .on_toggle(|st: &mut AppState| st.settings_history_toggle_semantic())
        .build(k)
        .key("settings-history-enabled");

    let mut content = col()
        .w_full()
        .gap(20.0)
        .child(model_col)
        .child(settings_row(
            "Use semantic search",
            Some(
                "Adds related conversations to history search and the resume picker. Keyword search keeps working while the index builds."
                    .into(),
            ),
            semantic_switch,
            true,
            fit,
        ));
    if history.index_visible() {
        let mut index_col = col().w_full().gap(12.0).child(settings_row(
            "Index",
            Some(history.index_description()),
            forms::compact_outline_button(
                "Rebuild…",
                busy || !history.ready_to_rebuild(),
                |st: &mut AppState| {
                    let pin = st.settings.host.pin();
                    st.settings_ask(SettingsConfirm::RebuildHistoryIndex { pin });
                },
                k,
            )
            .key("settings-history-rebuild"),
            false,
            fit,
        ));
        if let Some(error) = history.index_error() {
            index_col = index_col.child(alert("settings-history-index-error", &error));
        }
        content = content.child(index_col);
    }
    if let Some(error) = &history.semantic_error {
        content = content.child(alert("settings-history-semantic-error", error));
    }
    content
}
