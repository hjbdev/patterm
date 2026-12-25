//! Records from a paired host carry IDs qualified with its name, such as
//! `workstation:process_7`, so the UI shows them beside local records and
//! this host can relay requests that name them. The rules are the
//! TypeScript server's (`RemoteClientService.ts`): the same keys, the same
//! record ID pattern and the same depth limit.

use serde_json::{Map, Value};

const MAX_DEPTH: usize = 12;

/// Keys whose string value is a record ID.
const ID_KEYS: &[&str] = &[
    "process_id",
    "processId",
    "session_id",
    "sessionId",
    "pty_process_id",
    "ptyProcessId",
    "worktree_id",
    "worktreeId",
    "parent_process_id",
    "parentProcessId",
    "parentId",
    "owner_process_id",
    "ownerProcessId",
    // Stored transcript images, which a paired host serves by hash.
    "sha256",
    // Project context records, assignees and attachment targets, timers,
    // and imported conversations.
    "todo_id",
    "scratchpad_id",
    "reference_id",
    "target_id",
    "assignee_id",
    "blocker_id",
    "timer_id",
    "conversation_id",
    "conversationId",
    "parentConversationId",
    // A history resume's empty tab to replace, and the tab it did replace.
    "replace_process_id",
    "replaced_process_id",
    // A paired host's bot, and write-only session secrets.
    "bot_id",
    "botId",
    "owner_bot_id",
    "ownerBotId",
    "secret_id",
    "sandbox_id",
    "sandboxId",
    "retrieval_id",
    "retrievalId",
    "latestRetrievalId",
    "importedRetrievalId",
    "pushedRetrievalId",
    "referenceId",
];
const PROJECT_KEYS: &[&str] = &["project_id", "projectId"];
/// Lists of project IDs, such as a bot's purview.
const PROJECT_LIST_KEYS: &[&str] = &["projectIds"];
/// Lists of record IDs, such as a todo's assigned sessions or the
/// processes a timer watches.
const ID_LIST_KEYS: &[&str] = &["assignments", "watched"];
/// The `id` of a record listed under these keys is a conversation's.
const CONVERSATION_KEYS: &[&str] = &["conversation", "conversations", "descendants", "root"];
/// The owner as an assignee, the same on every host.
const OWNER_ALIAS: &str = "user";
/// A generic `id` is qualified only when it names a Patterm record.
const RECORD_KINDS: &[&str] = &[
    "todo",
    "scratchpad",
    "reference",
    "worktree",
    "session",
    "process",
    "notification",
    "conversation",
    "timer",
    "secret",
    "sandbox",
    "retrieval",
];

pub fn is_id_key(key: &str) -> bool {
    ID_KEYS.contains(&key)
}

pub fn is_project_key(key: &str) -> bool {
    PROJECT_KEYS.contains(&key)
}

/// `^(?:todo|…|secret)_[A-Za-z0-9-]+$`.
pub(super) fn is_record_id(value: &str) -> bool {
    RECORD_KINDS.iter().any(|kind| {
        value
            .strip_prefix(kind)
            .and_then(|rest| rest.strip_prefix('_'))
            .is_some_and(|rest| {
                !rest.is_empty()
                    && rest
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
    })
}

/// One paired host as a request or reply is rewritten for it.
#[derive(Clone)]
pub struct View {
    /// The paired host's name.
    pub peer: String,
    /// This host's name.
    pub me: String,
    /// `(local project, the peer's project)` for each link with the peer.
    pub links: Vec<(String, String)>,
}

impl View {
    /// One of the peer's IDs as this host knows it. An ID that names this
    /// host is one of this host's own records.
    pub fn qualify_id(&self, value: &str) -> String {
        if value == OWNER_ALIAS {
            return value.to_owned();
        }
        if let Some(local) = value
            .strip_prefix(&self.me)
            .and_then(|rest| rest.strip_prefix(':'))
        {
            return local.to_owned();
        }
        if value.contains(':') {
            value.to_owned()
        } else {
            format!("{}:{value}", self.peer)
        }
    }

    /// The peer's project as this host shows it: the local project it is
    /// linked to, or its own, qualified.
    pub fn qualify_project(&self, value: &str) -> String {
        self.links
            .iter()
            .find(|(_, remote)| remote == value)
            .map_or_else(
                || format!("{}:{value}", self.peer),
                |(local, _)| local.clone(),
            )
    }

    /// One of this host's IDs as the peer knows it: its own without the
    /// prefix, and this host's qualified with this host's name.
    pub fn unqualify_id(&self, value: &str) -> String {
        if value == OWNER_ALIAS {
            return value.to_owned();
        }
        if let Some(remote) = self.strip(value) {
            return remote.to_owned();
        }
        if value.contains(':') {
            value.to_owned()
        } else {
            format!("{}:{value}", self.me)
        }
    }

    /// A project as the peer knows it: its own without the prefix, and a
    /// linked local project as the peer's.
    pub fn unqualify_project(&self, value: &str) -> String {
        if let Some(remote) = self.strip(value) {
            return remote.to_owned();
        }
        self.links
            .iter()
            .find(|(local, _)| local == value)
            .map_or_else(|| value.to_owned(), |(_, remote)| remote.clone())
    }

    fn strip<'v>(&self, value: &'v str) -> Option<&'v str> {
        value
            .strip_prefix(&self.peer)
            .and_then(|rest| rest.strip_prefix(':'))
    }

    /// A reply from the peer, with its IDs as this host shows them.
    pub fn qualify(&self, value: Value) -> Value {
        self.qualify_at(value, 0, false)
    }

    fn qualify_at(&self, value: Value, depth: usize, conversation: bool) -> Value {
        if depth > MAX_DEPTH {
            return value;
        }
        match value {
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|item| self.qualify_at(item, depth + 1, conversation))
                    .collect(),
            ),
            Value::Object(fields) => {
                let mut out = Map::new();
                for (key, item) in fields {
                    let next = match item {
                        Value::String(text)
                            if is_id_key(&key)
                                || (key == "id" && (conversation || is_record_id(&text))) =>
                        {
                            Value::String(self.qualify_id(&text))
                        }
                        Value::String(text)
                            if is_project_key(&key)
                                || (key == "id" && text.starts_with("project_")) =>
                        {
                            Value::String(self.qualify_project(&text))
                        }
                        Value::Array(items) if PROJECT_LIST_KEYS.contains(&key.as_str()) => {
                            Value::Array(map_strings(items, |id| self.qualify_project(id)))
                        }
                        Value::Array(items) if ID_LIST_KEYS.contains(&key.as_str()) => {
                            Value::Array(map_strings(items, |id| self.qualify_id(id)))
                        }
                        item => self.qualify_at(
                            item,
                            depth + 1,
                            CONVERSATION_KEYS.contains(&key.as_str()),
                        ),
                    };
                    out.insert(key, next);
                }
                Value::Object(out)
            }
            other => other,
        }
    }

    /// A request for the peer, with its IDs as the peer knows them.
    pub fn unqualify(&self, value: Value) -> Value {
        self.unqualify_at(value, 0)
    }

    fn unqualify_at(&self, value: Value, depth: usize) -> Value {
        if depth > MAX_DEPTH {
            return value;
        }
        match value {
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|item| self.unqualify_at(item, depth + 1))
                    .collect(),
            ),
            Value::Object(fields) => {
                let mut out = Map::new();
                for (key, item) in fields {
                    let next = match item {
                        Value::String(text) if is_project_key(&key) => {
                            Value::String(self.unqualify_project(&text))
                        }
                        Value::Array(items) if PROJECT_LIST_KEYS.contains(&key.as_str()) => {
                            Value::Array(map_strings(items, |id| self.unqualify_project(id)))
                        }
                        Value::String(text) if is_id_key(&key) => {
                            Value::String(self.unqualify_id(&text))
                        }
                        Value::Array(items) if ID_LIST_KEYS.contains(&key.as_str()) => {
                            Value::Array(map_strings(items, |id| self.unqualify_id(id)))
                        }
                        item => self.unqualify_at(item, depth + 1),
                    };
                    out.insert(key, next);
                }
                Value::Object(out)
            }
            other => other,
        }
    }
}

fn map_strings(items: Vec<Value>, map: impl Fn(&str) -> String) -> Vec<Value> {
    items
        .into_iter()
        .map(|item| match item {
            Value::String(id) => Value::String(map(&id)),
            other => other,
        })
        .collect()
}

/// The host names a request's IDs are qualified with, as TS's
/// `collectPrefixes` gathers them.
pub fn prefixes(value: &Value, names: &mut Vec<String>) {
    prefixes_at(value, names, 0);
}

fn prefixes_at(value: &Value, names: &mut Vec<String>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    match value {
        Value::Object(fields) => {
            for (key, item) in fields {
                match item {
                    Value::String(text) if is_id_key(key) || is_project_key(key) => {
                        if let Some((name, _)) = text.split_once(':')
                            && !name.is_empty()
                        {
                            names.push(name.to_owned());
                        }
                    }
                    Value::Array(items)
                        if ID_LIST_KEYS.contains(&key.as_str())
                            || PROJECT_LIST_KEYS.contains(&key.as_str()) =>
                    {
                        for item in items {
                            if let Some((name, _)) = item.as_str().and_then(|id| id.split_once(':'))
                                && !name.is_empty()
                            {
                                names.push(name.to_owned());
                            }
                        }
                    }
                    item => prefixes_at(item, names, depth + 1),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                prefixes_at(item, names, depth + 1);
            }
        }
        _ => {}
    }
}

/// Whether a relayed request names a record on another host, or a host:
/// relays never go onward (PEER-V3, "No onward routing").
pub fn routes_onward(value: &Value) -> bool {
    if value.get("host").is_some() {
        return true;
    }
    let mut names = Vec::new();
    prefixes(value, &mut names);
    !names.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view() -> View {
        View {
            peer: "workstation".to_owned(),
            me: "laptop".to_owned(),
            links: vec![("project_local".to_owned(), "project_remote".to_owned())],
        }
    }

    #[test]
    fn a_history_resume_maps_linked_and_qualified_ids() {
        let view = view();
        let request = json!({
            "conversation_id": "workstation:conversation_1",
            "project_id": "project_local",
            "replace_process_id": "workstation:process_9",
            "anchor_message_id": "message_1"
        });
        assert_eq!(
            view.unqualify(request.clone()),
            json!({
                "conversation_id": "conversation_1",
                "project_id": "project_remote",
                "replace_process_id": "process_9",
                "anchor_message_id": "message_1"
            })
        );
        let raw_anchor = json!({ "anchor_message_id": "message_1" });
        assert_eq!(view.unqualify(raw_anchor.clone()), raw_anchor);
        let mut names = Vec::new();
        prefixes(&raw_anchor, &mut names);
        assert!(
            names.is_empty(),
            "a conversation-local anchor names no host"
        );
        assert!(!routes_onward(&view.unqualify(request)));
        assert_eq!(
            view.qualify(json!({
                "session_id": "session_new",
                "process_id": "process_10",
                "replaced_process_id": "process_9",
                "name": "Resumed"
            })),
            json!({
                "session_id": "workstation:session_new",
                "process_id": "workstation:process_10",
                "replaced_process_id": "workstation:process_9",
                "name": "Resumed"
            })
        );
    }

    #[test]
    fn a_history_page_reply_scopes_conversations_and_media() {
        let view = view();
        let page = view.qualify(json!({
            "conversation": { "id": "conversation_1", "project_id": "project_remote" },
            "messages": [{
                "id": "message_1",
                "conversation_id": "conversation_1",
                "media": [{ "sha256": "a".repeat(64), "mime": "image/png" }]
            }]
        }));
        assert_eq!(page["conversation"]["id"], "workstation:conversation_1");
        assert_eq!(page["conversation"]["project_id"], "project_local");
        assert_eq!(
            page["messages"][0]["id"], "message_1",
            "a message row is scoped by its conversation"
        );
        assert_eq!(
            page["messages"][0]["conversation_id"],
            "workstation:conversation_1"
        );
        assert_eq!(
            page["messages"][0]["media"][0]["sha256"],
            format!("workstation:{}", "a".repeat(64))
        );
        let media = view.qualify(json!({
            "items": [{
                "sha256": "b".repeat(64),
                "conversationId": "conversation_1",
                "sessionId": "session_2",
                "messageId": "message_3"
            }],
            "total": 1
        }));
        assert_eq!(
            media["items"][0]["sha256"],
            format!("workstation:{}", "b".repeat(64))
        );
        assert_eq!(
            media["items"][0]["conversationId"],
            "workstation:conversation_1"
        );
        assert_eq!(media["items"][0]["sessionId"], "workstation:session_2");
        // A message anchor is scoped by its conversation, not host-qualified.
        assert_eq!(media["items"][0]["messageId"], "message_3");
    }

    #[test]
    fn a_foreign_id_is_not_relayed_onward() {
        let mut names = Vec::new();
        prefixes(
            &json!({
                "conversation_id": "other:conversation_1",
                "project_id": "workstation:project_remote"
            }),
            &mut names,
        );
        names.sort();
        assert_eq!(names, ["other", "workstation"]);
        assert!(routes_onward(&json!({
            "conversation_id": "other:conversation_1"
        })));
    }

    #[test]
    fn camel_case_bot_ids_qualify_and_unqualify() {
        let view = view();
        let qualified = view.qualify(json!({
            "projectSessions": [{
                "id": "session_1",
                "botId": "assistant",
                "ownerBotId": "planner"
            }]
        }));
        assert_eq!(
            qualified["projectSessions"][0]["botId"],
            "workstation:assistant"
        );
        assert_eq!(
            qualified["projectSessions"][0]["ownerBotId"],
            "workstation:planner"
        );
        let round_tripped = view.unqualify(qualified);
        assert_eq!(round_tripped["projectSessions"][0]["botId"], "assistant");
        assert_eq!(round_tripped["projectSessions"][0]["ownerBotId"], "planner");
    }
}
