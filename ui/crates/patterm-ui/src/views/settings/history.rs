//! Settings › Conversation history (`HistorySettings.vue`).
//! Local-only, like Vue's typed server UI: a paired host shows only the note that imports
//! are managed on that host.

use rune::{Color, El, col, icon, row, text};
use rune_kit::{Kit, Switch};

use super::{Fit, settings_row, settings_section};
use crate::components::forms;
use crate::ds::{self, r, ty};
use crate::state::AppState;
use crate::state::settings::SettingsConfirm;
use crate::theme::icons;

const IMPORT_REMOTE_NOTE: &str = "History imports are managed directly on that host.";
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
