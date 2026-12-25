//! Answers to approvals, questions and forms.

use super::*;

pub(super) fn decline_approval_result(method: &str) -> Value {
    match method {
        "item/permissions/requestApproval" => json!({
            "permissions": {},
            "scope": "turn",
        }),
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({ "decision": "decline" })
        }
        _ => json!({ "denied": { "rejection": "Rejected by Patterm sandbox policy" } }),
    }
}

impl CodexDriver {
    pub fn answer_permission(
        &self,
        request_id: &str,
        reply: &PermissionReply,
    ) -> Result<(), CodexError> {
        let mut state = lock(&self.state);
        let request = state.take_pending(request_id, RequestKind::Approval)?;
        let result = match request.method.as_str() {
            "item/permissions/requestApproval" => json!({
                "permissions": match reply {
                    PermissionReply::Reject(_) => json!({}),
                    _ => request.params.get("permissions").cloned().unwrap_or_else(|| json!({})),
                },
                "scope": if *reply == PermissionReply::Always { "session" } else { "turn" },
            }),
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({ "decision": match reply {
                    PermissionReply::Once => "accept",
                    PermissionReply::Always => "acceptForSession",
                    PermissionReply::Reject(_) => "decline",
                } })
            }
            // The older review-decision shape.
            _ => match reply {
                PermissionReply::Once => json!("approved"),
                PermissionReply::Always => json!("approved_for_session"),
                PermissionReply::Reject(_) => {
                    json!({ "denied": { "rejection": "Rejected by user" } })
                }
            },
        };
        state.respond(&request, result);
        Ok(())
    }

    /// One list of chosen labels or typed text per question, in order.
    pub fn answer_question(
        &self,
        request_id: &str,
        answers: Vec<Vec<String>>,
    ) -> Result<(), CodexError> {
        let mut state = lock(&self.state);
        let questions = state
            .find_pending(request_id, RequestKind::Question)?
            .params
            .get("questions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if answers.len() != questions.len() {
            return Err(CodexError::AnswerCount);
        }
        let request = state.take_pending(request_id, RequestKind::Question)?;
        let answers: Map<String, Value> = questions
            .iter()
            .zip(answers)
            .filter_map(|(question, answers)| {
                let id = question["id"].as_str()?;
                Some((id.to_owned(), json!({ "answers": answers })))
            })
            .collect();
        state.respond(&request, json!({ "answers": answers }));
        Ok(())
    }

    /// `content` is the form's answer, already shaped to its schema.
    pub fn answer_form(
        &self,
        request_id: &str,
        action: FormAction,
        content: Option<Value>,
    ) -> Result<(), CodexError> {
        let mut state = lock(&self.state);
        let request = state.take_pending(request_id, RequestKind::Form)?;
        let content = if action == FormAction::Accept {
            content
        } else {
            None
        };
        state.respond(
            &request,
            json!({ "action": action.as_str(), "content": content, "_meta": null }),
        );
        Ok(())
    }
}

impl State {
    pub(super) fn find_pending(
        &self,
        id: &str,
        kind: RequestKind,
    ) -> Result<&CodexRequest, CodexError> {
        self.pending
            .iter()
            .find(|request| request.id == id && request.kind == kind)
            .ok_or(CodexError::NotPending)
    }

    pub(super) fn take_pending(
        &mut self,
        id: &str,
        kind: RequestKind,
    ) -> Result<CodexRequest, CodexError> {
        let index = self
            .pending
            .iter()
            .position(|request| request.id == id && request.kind == kind)
            .ok_or(CodexError::NotPending)?;
        Ok(self.pending.remove(index))
    }
}
