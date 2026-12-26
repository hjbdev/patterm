//! The editor for one open todo or scratchpad.
//!
//! It remembers the version its text came from. A save names that version, so
//! the server refuses it when an agent has changed the record since, however
//! often the list behind the editor has been read again. Unsaved text is kept
//! until it is saved or discarded, including while another record is open.

use std::collections::HashMap;

use patterm_protocol::context::{Scratchpad, Todo};
use rune::TextEdit;

const CHANGED: &str = "This changed after you opened it. Copy anything you need, then discard your edits to load the latest.";

/// One version of a record's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub id: String,
    pub revision: i64,
    pub title: String,
    pub body: String,
}

impl From<&Todo> for Version {
    /// `todo` has its notes, which a list row leaves out.
    fn from(todo: &Todo) -> Self {
        Self {
            id: todo.id.clone(),
            revision: todo.revision,
            title: todo.title.clone(),
            body: todo.notes.clone().unwrap_or_default(),
        }
    }
}

impl From<&Scratchpad> for Version {
    /// `pad` holds its whole body, not a list row or one page of it.
    fn from(pad: &Scratchpad) -> Self {
        Self {
            id: pad.id.clone(),
            revision: pad.revision,
            title: pad.title.clone(),
            body: pad.body.clone().unwrap_or_default(),
        }
    }
}

struct Draft {
    opened: Version,
    title: String,
    body: String,
}

pub struct RecordEdit {
    pub title: TextEdit,
    pub body: TextEdit,
    pub error: Option<String>,
    opened: Option<Version>,
    /// The record whose save hasn't been answered.
    saving: Option<String>,
    /// Unsaved text of records that aren't open, by ID.
    drafts: HashMap<String, Draft>,
}

impl Default for RecordEdit {
    fn default() -> Self {
        Self {
            title: TextEdit::new(""),
            body: TextEdit::new(""),
            error: None,
            opened: None,
            saving: None,
            drafts: HashMap::new(),
        }
    }
}

impl RecordEdit {
    /// The version the text came from; none until the record has loaded.
    pub fn opened(&self) -> Option<&Version> {
        self.opened.as_ref()
    }

    pub fn dirty(&self) -> bool {
        self.opened.as_ref().is_some_and(|opened| !self.shows(opened))
    }

    pub fn saving(&self) -> bool {
        self.opened
            .as_ref()
            .is_some_and(|opened| self.saving.as_ref() == Some(&opened.id))
    }

    fn shows(&self, version: &Version) -> bool {
        self.title.text.trim() == version.title && self.body.text == version.body
    }

    fn load(&mut self, version: Version) {
        self.title.replace_text(version.title.clone());
        self.body.replace_text(version.body.clone());
        self.error = None;
        self.opened = Some(version);
    }

    /// Opens a record, with its unsaved text if it has some.
    pub fn open(&mut self, latest: Version) {
        self.close();
        match self.drafts.remove(&latest.id) {
            Some(draft) => {
                self.title.replace_text(draft.title);
                self.body.replace_text(draft.body);
                self.opened = Some(draft.opened);
                self.refresh(latest);
            }
            None => self.load(latest),
        }
    }

    /// Closes the record, keeping unsaved text for its next visit.
    pub fn close(&mut self) {
        // A save under way makes its own text the stored version, so text that
        // looks unchanged now may not be by the time it's answered.
        let unsaved = self.dirty() || self.saving();
        if let Some(opened) = self.opened.take()
            && unsaved
        {
            self.drafts.insert(
                opened.id.clone(),
                Draft {
                    opened,
                    title: self.title.text.clone(),
                    body: self.body.text.clone(),
                },
            );
        }
        self.title.replace_text("");
        self.body.replace_text("");
        self.error = None;
    }

    /// The open record was read again. Unsaved text stays; if the record's own
    /// text changed underneath it, its save will be refused.
    pub fn refresh(&mut self, latest: Version) {
        let Some(opened) = &self.opened else { return };
        if opened.id != latest.id || latest.revision <= opened.revision || self.saving() {
            return;
        }
        let same_text = opened.title == latest.title && opened.body == latest.body;
        if same_text || self.shows(&latest) {
            self.opened = Some(latest);
            self.error = None;
        } else if self.dirty() {
            self.error = Some(CHANGED.into());
        } else {
            self.load(latest);
        }
    }

    /// Not during a save: its answer would no longer match the text.
    pub fn can_discard(&self) -> bool {
        self.dirty() && !self.saving()
    }

    /// Drops unsaved text. `refresh` then brings in any newer version.
    pub fn discard(&mut self) {
        if self.can_discard()
            && let Some(opened) = self.opened.take()
        {
            self.load(opened);
        }
    }

    /// The version to send, when there is something to save.
    pub fn begin_save(&mut self) -> Option<Version> {
        if !self.dirty() || self.saving() {
            return None;
        }
        let title = self.title.text.trim().to_owned();
        if title.is_empty() {
            self.error = Some("Add a title before saving.".into());
            return None;
        }
        let opened = self.opened.as_ref()?;
        self.saving = Some(opened.id.clone());
        self.error = None;
        Some(Version {
            id: opened.id.clone(),
            revision: opened.revision,
            title,
            body: self.body.text.clone(),
        })
    }

    fn answered(&mut self, id: &str) {
        self.saving.take_if(|saving| saving == id);
    }

    /// The server stored `saved`. Text typed since the save stays unsaved.
    pub fn saved(&mut self, saved: Version) {
        self.answered(&saved.id);
        if self.opened.as_ref().is_some_and(|opened| opened.id == saved.id) {
            self.opened = Some(saved);
            self.error = None;
        } else if let Some(draft) = self.drafts.get_mut(&saved.id) {
            if draft.title.trim() == saved.title && draft.body == saved.body {
                self.drafts.remove(&saved.id);
            } else {
                draft.opened = saved;
            }
        }
    }

    /// The server refused the save. Returns the message when the record is no
    /// longer open to show it; its text is kept either way.
    pub fn save_failed(&mut self, id: &str, message: String) -> Option<String> {
        self.answered(id);
        if self.opened.as_ref().is_none_or(|opened| opened.id != id) {
            return Some(message);
        }
        self.error = Some(if message.contains("Revision conflict") {
            CHANGED.into()
        } else {
            message
        });
        None
    }

    /// The record was deleted, unsaved text and all.
    pub fn forget(&mut self, id: &str) {
        self.answered(id);
        self.drafts.remove(id);
        if self.opened.take_if(|opened| opened.id == id).is_some() {
            self.close();
        }
    }

    /// The connection dropped, so an unanswered save may never be answered.
    pub fn disconnected(&mut self) {
        self.saving = None;
    }
}
