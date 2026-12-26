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

    /// A history list reply. Patterm-owned references are qualified;
    /// provider conversation IDs, native metadata and message IDs stay as
    /// the owning host sent them.
    pub fn qualify_history_list(&self, mut value: Value) -> Value {
        if let Some(Value::Array(rows)) = value.get_mut("conversations") {
            for row in rows {
                qualify_history_conversation(self, row);
            }
        }
        value
    }

    /// One imported conversation and its message window. Message IDs are
    /// native anchors and stay opaque; conversation references and stored
    /// media hashes are qualified.
    pub fn qualify_history_page(&self, mut value: Value) -> Value {
        if let Some(conversation) = value.get_mut("conversation") {
            qualify_history_conversation(self, conversation);
        }
        if let Some(Value::Array(messages)) = value.get_mut("messages") {
            for message in messages {
                qualify_history_message(self, message);
            }
        }
        value
    }

    /// A family listing: conversations and their subagent threads.
    pub fn qualify_history_families(&self, mut value: Value) -> Value {
        for key in ["conversations", "descendants"] {
            if let Some(Value::Array(rows)) = value.get_mut(key) {
                for row in rows {
                    qualify_history_conversation(self, row);
                }
            }
        }
        value
    }

    /// A history search reply. The search match's message ID and preview
    /// stay untouched; the conversation's family root is qualified.
    pub fn qualify_history_search(&self, mut value: Value) -> Value {
        if let Some(Value::Array(rows)) = value.get_mut("conversations") {
            for row in rows {
                qualify_history_conversation(self, row);
                if let Some(root) = row.get_mut("root").and_then(Value::as_object_mut)
                    && let Some(Value::String(id)) = root.get_mut("id")
                {
                    *id = self.qualify_id(id);
                }
            }
        }
        value
    }

    /// A project's media list. Image hashes and Patterm conversation/session
    /// references are qualified; message IDs stay as anchors.
    pub fn qualify_media_list(&self, mut value: Value) -> Value {
        if let Some(Value::Array(items)) = value.get_mut("items") {
            for item in items {
                let Some(item) = item.as_object_mut() else {
                    continue;
                };
                qualify_hash(self, item, "sha256");
                if let Some(Value::String(id)) = item.get_mut("conversationId") {
                    *id = self.qualify_id(id);
                }
                if let Some(Value::String(id)) = item.get_mut("sessionId") {
                    *id = self.qualify_id(id);
                }
            }
        }
        value
    }

    /// A history resume's new agent and the empty tab it replaced.
    pub fn qualify_history_resumed(&self, mut value: Value) -> Value {
        if let Some(fields) = value.as_object_mut() {
            for key in ["session_id", "process_id", "replaced_process_id"] {
                if let Some(Value::String(id)) = fields.get_mut(key) {
                    *id = self.qualify_id(id);
                }
            }
        }
        value
    }

    /// Workspace search results. Record owners, projects, terminal processes
    /// and conversation targets are qualified; conversation message IDs stay
    /// native anchors.
    pub fn qualify_search(&self, mut value: Value) -> Value {
        if let Some(Value::Array(results)) = value.get_mut("results") {
            for result in results {
                qualify_search_result(self, result);
            }
        }
        if let Some(Value::Object(groups)) = value.get_mut("groups") {
            for results in groups.values_mut() {
                if let Value::Array(results) = results {
                    for result in results {
                        qualify_search_result(self, result);
                    }
                }
            }
        }
        value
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

fn qualify_hash(view: &View, fields: &mut Map<String, Value>, key: &str) {
    if let Some(Value::String(text)) = fields.get_mut(key)
        && !text.is_empty()
    {
        *text = view.qualify_id(text);
    }
}

fn qualify_history_conversation(view: &View, value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    for key in [
        "id",
        "sessionId",
        "processId",
        "worktreeId",
        "sourceFileId",
        "parentConversationId",
    ] {
        if let Some(Value::String(text)) = fields.get_mut(key) {
            *text = view.qualify_id(text);
        }
    }
    if let Some(Value::String(project)) = fields.get_mut("projectId") {
        *project = view.qualify_project(project);
    }
}

fn qualify_history_message(view: &View, value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    if let Some(Value::String(conversation)) = fields.get_mut("conversationId") {
        *conversation = view.qualify_id(conversation);
    }
    if let Some(Value::Array(media)) = fields.get_mut("media") {
        for item in media {
            if let Some(item) = item.as_object_mut() {
                qualify_hash(view, item, "sha256");
            }
        }
    }
}

fn qualify_search_result(view: &View, value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    let kind = fields
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if kind != "conversation_message"
        && let Some(Value::String(owner)) = fields.get_mut("owner_id")
    {
        *owner = view.qualify_id(owner);
    }
    if let Some(Value::String(project)) = fields.get_mut("project_id") {
        *project = view.qualify_project(project);
    }
    if let Some(target) = fields.get_mut("target").and_then(Value::as_object_mut) {
        if let Some(Value::String(project)) = target.get_mut("project_id") {
            *project = view.qualify_project(project);
        }
        for key in ["terminal_process_id", "conversation_id"] {
            if let Some(Value::String(id)) = target.get_mut(key) {
                *id = view.qualify_id(id);
            }
        }
    }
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
        let hash = "a".repeat(64);
        let qualified_hash = format!("workstation:{hash}");
        let provider_metadata = json!({
            "parentId": "native_parent",
            "session_id": "metadata_session",
            "project_id": "metadata_project",
            "sha256": hash.clone()
        });
        let page = view.qualify_history_page(json!({
            "conversation": {
                "id": "conversation_1",
                "provider": "opencode",
                "providerConversationId": "ses_provider:1",
                "projectId": "project_remote",
                "sessionId": "session_2",
                "processId": "process_3",
                "worktreeId": "worktree_4",
                "sourceFileId": "source_5",
                "metadata": provider_metadata.clone()
            },
            "messages": [{
                "id": "message_1",
                "conversationId": "conversation_1",
                "providerMessageId": "native:message",
                "parentProviderMessageId": "native:parent",
                "turnId": "native:turn",
                "metadata": provider_metadata.clone(),
                "media": [{ "sha256": hash.clone(), "mime": "image/png" }]
            }]
        }));
        assert_eq!(page["conversation"]["id"], "workstation:conversation_1");
        assert_eq!(page["conversation"]["projectId"], "project_local");
        assert_eq!(page["conversation"]["sessionId"], "workstation:session_2");
        assert_eq!(page["conversation"]["processId"], "workstation:process_3");
        assert_eq!(page["conversation"]["worktreeId"], "workstation:worktree_4");
        assert_eq!(page["conversation"]["sourceFileId"], "workstation:source_5");
        assert_eq!(
            page["conversation"]["providerConversationId"],
            "ses_provider:1"
        );
        assert_eq!(page["conversation"]["metadata"], provider_metadata);
        assert_eq!(
            page["messages"][0]["id"], "message_1",
            "a message row is a native anchor, not host-qualified"
        );
        assert_eq!(
            page["messages"][0]["conversationId"],
            "workstation:conversation_1"
        );
        assert_eq!(page["messages"][0]["providerMessageId"], "native:message");
        assert_eq!(
            page["messages"][0]["parentProviderMessageId"],
            "native:parent"
        );
        assert_eq!(page["messages"][0]["turnId"], "native:turn");
        assert_eq!(page["messages"][0]["metadata"], provider_metadata);
        assert_eq!(page["messages"][0]["media"][0]["sha256"], qualified_hash);

        let list = view.qualify_history_list(json!({
            "conversations": [{
                "id": "conversation_1",
                "projectId": "project_remote",
                "sessionId": "session_2",
                "metadata": provider_metadata.clone()
            }]
        }));
        assert_eq!(list["conversations"][0]["id"], "workstation:conversation_1");
        assert_eq!(list["conversations"][0]["projectId"], "project_local");
        assert_eq!(list["conversations"][0]["metadata"], provider_metadata);

        let media = view.qualify_media_list(json!({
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

        let families = view.qualify_history_families(json!({
            "conversations": [{
                "id": "conversation_1",
                "projectId": "project_remote",
                "parentConversationId": null,
                "metadata": provider_metadata.clone()
            }],
            "descendants": [{
                "id": "conversation_2",
                "projectId": "project_remote",
                "parentConversationId": "conversation_1",
                "metadata": {}
            }],
            "total": 1,
            "hasMore": false
        }));
        assert_eq!(
            families["conversations"][0]["id"],
            "workstation:conversation_1"
        );
        assert!(families["conversations"][0]["parentConversationId"].is_null());
        assert_eq!(
            families["descendants"][0]["parentConversationId"],
            "workstation:conversation_1"
        );
        assert_eq!(families["conversations"][0]["metadata"], provider_metadata);

        let search = view.qualify_history_search(json!({
            "conversations": [{
                "id": "conversation_1",
                "projectId": "project_remote",
                "root": { "id": "conversation_0", "title": "Root" },
                "match": { "messageId": "native:message", "preview": "hit", "semantic": true },
                "metadata": provider_metadata.clone()
            }],
            "semantic": true
        }));
        assert_eq!(
            search["conversations"][0]["id"],
            "workstation:conversation_1"
        );
        assert_eq!(search["conversations"][0]["projectId"], "project_local");
        assert_eq!(
            search["conversations"][0]["root"]["id"],
            "workstation:conversation_0"
        );
        assert_eq!(
            search["conversations"][0]["match"],
            json!({ "messageId": "native:message", "preview": "hit", "semantic": true })
        );
        assert_eq!(search["conversations"][0]["metadata"], provider_metadata);

        let resumed = view.qualify_history_resumed(json!({
            "session_id": "session_new",
            "process_id": "process_new",
            "harness": "codex",
            "name": "Resumed",
            "replaced_process_id": "process_old"
        }));
        assert_eq!(resumed["session_id"], "workstation:session_new");
        assert_eq!(resumed["process_id"], "workstation:process_new");
        assert_eq!(resumed["replaced_process_id"], "workstation:process_old");
        assert_eq!(resumed["harness"], "codex");

        let workspace = view.qualify_search(json!({
            "query": "needle",
            "results": [
                {
                    "kind": "session",
                    "owner_id": "session_1",
                    "project_id": "project_remote",
                    "title": "Agent",
                    "preview": "x",
                    "score": -1.0,
                    "target": {
                        "project_id": "project_remote",
                        "tab": "agents",
                        "terminal_process_id": "process_7"
                    }
                },
                {
                    "kind": "conversation_message",
                    "owner_id": "native:message_1",
                    "project_id": "project_remote",
                    "title": "Message",
                    "preview": "x",
                    "score": -2.0,
                    "target": {
                        "project_id": "project_remote",
                        "tab": "history",
                        "terminal_process_id": null,
                        "conversation_id": "conversation_1",
                        "conversation_message_id": "native:message_1"
                    }
                }
            ],
            "groups": {
                "session": [{
                    "kind": "session",
                    "owner_id": "session_1",
                    "project_id": "project_remote",
                    "title": "Agent",
                    "preview": "x",
                    "score": -1.0,
                    "target": {
                        "project_id": "project_remote",
                        "tab": "agents",
                        "terminal_process_id": "process_7"
                    }
                }],
                "conversation_message": [{
                    "kind": "conversation_message",
                    "owner_id": "native:message_1",
                    "project_id": "project_remote",
                    "title": "Message",
                    "preview": "x",
                    "score": -2.0,
                    "target": {
                        "project_id": "project_remote",
                        "tab": "history",
                        "terminal_process_id": null,
                        "conversation_id": "conversation_1",
                        "conversation_message_id": "native:message_1"
                    }
                }]
            }
        }));
        assert_eq!(workspace["results"][0]["owner_id"], "workstation:session_1");
        assert_eq!(workspace["results"][0]["project_id"], "project_local");
        assert_eq!(
            workspace["results"][0]["target"]["terminal_process_id"],
            "workstation:process_7"
        );
        assert_eq!(
            workspace["results"][0]["target"]["project_id"],
            "project_local"
        );
        assert_eq!(workspace["results"][1]["owner_id"], "native:message_1");
        assert_eq!(
            workspace["results"][1]["target"]["conversation_id"],
            "workstation:conversation_1"
        );
        assert_eq!(
            workspace["results"][1]["target"]["conversation_message_id"],
            "native:message_1"
        );
        assert_eq!(
            workspace["groups"]["session"][0]["owner_id"],
            "workstation:session_1"
        );
        assert_eq!(
            workspace["groups"]["session"][0]["target"]["terminal_process_id"],
            "workstation:process_7"
        );
        assert_eq!(
            workspace["groups"]["conversation_message"][0]["owner_id"],
            "native:message_1"
        );
        assert_eq!(
            workspace["groups"]["conversation_message"][0]["target"]["conversation_id"],
            "workstation:conversation_1"
        );
        assert_eq!(
            workspace["groups"]["conversation_message"][0]["target"]["conversation_message_id"],
            "native:message_1"
        );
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
    fn integrated_payloads_keep_native_ids_and_qualify_only_host_references() {
        let view = view();
        let hash = "a".repeat(64);
        let cursor_hash = "b".repeat(64);
        let qualified_hash = format!("workstation:{hash}");
        let native_tool_input = json!({
            "process_id": "process_7",
            "parentId": "session_1",
            "sha256": hash.clone()
        });
        let native_agent = json!({
            "parentNativeId": "process_7",
            "toolIds": ["session_1", "process_7"],
            "readable": true
        });
        let conversation = view.qualify_integrated_conversation(json!({
            "processId": "process_7",
            "epoch": "epoch_1",
            "harness": "codex",
            "snapshot": {
                "revision": 1,
                "status": "idle",
                "messages": [
                    {
                        "id": "process_7",
                        "role": "assistant",
                        "kind": "tool",
                        "text": "spawn"
                    },
                    {
                        "id": "session_1",
                        "role": "assistant",
                        "kind": "text",
                        "text": "child work",
                        "parentId": "process_7",
                        "attachments": [{
                            "type": "image",
                            "name": "shot.png",
                            "mime": "image/png",
                            "sha256": hash.clone()
                        }],
                        "tool": {
                            "name": "read",
                            "input": native_tool_input.clone(),
                            "result": { "id": "process_7" },
                            "images": [{ "sha256": hash.clone(), "mime": "image/png", "size": 1 }]
                        }
                    }
                ],
                "historyCursor": cursor_hash.clone(),
                "permissions": [{ "id": "process_7", "action": "run", "resources": ["session_1"] }],
                "questions": [],
                "forms": [],
                "tasks": [{
                    "id": "process_7",
                    "label": "Child",
                    "kind": "subagent",
                    "status": "running",
                    "detail": null,
                    "nativeAgent": native_agent.clone()
                }],
                "queue": [{ "id": "process_7", "text": "queued", "delivery": "held" }],
                "controls": {
                    "selectors": [{ "id": "session_1", "label": "Model", "value": "process_7", "options": [] }],
                    "commands": []
                }
            }
        }));
        assert_eq!(conversation["processId"], "workstation:process_7");
        assert_eq!(conversation["snapshot"]["messages"][0]["id"], "process_7");
        assert_eq!(conversation["snapshot"]["messages"][1]["id"], "session_1");
        assert_eq!(
            conversation["snapshot"]["messages"][1]["parentId"],
            "process_7"
        );
        assert_eq!(
            conversation["snapshot"]["messages"][1]["attachments"][0]["sha256"],
            qualified_hash
        );
        assert_eq!(
            conversation["snapshot"]["messages"][1]["tool"]["input"],
            native_tool_input
        );
        assert_eq!(
            conversation["snapshot"]["messages"][1]["tool"]["result"]["id"],
            "process_7"
        );
        assert_eq!(
            conversation["snapshot"]["messages"][1]["tool"]["images"][0]["sha256"],
            qualified_hash
        );
        assert_eq!(conversation["snapshot"]["historyCursor"], cursor_hash);
        assert_eq!(
            conversation["snapshot"]["permissions"][0]["id"],
            "process_7"
        );
        assert_eq!(conversation["snapshot"]["tasks"][0]["id"], "process_7");
        assert_eq!(
            conversation["snapshot"]["tasks"][0]["nativeAgent"],
            native_agent
        );
        assert_eq!(conversation["snapshot"]["queue"][0]["id"], "process_7");
        assert_eq!(
            conversation["snapshot"]["controls"]["selectors"][0]["id"],
            "session_1"
        );
        assert_eq!(
            conversation["snapshot"]["controls"]["selectors"][0]["value"],
            "process_7"
        );

        let subscribed = view.qualify_integrated_subscribed(json!({
            "controlling": true,
            "sync": { "token": cursor_hash.clone(), "base": hash.clone(), "reuse": [], "prefixes": [], "bytes": 1 },
            "conversation": {
                "processId": "process_7",
                "snapshot": {
                    "revision": 1,
                    "status": "idle",
                    "messages": [{ "id": "process_7", "parentId": "session_1", "role": "assistant", "kind": "text", "text": "x" }],
                    "permissions": [],
                    "questions": [],
                    "forms": [],
                    "tasks": [],
                    "queue": [],
                    "controls": { "selectors": [], "commands": [] }
                }
            }
        }));
        assert_eq!(
            subscribed["conversation"]["processId"],
            "workstation:process_7"
        );
        assert_eq!(
            subscribed["conversation"]["snapshot"]["messages"][0]["id"],
            "process_7"
        );
        assert_eq!(
            subscribed["conversation"]["snapshot"]["messages"][0]["parentId"],
            "session_1"
        );
        assert_eq!(subscribed["sync"]["token"], cursor_hash);
        assert_eq!(subscribed["sync"]["base"], hash);

        let events = view.qualify_integrated_events(json!({
            "processId": "process_7",
            "epoch": "epoch_1",
            "resync": false,
            "events": [
                {
                    "revision": 1,
                    "kind": "replace",
                    "message": {
                        "id": "session_1",
                        "parentId": "process_7",
                        "role": "assistant",
                        "kind": "tool",
                        "text": ""
                    }
                },
                {
                    "revision": 2,
                    "kind": "append",
                    "id": "process_7",
                    "delta": "hello",
                    "messageKind": "text",
                    "parentId": "process_7"
                },
                {
                    "revision": 3,
                    "kind": "append",
                    "id": "session_1",
                    "delta": "world",
                    "parentId": "process_7"
                }
            ]
        }));
        assert_eq!(events["processId"], "workstation:process_7");
        assert_eq!(events["events"][0]["message"]["id"], "session_1");
        assert_eq!(events["events"][0]["message"]["parentId"], "process_7");
        assert_eq!(events["events"][1]["id"], "process_7");
        assert_eq!(events["events"][1]["parentId"], "process_7");
        assert_eq!(events["events"][2]["id"], "session_1");
        assert_eq!(events["events"][2]["parentId"], "process_7");

        let older_cursor =
            "archive:{\"before\":\"2026\",\"end\":10,\"anchor\":\"process_7\"}".to_string();
        let older = view.qualify_older_page(json!({
            "cursor": older_cursor.clone(),
            "messages": [{
                "id": "process_7",
                "parentId": "session_1",
                "role": "assistant",
                "kind": "text",
                "text": "older"
            }],
            "archived_messages": [{
                "id": "message_uuid",
                "conversationId": "conversation_1",
                "providerMessageId": "process_7",
                "parentProviderMessageId": "session_1",
                "turnId": "process_7",
                "role": "tool",
                "kind": "tool_call",
                "text": "",
                "metadata": { "session_id": "session_1", "parentId": "process_7" },
                "media": [{ "kind": "pasted", "mime": "image/png", "sha256": hash.clone(), "sizeBytes": 1, "name": "a.png" }]
            }]
        }));
        assert_eq!(older["cursor"], older_cursor);
        assert_eq!(older["messages"][0]["id"], "process_7");
        assert_eq!(older["messages"][0]["parentId"], "session_1");
        assert_eq!(older["archived_messages"][0]["id"], "message_uuid");
        assert_eq!(
            older["archived_messages"][0]["conversationId"],
            "workstation:conversation_1"
        );
        assert_eq!(
            older["archived_messages"][0]["providerMessageId"],
            "process_7"
        );
        assert_eq!(
            older["archived_messages"][0]["parentProviderMessageId"],
            "session_1"
        );
        assert_eq!(
            older["archived_messages"][0]["metadata"],
            json!({ "session_id": "session_1", "parentId": "process_7" })
        );
        assert_eq!(
            older["archived_messages"][0]["media"][0]["sha256"],
            qualified_hash
        );

        let task_output = view.qualify_task_output(json!({
            "format": "messages",
            "version": cursor_hash.clone(),
            "cursor": "task_cursor:process_7",
            "messages": [{
                "id": "process_7",
                "parentId": "session_1",
                "role": "assistant",
                "kind": "text",
                "text": "task row"
            }]
        }));
        assert_eq!(task_output["version"], cursor_hash);
        assert_eq!(task_output["cursor"], "task_cursor:process_7");
        assert_eq!(task_output["messages"][0]["id"], "process_7");
        assert_eq!(task_output["messages"][0]["parentId"], "session_1");

        let workflow = json!({
            "format": "workflow",
            "version": cursor_hash.clone(),
            "workflow": {
                "status": "running",
                "phases": [],
                "agents": [{ "id": "process_7", "label": "a", "state": "running", "taskId": "session_1" }],
                "logs": []
            }
        });
        assert_eq!(view.qualify_task_output(workflow.clone()), workflow);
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
