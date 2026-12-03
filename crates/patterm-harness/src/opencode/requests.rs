//! Permissions and forms waiting on the user, and the replies to them.

use hyper::Method;
use serde_json::{Map, Value, json};

use super::transport::{component, location};
use super::{OpenCodeError, OpenCodeSession, rows};
use crate::{FormAction, PermissionReply, lock};

/// A permission or form waiting on the user, as OpenCode lists it.
#[derive(Debug, Clone)]
pub struct PendingRequest {
    pub id: String,
    /// The session that asked: this one, or a subagent under it, whose
    /// request pauses this session's turn.
    pub session_id: String,
    pub subagent: bool,
    pub request: Value,
}

impl OpenCodeSession {
    pub async fn answer_permission(
        &self,
        request_id: &str,
        reply: PermissionReply,
    ) -> Result<(), OpenCodeError> {
        let mut body = json!({ "decision": match reply {
            PermissionReply::Once => "once",
            PermissionReply::Always => "always",
            PermissionReply::Reject(_) => "reject",
        } });
        if let PermissionReply::Reject(Some(message)) = reply {
            body["message"] = message.into();
        }
        let route = format!(
            "/api/session/{}/permission/{}/reply",
            component(&self.request_session(request_id)?),
            component(request_id)
        );
        self.shared
            .api(&self.cli, Method::POST, &route, Some(body))
            .await
            .map(drop)
    }

    /// Answers a native form with its fields' native JSON values, as given.
    /// OpenCode has no separate decline: both decline and cancel cancel the
    /// form.
    pub async fn answer_form(
        &self,
        form_id: &str,
        action: FormAction,
        answer: Map<String, Value>,
    ) -> Result<(), OpenCodeError> {
        let route = format!(
            "/api/session/{}/form/{}",
            component(&self.request_session(form_id)?),
            component(form_id)
        );
        let sent = if action == FormAction::Accept {
            let body = json!({ "answer": answer });
            self.shared
                .api(
                    &self.cli,
                    Method::POST,
                    &format!("{route}/reply"),
                    Some(body),
                )
                .await
        } else {
            self.shared
                .api(&self.cli, Method::DELETE, &route, None)
                .await
        };
        sent.map(drop)
    }

    // Replies go to the session that asked, and only when it is this
    // agent's own session or one of its subagents.
    fn request_session(&self, request_id: &str) -> Result<String, OpenCodeError> {
        let state = lock(&self.shared.state);
        let Some(owner) = state
            .request_owners
            .get(request_id)
            .filter(|owner| **owner != self.id)
        else {
            return Ok(self.id.clone());
        };
        let mut current = owner;
        for _ in 0..8 {
            match state.parents.get(current) {
                Some(Some(parent)) if *parent == self.id => return Ok(owner.clone()),
                Some(Some(parent)) => current = parent,
                _ => break,
            }
        }
        Err(OpenCodeError::refused(
            "That request does not belong to this session",
        ))
    }

    // Subagent requests are directory-wide and include every daemon session,
    // so only those descending from this session are kept. Older daemons
    // without the directory routes still show the session's own requests.
    pub(super) async fn child_requests(&self) -> (Vec<PendingRequest>, Vec<PendingRequest>) {
        let query = location(&self.cli.cwd);
        let (permissions, forms) = (
            format!("/api/permission/request?{query}"),
            format!("/api/form?{query}"),
        );
        let (permissions, forms) = tokio::join!(
            self.shared.get(&self.cli, &permissions),
            self.shared.get(&self.cli, &forms),
        );
        (
            self.descendants(permissions).await,
            self.descendants(forms).await,
        )
    }

    async fn descendants(&self, listing: Result<Value, OpenCodeError>) -> Vec<PendingRequest> {
        let mut kept = Vec::new();
        for row in listing.as_ref().map_or(&[][..], rows) {
            let (Some(id), Some(owner)) = (row["id"].as_str(), row["sessionID"].as_str()) else {
                continue;
            };
            if owner != self.id
                && self
                    .shared
                    .descends_from(&self.cli, owner, &self.id)
                    .await
                    .unwrap_or(false)
            {
                kept.push(PendingRequest {
                    id: id.to_owned(),
                    session_id: owner.to_owned(),
                    subagent: true,
                    request: row.clone(),
                });
            }
        }
        kept
    }
}
