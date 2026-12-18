//! Writes the history records' TypeScript bindings to
//! `resources/js/api/generated/history.ts`, as patterm-protocol writes the
//! rest of the client API's: set `UPDATE_BINDINGS=1`, or the test only checks.

use std::path::Path;

use ts_rs::{Config, TS};

use crate::*;

#[test]
fn export_bindings() {
    let staging = tempfile::tempdir().expect("staging directory");
    // Counts and sizes are numbers in JavaScript.
    let config = Config::new()
        .with_out_dir(staging.path())
        .with_large_int("number");
    for export in [
        ConversationList::export_all,
        ConversationPage::export_all,
        Families::export_all,
        FamilySearch::export_all,
        MediaList::export_all,
        MediaData::export_all,
        ImportStatus::export_all,
    ] {
        export(&config).expect("history binding");
    }
    let generated = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/js/api/generated");
    let update = std::env::var("UPDATE_BINDINGS").is_ok_and(|value| value == "1");
    let mut stale = Vec::new();
    for entry in std::fs::read_dir(staging.path()).expect("staged bindings") {
        let staged = entry.expect("staged binding").path();
        let exported = std::fs::read_to_string(&staged).expect("binding");
        let finished: String = exported
            .lines()
            .map(|line| format!("{}\n", line.trim_end()))
            .collect();
        let target = generated.join(staged.file_name().expect("file name"));
        if std::fs::read_to_string(&target).ok().as_deref() == Some(finished.as_str()) {
            continue;
        }
        if update {
            std::fs::write(&target, finished).expect("write binding");
        } else {
            stale.push(target);
        }
    }
    assert!(
        stale.is_empty(),
        "stale TypeScript bindings: {stale:?}. Run `UPDATE_BINDINGS=1 cargo test -p patterm-history export_bindings`"
    );
}
