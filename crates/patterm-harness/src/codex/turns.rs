//! Prompts, their delivery, and interrupts.

use super::*;

impl CodexDriver {
    /// Starts a turn, or steers the running one. Returns the turn's id.
    pub async fn prompt(&self, mut prompt: CodexPrompt) -> Result<String, CodexError> {
        if prompt.text.is_empty() && prompt.images.is_empty() {
            return Err(CodexError::Empty);
        }
        let (settings, remote) = {
            let state = lock(&self.state);
            (state.settings.clone(), state.remote.clone())
        };
        if remote.is_some() && !prompt.images.is_empty() {
            return Err(CodexError::SandboxPolicy(
                "Local host image attachments are not supported in Sprites sandboxes".into(),
            ));
        }
        // A collaboration mode must name a model; its settings take
        // precedence over the turn's. Null instructions keep Codex's own.
        let mode_model = match &settings.model {
            Some(model) => Some(model.clone()),
            None => self.default_model().await,
        };
        match prompt.guard.as_mut().map(|guard| guard()) {
            None => {}
            Some(Admission::Send(text)) => prompt.text = text,
            Some(Admission::Dropped) => return Err(CodexError::Withdrawn),
            Some(Admission::Revoked) => return Err(CodexError::Revoked),
        }
        let mut input = Vec::new();
        if !prompt.text.is_empty() {
            input.push(json!({ "type": "text", "text": prompt.text, "text_elements": [] }));
        }
        input.extend(
            prompt
                .images
                .iter()
                .map(|path| json!({ "type": "localImage", "path": path })),
        );
        if input.is_empty() {
            return Err(CodexError::Withdrawn);
        }
        let thread_id = self.thread_id();
        if let Some(remote) = &remote {
            self.assert_remote_ready(&remote.environment_id).await?;
            self.assert_thread_remote_environment(&thread_id, remote)
                .await?;
        }
        let reviewer = if settings.auto_approval_managed {
            "user"
        } else {
            "auto_review"
        };
        let mut params = json!({
            "threadId": thread_id,
            "input": input,
            "approvalPolicy": "on-request",
            "approvalsReviewer": reviewer,
        });
        if let Some(remote) = &remote {
            params["sandboxPolicy"] = start::workspace_write_policy(&remote.remote_cwd);
            params["environments"] = json!([{
                "environmentId": remote.environment_id,
                "cwd": remote.remote_cwd,
            }]);
        }
        if let Some(model) = &settings.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &settings.effort {
            params["effort"] = json!(effort);
        }
        if settings.service_tier_explicit
            && let Some(tier) = &settings.service_tier
        {
            params["serviceTier"] = json!(tier);
        }
        if let Some(model) = mode_model {
            params["collaborationMode"] = json!({
                "mode": settings.mode.as_str(),
                "settings": {
                    "model": model,
                    "reasoning_effort": settings.effort,
                    "developer_instructions": null,
                },
            });
        }
        if let Some(id) = &prompt.client_message_id {
            params["clientUserMessageId"] = json!(id);
        }
        let reply = self.call("turn/start", params).await.map_err(|failure| {
            if failure.definitive
                && let Some(kind) = not_steerable(&failure.message)
            {
                return CodexError::Busy {
                    kind,
                    message: failure.message,
                };
            }
            failure.into_error()
        })?;
        let Some(turn) = reply["turn"]["id"].as_str() else {
            return Err(CodexError::NoTurnStarted);
        };
        lock(&self.state).turn_accepted(turn);
        Ok(turn.to_owned())
    }

    /// Whether app-server admitted a prompt whose `turn/start` reply was
    /// lost. The window read can prove admission, never its absence.
    pub async fn delivery(&self, client_message_id: &str) -> Result<Delivery, CodexError> {
        let page = self.items(&self.thread_id(), MESSAGE_WINDOW, None).await?;
        let admitted = page.items.iter().any(|entry| {
            entry["item"]["type"] == "userMessage" && entry["item"]["clientId"] == client_message_id
        });
        Ok(if admitted {
            Delivery::Accepted
        } else {
            Delivery::Unknown
        })
    }

    pub async fn interrupt(&self) -> Result<(), CodexError> {
        let thread = self.thread_id();
        let Some(turn) = self.started_turn(&thread).await else {
            return Ok(());
        };
        self.call(
            "turn/interrupt",
            json!({ "threadId": thread, "turnId": turn }),
        )
        .await
        .map(drop)
        .map_err(RpcFailure::into_error)
    }

    /// Stops a subagent thread the agent started by interrupting its turn.
    pub async fn interrupt_subagent(&self, thread_id: &str) -> Result<(), CodexError> {
        if !lock(&self.state).threads.is_descendant(thread_id) {
            return Err(CodexError::NotSubagent);
        }
        let Some(turn) = self.started_turn(thread_id).await else {
            return Err(CodexError::SubagentIdle);
        };
        self.call(
            "turn/interrupt",
            json!({ "threadId": thread_id, "turnId": turn }),
        )
        .await
        .map(drop)
        .map_err(RpcFailure::into_error)
    }

    pub(super) async fn default_model(&self) -> Option<String> {
        let models = self.models().await.ok()?;
        let list = models["data"].as_array()?;
        let model = list
            .iter()
            .find(|model| model["isDefault"] == true)
            .or(list.first())?;
        model["id"]
            .as_str()
            .or(model["model"].as_str())
            .map(str::to_owned)
    }

    // The thread's active turn once app-server has announced it.
    pub(super) async fn started_turn(&self, thread_id: &str) -> Option<String> {
        let waiting = {
            let mut state = lock(&self.state);
            let turn = state.threads.active_turn(thread_id)?.to_owned();
            if state.threads.started(&turn) {
                return Some(turn);
            }
            state.threads.wait_for_start(&turn)
        };
        let _ = tokio::time::timeout(TURN_START_WAIT, waiting).await;
        lock(&self.state)
            .threads
            .active_turn(thread_id)
            .map(str::to_owned)
    }
}

impl State {
    // An accepted turn runs from now, though its turn/started may still be
    // on its way, so a snapshot read right after a send never says idle.
    pub(super) fn turn_accepted(&mut self, turn: &str) {
        let thread = self.thread_id.clone();
        self.threads.set_active_turn(&thread, Some(turn));
        if self.threads.active_turn(&thread) == Some(turn)
            && !matches!(
                self.own.0,
                CodexStatus::Working | CodexStatus::Permission | CodexStatus::Question
            )
        {
            self.own = (CodexStatus::Working, None);
            self.update_status(false);
        }
    }
}

// Codex rejects input while a compaction or review turn runs, and says so
// only in the message: `failed to submit turn input: ActiveTurnNotSteerable
// { turn_kind: Compact }`.
pub(super) fn not_steerable(message: &str) -> Option<String> {
    let rest = message.split("ActiveTurnNotSteerable").nth(1)?;
    let rest = rest.trim_start().strip_prefix('{')?.trim_start();
    let rest = rest.strip_prefix("turn_kind:")?.trim_start();
    let kind: String = rest
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    (!kind.is_empty()).then(|| kind.to_lowercase())
}
