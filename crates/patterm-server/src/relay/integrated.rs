//! Typed relay transforms for Integrated agent payloads.
//!
//! The generic ID rules in [`super::ids`] rewrite every field whose name is a
//! Patterm record key. Integrated payloads reuse some of those names for
//! opaque harness IDs (`parentId`, row and task IDs, tool inputs and outputs,
//! metadata), so they cross through these explicit transforms instead. Only
//! the owning process, archived conversation references and stored transcript
//! image hashes change; native row IDs and their parent references stay
//! untouched together.

use serde_json::{Map, Value};

use super::ids::View;

impl View {
    /// One conversation from the paired host, with the owning process
    /// qualified. Native row IDs, parent references, task IDs and harness
    /// payloads stay opaque; stored image hashes are qualified.
    pub fn qualify_integrated_conversation(&self, mut value: Value) -> Value {
        let Some(fields) = value.as_object_mut() else {
            return value;
        };
        qualify_id_field(self, fields, "processId");
        if let Some(sandbox) = fields.get_mut("sandbox") {
            qualify_sandbox_workspace(self, sandbox);
        }
        if let Some(snapshot) = fields.get_mut("snapshot").and_then(Value::as_object_mut)
            && let Some(Value::Array(messages)) = snapshot.get_mut("messages")
        {
            for message in messages {
                qualify_message(self, message);
            }
        }
        value
    }

    /// A subscription reply: the conversation is typed, while receipt tokens
    /// and the bundled delta metadata stay exactly as sent.
    pub fn qualify_integrated_subscribed(&self, mut value: Value) -> Value {
        if let Some(fields) = value.as_object_mut()
            && let Some(conversation) = fields.get_mut("conversation")
        {
            let qualified = self.qualify_integrated_conversation(std::mem::take(conversation));
            *conversation = qualified;
        }
        value
    }

    /// One live event batch. Replacements carry typed messages; append row
    /// and parent IDs are native references and stay untouched.
    pub fn qualify_integrated_events(&self, mut value: Value) -> Value {
        let Some(fields) = value.as_object_mut() else {
            return value;
        };
        qualify_id_field(self, fields, "processId");
        if let Some(Value::Array(events)) = fields.get_mut("events") {
            for event in events {
                let Some(event) = event.as_object_mut() else {
                    continue;
                };
                if event.get("kind").and_then(Value::as_str) == Some("replace")
                    && let Some(message) = event.get_mut("message")
                {
                    qualify_message(self, message);
                }
            }
        }
        value
    }

    /// A page of older Integrated rows (and any imported archive rows).
    pub fn qualify_older_page(&self, mut value: Value) -> Value {
        let Some(fields) = value.as_object_mut() else {
            return value;
        };
        if let Some(Value::Array(messages)) = fields.get_mut("messages") {
            for message in messages {
                qualify_message(self, message);
            }
        }
        if let Some(Value::Array(messages)) = fields.get_mut("archived_messages") {
            for message in messages {
                qualify_archived_message(self, message);
            }
        }
        value
    }

    /// One background task's output. Only transcript rows are typed; output
    /// versions, cursors, text, workflows and boards stay opaque.
    pub fn qualify_task_output(&self, mut value: Value) -> Value {
        if let Some(fields) = value.as_object_mut()
            && fields.get("format").and_then(Value::as_str) == Some("messages")
            && let Some(Value::Array(messages)) = fields.get_mut("messages")
        {
            for message in messages {
                qualify_message(self, message);
            }
        }
        value
    }
}

fn qualify_id_field(view: &View, fields: &mut Map<String, Value>, key: &str) {
    if let Some(Value::String(text)) = fields.get_mut(key) {
        *text = view.qualify_id(text);
    }
}

fn qualify_hash_field(view: &View, fields: &mut Map<String, Value>, key: &str) {
    if let Some(Value::String(text)) = fields.get_mut(key)
        && !text.is_empty()
    {
        *text = view.qualify_id(text);
    }
}

fn qualify_message(view: &View, value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    if let Some(Value::Array(attachments)) = fields.get_mut("attachments") {
        for attachment in attachments {
            if let Some(attachment) = attachment.as_object_mut() {
                qualify_hash_field(view, attachment, "sha256");
            }
        }
    }
    if let Some(tool) = fields.get_mut("tool").and_then(Value::as_object_mut)
        && let Some(Value::Array(images)) = tool.get_mut("images")
    {
        for image in images {
            if let Some(image) = image.as_object_mut() {
                qualify_hash_field(view, image, "sha256");
            }
        }
    }
}

fn qualify_sandbox_workspace(view: &View, value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    for key in ["id", "sessionId", "processId", "worktreeId"] {
        qualify_id_field(view, fields, key);
    }
    if let Some(Value::String(project)) = fields.get_mut("projectId") {
        *project = view.qualify_project(project);
    }
    if let Some(retrieval) = fields
        .get_mut("lastRetrieval")
        .and_then(Value::as_object_mut)
    {
        qualify_id_field(view, retrieval, "id");
        qualify_id_field(view, retrieval, "sandboxId");
        if let Some(req) = retrieval
            .get_mut("publishRequest")
            .and_then(Value::as_object_mut)
        {
            qualify_id_field(view, req, "retrievalId");
        }
    }
    fields.insert("host".to_owned(), Value::String(view.peer.clone()));
}

fn qualify_archived_message(view: &View, value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    qualify_id_field(view, fields, "conversationId");
    if let Some(Value::Array(media)) = fields.get_mut("media") {
        for item in media {
            if let Some(item) = item.as_object_mut() {
                qualify_hash_field(view, item, "sha256");
            }
        }
    }
}
