//! The folder list under the New project dialog's path.

use rune::{Color, El, ScrollSpec, Tx, col, icon, row, text};

use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;

/// Fixed, so the dialog doesn't move as folders load.
const LIST_H: f32 = 184.0;

pub(crate) fn folder_list(s: &AppState, mobile: bool) -> El {
    let c = ds::c();
    let folders = &s.shell.project_folders;
    let note = |message: String| {
        text(message)
            .font(ty::caption())
            .color(c.text_muted)
            .px(8.0)
            .py(6.0)
            .w_full()
            .wrap()
    };
    let mut list = col()
        .key("project-folders")
        .role("group")
        .label("Folders")
        .w_full()
        .h(LIST_H)
        .padding(4.0)
        .radius(r::MD)
        .border(1.0, c.border)
        .scroll(ScrollSpec::default());
    if let Some(error) = folders.error() {
        return list.child(note(error.to_owned()));
    }
    let Some(listing) = folders.listing() else {
        return list.child(note("Loading folders…".into()));
    };
    if let Some(parent) = listing.parent.as_ref().filter(|_| !folders.filtering()) {
        list = list.child(folder_row("..", "Parent folder", parent, false, mobile));
    }
    let matches = folders.matches();
    let shown = matches.len();
    list = list.children(
        matches
            .into_iter()
            .map(|entry| folder_row(&entry.name, &entry.name, &entry.path, entry.git, mobile)),
    );
    if shown == 0 {
        list = list.child(note(
            if folders.filtering() {
                "No matching folders."
            } else {
                "No folders here."
            }
            .into(),
        ));
    }
    if listing.truncated {
        list = list.child(note(format!("Showing the first {shown}. Type to narrow them down.")));
    }
    list
}

fn folder_row(name: &str, label: &str, path: &str, git: bool, mobile: bool) -> El {
    let c = ds::c();
    let target = path.to_owned();
    row()
        .key(format!("project-folder-{path}"))
        .role("button")
        .label(label.to_owned())
        .w_full()
        .px(8.0)
        .min_h(if mobile { sz::TOUCH_MIN_H } else { 30.0 })
        .gap(8.0)
        .radius(r::SM)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.5))
        .child(icon(&icons::FOLDER, 14.0).color(c.text_muted))
        .child(
            text(name.to_owned())
                .font(ty::ui_row())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(git.then(|| text("git").font(ty::meta_11()).color(c.text_muted)))
        .on_press(move |st: &mut AppState, tx: &mut Tx| {
            st.open_project_folder(&target);
            // On a phone this would bring the keyboard back over the list.
            if !mobile {
                tx.focus("project-path", false);
            }
        })
}
