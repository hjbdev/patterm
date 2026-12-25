//! Settings, memory, goals and thread commands.

use super::*;

impl CodexDriver {
    /// Takes effect from the next turn.
    pub fn configure(&self, setting: CodexSetting) {
        let settings = &mut lock(&self.state).settings;
        match setting {
            CodexSetting::Model(model) => {
                settings.model = Some(model);
                settings.effort = None;
            }
            CodexSetting::Effort(effort) => settings.effort = Some(effort),
            CodexSetting::ServiceTier(tier) => {
                settings.service_tier = Some(tier);
                settings.service_tier_explicit = true;
            }
            CodexSetting::Mode(mode) => settings.mode = mode,
        }
    }

    /// A hidden developer message Codex keeps in the thread, for memory and
    /// changed instructions. `full_memory` marks text carrying the whole
    /// memory, which settles a compaction.
    pub async fn inject(&self, text: &str, full_memory: bool) -> Result<(), CodexError> {
        let was_stale = {
            let mut state = lock(&self.state);
            let stale = state.memory_stale;
            if full_memory {
                state.memory_stale = false;
            }
            stale
        };
        let params = json!({
            "threadId": self.thread_id(),
            "items": [{ "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": text }] }],
        });
        let result = self.call("thread/inject_items", params).await;
        if result.is_err() && full_memory && was_stale {
            lock(&self.state).memory_stale = true;
        }
        result.map(drop).map_err(RpcFailure::into_error)
    }

    pub async fn set_goal(&self, objective: &str) -> Result<Value, CodexError> {
        self.thread_call(
            "thread/goal/set",
            json!({ "objective": objective, "status": "active", "origin": "user" }),
        )
        .await
    }

    pub async fn goal_action(&self, action: GoalAction) -> Result<Value, CodexError> {
        match action {
            GoalAction::Clear => {
                self.thread_call("thread/goal/clear", json!({ "origin": "user" }))
                    .await
            }
            GoalAction::Pause | GoalAction::Resume => {
                let status = if action == GoalAction::Pause {
                    "paused"
                } else {
                    "active"
                };
                self.thread_call(
                    "thread/goal/set",
                    json!({ "status": status, "origin": "user" }),
                )
                .await
            }
        }
    }

    pub async fn compact(&self) -> Result<Value, CodexError> {
        self.thread_call("thread/compact/start", json!({})).await
    }

    pub async fn review(&self, target: ReviewTarget) -> Result<Value, CodexError> {
        let remote = lock(&self.state).remote.clone();
        if let Some(remote) = &remote {
            self.assert_remote_ready(&remote.environment_id).await?;
            self.assert_thread_remote_environment(&self.thread_id(), remote)
                .await?;
        }
        let target = match target {
            ReviewTarget::UncommittedChanges => json!({ "type": "uncommittedChanges" }),
            ReviewTarget::BaseBranch(branch) => json!({ "type": "baseBranch", "branch": branch }),
            ReviewTarget::Commit(sha) => json!({ "type": "commit", "sha": sha, "title": null }),
            ReviewTarget::Custom(instructions) => {
                json!({ "type": "custom", "instructions": instructions })
            }
        };
        let params = json!({ "target": target, "delivery": "inline" });
        self.thread_call("review/start", params).await
    }

    pub async fn rename(&self, name: &str) -> Result<Value, CodexError> {
        self.thread_call("thread/name/set", json!({ "name": name }))
            .await
    }

    /// Runs a command outside the sandbox. Disabled for remote Sprites sandboxes.
    pub async fn shell(&self, command: &str) -> Result<Value, CodexError> {
        if lock(&self.state).remote.is_some() {
            return Err(CodexError::SandboxPolicy(
                "Host /shell is disabled in Sprites sandboxes".into(),
            ));
        }
        self.thread_call("thread/shellCommand", json!({ "command": command }))
            .await
    }

    /// Removes the latest turn from the history; files are not reverted.
    pub async fn undo(&self) -> Result<Value, CodexError> {
        let turn = self.latest_turn().await?;
        let Some(id) = turn["id"].as_str() else {
            return Err(CodexError::NoTurn);
        };
        if turn["status"] == "inProgress" {
            return Err(CodexError::TurnRunning);
        }
        self.thread_call("thread/revert", json!({ "beforeTurnId": id }))
            .await
    }

    /// The thread's name, set natively from any client. Codex generates none.
    pub async fn title(&self) -> Result<Option<String>, CodexError> {
        let thread = self.read_thread(&self.thread_id()).await?;
        Ok(thread["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned))
    }

    /// When the agent last worked: now while a turn runs, else when its
    /// latest turn started.
    pub async fn last_activity(&self) -> Result<Option<SystemTime>, CodexError> {
        let turn = self.latest_turn().await?;
        if turn["status"] == "inProgress" {
            return Ok(Some(SystemTime::now()));
        }
        Ok(turn["startedAt"]
            .as_u64()
            .map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)))
    }

    /// `model/list`, read once: the catalogue is fixed for one app-server.
    pub async fn models(&self) -> Result<Value, CodexError> {
        if let Some(models) = lock(&self.state).models.clone() {
            return Ok(models);
        }
        let models = self
            .call("model/list", json!({ "includeHidden": false }))
            .await
            .map_err(RpcFailure::into_error)?;
        lock(&self.state).models = Some(models.clone());
        Ok(models)
    }

    /// The service tier app-server was configured with, such as a preset's
    /// launch override.
    pub async fn config_tier(&self) -> Option<String> {
        let config = self.call("config/read", json!({})).await.ok()?;
        config["config"]["service_tier"].as_str().map(str::to_owned)
    }
}
