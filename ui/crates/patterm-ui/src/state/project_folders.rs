//! The folders listed under the New project dialog's path, read from the machine the
//! project will be on (`GET /api/directories`). Typing filters them, as a shell completes.

use patterm_protocol::directories::{DirectoryEntry, DirectoryListing};
use rune::TextEdit;
use serde_json::Value;

use super::{AppState, ConnState, hosts, url_encode_component};
use crate::net::NetCommand;

pub const PROJECT_FOLDERS_ID: &str = "project_folders:";

/// What the path asks for: `/srv/co` is the folders in `/srv/` whose name contains `co`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Wanted {
    host: Option<String>,
    folder: String,
    filter: String,
}

/// One read runs at a time; what was typed meanwhile is read next.
#[derive(Default)]
pub struct ProjectFolders {
    wanted: Option<Wanted>,
    running: Option<Wanted>,
    listing: Option<(Wanted, DirectoryListing)>,
    error: Option<String>,
    seq: u64,
}

impl ProjectFolders {
    /// Forgets the list. A reply still on its way is ignored.
    pub(super) fn reset(&mut self) {
        *self = Self {
            seq: self.seq.wrapping_add(1),
            ..Self::default()
        };
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The listing for the folder typed now, not one left from an earlier folder.
    pub fn listing(&self) -> Option<&DirectoryListing> {
        let (read, listing) = self.listing.as_ref()?;
        let wanted = self.wanted.as_ref()?;
        (read.host == wanted.host && read.folder == wanted.folder).then_some(listing)
    }

    pub fn filtering(&self) -> bool {
        self.wanted.as_ref().is_some_and(|wanted| !wanted.filter.is_empty())
    }

    /// The listed folders that match what's typed, while the server catches up.
    pub fn matches(&self) -> Vec<&DirectoryEntry> {
        let filter = self.wanted.as_ref().map(|w| w.filter.to_lowercase()).unwrap_or_default();
        self.listing()
            .into_iter()
            .flat_map(|listing| &listing.entries)
            .filter(|entry| entry.name.to_lowercase().contains(&filter))
            .collect()
    }
}

/// Windows paths, such as `C:\src`, split at either separator.
fn is_windows(path: &str) -> bool {
    path.as_bytes().get(1) == Some(&b':') || path.starts_with('\\')
}

fn split(path: &str) -> (&str, &str) {
    let end = if is_windows(path) {
        path.rfind(['/', '\\'])
    } else {
        path.rfind('/')
    };
    match end {
        Some(end) => path.split_at(end + 1),
        None if path == "~" => (path, ""),
        None => ("", path),
    }
}

impl AppState {
    /// Starts the list afresh, without waiting for a read that may be slow or lost: for a new
    /// host or connection.
    pub(super) fn restart_project_folders(&mut self) {
        self.shell.project_folders.reset();
        self.refresh_project_folders();
    }

    /// Reads the folders for the typed path, if they aren't the ones already wanted.
    pub fn refresh_project_folders(&mut self) {
        if self.conn != ConnState::Live || !self.shell.new_project_open {
            return;
        }
        let (folder, filter) = split(self.shell.project_path.text.trim());
        let wanted = Wanted {
            host: self.shell.project_host.selected().map(str::to_owned),
            folder: folder.to_owned(),
            filter: filter.to_owned(),
        };
        let folders = &mut self.shell.project_folders;
        if folders.wanted.as_ref() == Some(&wanted) {
            return;
        }
        folders.wanted = Some(wanted);
        folders.error = None;
        if folders.running.is_none() {
            self.read_project_folders();
        }
    }

    fn read_project_folders(&mut self) {
        let Some(net) = self.net.clone() else { return };
        let folders = &mut self.shell.project_folders;
        let Some(wanted) = folders.wanted.clone() else {
            return;
        };
        folders.seq = folders.seq.wrapping_add(1);
        let path = format!(
            "/api/directories?path={}&filter={}&showHidden={}",
            url_encode_component(&wanted.folder),
            url_encode_component(&wanted.filter),
            wanted.filter.starts_with('.'),
        );
        net.send(NetCommand::HttpGet {
            id: format!("{PROJECT_FOLDERS_ID}{}", folders.seq),
            path: hosts::on_host(&path, wanted.host.as_deref()),
        });
        folders.running = Some(wanted);
    }

    pub(super) fn project_folders_on_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let folders = &mut self.shell.project_folders;
        if id.strip_prefix(PROJECT_FOLDERS_ID).and_then(|n| n.parse().ok()) != Some(folders.seq) {
            return;
        }
        let Some(read) = folders.running.take() else {
            return;
        };
        if folders.wanted.as_ref() != Some(&read) {
            self.read_project_folders();
            return;
        }
        let listing = result.filter(|_| ok).and_then(|value| serde_json::from_value(value).ok());
        match listing {
            Some(listing) => folders.listing = Some((read, listing)),
            None => {
                folders.listing = None;
                folders.error = Some(error.unwrap_or_else(|| "Couldn’t list folders.".into()));
            }
        }
    }

    /// Opens a listed folder: the path becomes it, ready to type the next one.
    pub fn open_project_folder(&mut self, path: &str) {
        let mut path = path.to_owned();
        if !path.ends_with(['/', '\\']) {
            path.push(if is_windows(&path) { '\\' } else { '/' });
        }
        self.shell.project_path = TextEdit::new(path);
        self.shell.project_error = None;
        self.refresh_project_folders();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    fn dialog() -> AppState {
        let mut app = AppState::live();
        let net = crate::net::NetClient::connect("http://127.0.0.1:9".into(), Arc::new(|_| {}));
        app.attach_net(net);
        app.conn = ConnState::Live;
        app.open_new_project();
        app
    }

    fn type_path(app: &mut AppState, path: &str) {
        app.shell.project_path = TextEdit::new(path);
        app.refresh_project_folders();
    }

    fn reply(app: &mut AppState, path: &str, names: &[&str]) {
        let entries: Vec<Value> = names
            .iter()
            .map(|name| json!({ "name": name, "path": format!("{path}/{name}"), "git": false }))
            .collect();
        let listing = json!({
            "path": path, "parent": "/", "home": "/home/me",
            "entries": entries, "truncated": false,
        });
        let id = format!("{PROJECT_FOLDERS_ID}{}", app.shell.project_folders.seq);
        app.project_folders_on_reply(&id, true, Some(listing), None);
    }

    fn names(app: &AppState) -> Vec<&str> {
        app.shell
            .project_folders
            .matches()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect()
    }

    #[test]
    fn paths_split_into_a_folder_and_a_filter() {
        assert_eq!(split(""), ("", ""));
        assert_eq!(split("~"), ("~", ""));
        assert_eq!(split("work"), ("", "work"));
        assert_eq!(split("~/Dev/pat"), ("~/Dev/", "pat"));
        assert_eq!(split("/srv/odd\\name"), ("/srv/", "odd\\name"));
        assert_eq!(split("C:\\src\\pat"), ("C:\\src\\", "pat"));
    }

    #[test]
    fn folders_follow_the_path_and_one_read_runs_at_a_time() {
        let mut app = dialog();
        reply(&mut app, "/home/me", &["Dev", "Music"]);
        assert_eq!(names(&app), ["Dev", "Music"], "the home folder is listed first");

        type_path(&mut app, "De");
        assert_eq!(names(&app), ["Dev"], "the list narrows before the server answers");
        let seq = app.shell.project_folders.seq;
        app.open_project_folder("/home/me/Dev");
        assert_eq!(app.shell.project_path.text, "/home/me/Dev/");
        assert!(
            names(&app).is_empty(),
            "the old folder's list isn't shown for the new one"
        );
        assert_eq!(app.shell.project_folders.seq, seq, "the next read waits");
        reply(&mut app, "/home/me", &["Dev"]);
        assert!(names(&app).is_empty());
        reply(&mut app, "/home/me/Dev", &["patterm"]);
        assert_eq!(names(&app), ["patterm"]);

        type_path(&mut app, "/nope/");
        let id = format!("{PROJECT_FOLDERS_ID}{}", app.shell.project_folders.seq);
        let missing = Some("path does not exist: /nope".to_owned());
        app.project_folders_on_reply(&id, false, None, missing.clone());
        assert_eq!(app.shell.project_folders.error(), missing.as_deref());
        type_path(&mut app, "/");
        assert_eq!(app.shell.project_folders.error(), None);
    }

    #[test]
    fn a_new_host_or_connection_reads_at_once_whatever_is_running() {
        let mut app = dialog();
        app.settings.hosts = AppState::demo().settings.hosts.clone();
        let host = |app: &AppState| app.shell.project_folders.running.clone().unwrap().host;
        app.choose_project_host(Some("mac-studio".into()));
        assert_eq!(host(&app).as_deref(), Some("mac-studio"));
        app.choose_project_host(None);
        assert_eq!(host(&app), None);
        reply(&mut app, "/home/me", &["Dev"]);
        assert_eq!(names(&app), ["Dev"]);

        // A read lost with the connection never gets a reply.
        app.open_project_folder("/home/me/Dev");
        let lost = app.shell.project_folders.seq;
        let tx = &mut rune::Tx::default();
        let reason = "offline".into();
        app.on_net_event(crate::net::NetEvent::Disconnected { reason }, tx);
        app.on_net_event(crate::net::NetEvent::Connected, tx);
        assert!(app.shell.project_folders.seq > lost);
        assert_eq!(app.shell.project_path.text, "/home/me/Dev/", "what was typed stays");
        reply(&mut app, "/home/me/Dev", &["patterm"]);
        assert_eq!(names(&app), ["patterm"]);
    }
}
