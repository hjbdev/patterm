//! Opening or loading the session, and the controls saved for resume.

use super::*;

pub(super) fn is_xhigh(value: &str) -> bool {
    ["xhigh", "extra_high", "extra-high", "extra high"]
        .iter()
        .any(|alias| value.eq_ignore_ascii_case(alias))
}

// Older sessions may have saved a display name. Exact IDs win even if
// another option uses the same label. Never guess between two matches.
fn reasoning_id<'a>(level: &'a Value, wanted: &str) -> Option<&'a str> {
    if let Some(id) = option_values(level).find(|id| *id == wanted) {
        return Some(id);
    }
    let mut matches = option_entries(level).filter_map(|entry| {
        let id = entry["value"].as_str()?;
        let named = entry["name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(wanted));
        (named || (is_xhigh(wanted) && is_xhigh(id))).then_some(id)
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

impl State {
    pub(super) fn option(&self, id: &str) -> Option<&Value> {
        self.options
            .iter()
            .find(|option| option.get("id").and_then(Value::as_str) == Some(id))
    }

    pub(super) fn take_options(&mut self, result: &Value) {
        if let Some(options) = result.get("configOptions").and_then(Value::as_array) {
            self.options.clone_from(options);
            if let Some(level) = self.options.iter_mut().find(|o| o["id"] == "thought_level")
                && let Some(current) = current_value(level)
                && let Some(id) = reasoning_id(level, current)
                && id != current
            {
                level["currentValue"] = Value::String(id.to_owned());
            }
        }
    }

    pub(super) fn configured(
        &mut self,
        id: &str,
        value: String,
        result: Result<Value, RpcFailure>,
    ) -> Result<(), AcpError> {
        self.configuring = false;
        let outcome = match result {
            Ok(result) => {
                self.take_options(&result);
                if id == "model" {
                    self.model = Some(value);
                }
                self.emit(AcpEvent::Controls);
                let policy = self.mcp_policy;
                if let Err(error) = self.remember_settings(policy) {
                    self.warn_settings(&error);
                    Err(AcpError::SettingNotSaved)
                } else {
                    Ok(())
                }
            }
            Err(error) => Err(if error.transport {
                AcpError::SettingUnconfirmed
            } else {
                AcpError::Rejected(error.message)
            }),
        };
        self.update_status();
        outcome
    }

    pub(super) fn remember_settings(&mut self, policy: McpPolicy) -> std::io::Result<()> {
        let value = |id: &str| self.option(id).and_then(current_value).map(str::to_owned);
        let (mode, mcp_policy) = if self.auto_approval_managed {
            // Preserve the user's saved native mode and MCP policy on disk
            // while Patterm Auto mode manages approvals.
            let prev = self.saved.as_ref();
            (
                prev.and_then(|saved| saved.mode.clone()),
                prev.and_then(|saved| saved.mcp_policy).or(Some(policy)),
            )
        } else {
            (value("mode"), Some(policy))
        };
        let controls = SavedControls {
            model: Some(value("model").or(self.model.clone())),
            reasoning: Some(value("thought_level")),
            mode,
            mcp_policy,
        };
        if self.saved.as_ref() == Some(&controls) {
            return Ok(());
        }
        settings::write(&self.launch.settings_directory, &self.session_id, &controls)?;
        self.saved = Some(controls);
        if std::mem::take(&mut self.save_warning) {
            self.emit(AcpEvent::Notice(AcpNotice::SettingsSavedAgain));
        }
        Ok(())
    }

    pub(super) fn warn_settings(&mut self, error: &std::io::Error) {
        self.save_warning = true;
        let code = error
            .raw_os_error()
            .map(|code| code.to_string())
            .or_else(|| Some(format!("{:?}", error.kind())));
        self.emit(AcpEvent::Notice(AcpNotice::SettingsNotSaved { code }));
    }

    /// Sends a `session/set_config_option` for `mode` to align the live ACP
    /// session with `target`, updating `auto_approval_managed` only once native
    /// confirmation succeeds and without overwriting saved mode on disk.
    pub(super) fn sync_auto_mode_to(
        &mut self,
        target: bool,
        notify: Option<tokio::sync::oneshot::Sender<Result<bool, super::AcpError>>>,
    ) {
        let current = self
            .option("mode")
            .and_then(current_value)
            .map(str::to_owned);
        let wanted = if target {
            if current.as_deref() == Some("plan") {
                "plan".to_owned()
            } else {
                "default".to_owned()
            }
        } else {
            self.saved
                .as_ref()
                .and_then(|saved| saved.mode.clone())
                .unwrap_or_else(|| "auto".to_owned())
        };
        if current.as_deref() == Some(wanted.as_str()) {
            if self.auto_approval_managed != target {
                self.auto_approval_managed = target;
                self.emit(AcpEvent::Controls);
            }
            if let Some(tx) = notify {
                let _ = tx.send(Ok(true));
            }
            return;
        }
        let offered = self
            .option("mode")
            .is_some_and(|option| option_values(option).any(|value| value == wanted));
        if !offered {
            self.emit(AcpEvent::Controls);
            if let Some(tx) = notify {
                let _ = tx.send(Err(super::AcpError::SettingUnconfirmed));
            }
            return;
        }
        self.configuring = true;
        self.inflight_auto_managed = Some(target);
        if notify.is_none() {
            self.auto_mode_syncing = true;
        }
        let params = json!({
            "sessionId": self.session_id,
            "configId": "mode",
            "value": wanted,
        });
        let wanted_check = wanted;
        let apply = move |state: &mut State, result: Result<Value, RpcFailure>| {
            state.configuring = false;
            state.inflight_auto_managed = None;
            state.auto_mode_syncing = false;
            match result {
                Ok(result) => {
                    state.take_options(&result);
                    let confirmed = state
                        .option("mode")
                        .and_then(current_value)
                        .is_some_and(|v| v == wanted_check);
                    if confirmed {
                        state.auto_approval_managed = target;
                    }
                    state.emit(AcpEvent::Controls);
                    state.update_status();
                    if let Some(tx) = notify {
                        let _ = tx.send(if confirmed {
                            Ok(true)
                        } else {
                            Err(super::AcpError::SettingUnconfirmed)
                        });
                    }
                }
                Err(_) => {
                    state.emit(AcpEvent::Controls);
                    state.update_status();
                    if let Some(tx) = notify {
                        let _ = tx.send(Err(super::AcpError::SettingUnconfirmed));
                    }
                }
            }
        };
        self.send_request(
            "session/set_config_option",
            &params,
            Some(CONFIGURE_TIMEOUT),
            Waiter::Apply(Box::new(apply)),
        );
    }

    pub(super) fn save_settings(&mut self) {
        let policy = self.mcp_policy;
        if let Err(error) = self.remember_settings(policy) {
            self.warn_settings(&error);
        }
    }
}

pub(super) async fn call(
    shared: &Arc<Mutex<State>>,
    method: &str,
    params: Value,
) -> Result<Value, RpcFailure> {
    let receiver = lock(shared).request(method, params, Some(DEFAULT_RPC_TIMEOUT));
    receiver
        .await
        .unwrap_or_else(|_| Err(RpcFailure::transport("ACP host stopped")))
}

// Opens or loads the session, then restores the controls `session/load`
// does not: model, reasoning and mode.
pub(super) async fn open_session(shared: &Arc<Mutex<State>>) -> Result<(), RpcFailure> {
    let launch = lock(shared).launch.clone();
    let init = call(
        shared,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": { "elicitation": { "form": {}, "url": {} } },
            "clientInfo": { "name": "Patterm", "version": "0.9.0-beta.16" },
        }),
    )
    .await?;
    if init.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
        return Err(RpcFailure::agent("Unsupported ACP protocol version"));
    }
    let capabilities = init.get("agentCapabilities").cloned().unwrap_or_default();
    let either = |camel: &str, snake: &str| {
        capabilities
            .pointer(camel)
            .or_else(|| capabilities.pointer(snake))
            .cloned()
    };
    let native_close = either("/sessionCapabilities/close", "/session_capabilities/close")
        .is_some_and(|close| truthy(&close));
    let supports_context =
        capabilities.pointer("/_meta/antigravity/systemPrompt/append") == Some(&Value::Bool(true));
    // Never silently drop Patterm's identity and safety context.
    if !launch.context.is_empty() && !supports_context {
        return Err(RpcFailure::agent(
            "This ACP agent does not support appending Patterm system context",
        ));
    }
    let mut params = json!({ "cwd": launch.cwd, "mcpServers": launch.mcp_servers });
    if supports_context {
        params["_meta"] =
            json!({ "antigravity": { "systemPrompt": { "append": launch.context } } });
    }
    let method = match &launch.resume_id {
        Some(resume_id) => {
            if !either("/loadSession", "/load_session").is_some_and(|load| truthy(&load)) {
                return Err(RpcFailure::agent("This ACP agent cannot load sessions"));
            }
            params["sessionId"] = json!(resume_id);
            "session/load"
        }
        None => "session/new",
    };
    let session = call(shared, method, params).await?;

    let (session_id, saved) = {
        let mut state = lock(shared);
        state.native_close = native_close;
        let session_id = session
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(launch.resume_id.clone());
        let Some(session_id) = session_id.filter(|id| !id.is_empty()) else {
            return Err(RpcFailure::agent("ACP agent returned no session id"));
        };
        state.session_id.clone_from(&session_id);
        state.options.clear();
        state.take_options(&session);
        state.model = session
            .pointer("/models/currentModelId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let (saved, migrated) = if launch.resume_id.is_some() {
            match settings::read_resume(&launch.settings_directory, &session_id) {
                Ok(loaded) => loaded,
                Err(error) => {
                    // Fail closed, so a resumed Auto session cannot silently
                    // auto-approve MCP calls after an Ask policy was lost.
                    state.emit(AcpEvent::Notice(AcpNotice::SettingsUnreadable(
                        error.to_string(),
                    )));
                    (
                        SavedControls {
                            mcp_policy: Some(McpPolicy::Ask),
                            ..SavedControls::default()
                        },
                        false,
                    )
                }
            }
        } else {
            (SavedControls::default(), false)
        };
        // A legacy per-session file is copied into the stable directory by
        // save_settings below.
        state.saved = (!migrated).then(|| saved.clone());
        state.mcp_policy = saved.mcp_policy.unwrap_or_default();
        (session_id, saved)
    };

    let restore = launch.restore_saved_settings;
    let model_from_saved = (restore || launch.model.is_none()) && saved.model.is_some();
    let wanted_model = if restore && saved.model.is_some() {
        saved.model.clone().flatten()
    } else {
        launch.model.clone().or(saved.model.clone().flatten())
    };
    // A combined model id can choose its own effort (flash-low, say); saved
    // effort must not undo that choice at resume.
    let reasoning_from_saved = (restore || (launch.reasoning.is_none() && launch.model.is_none()))
        && saved.reasoning.is_some();
    let wanted_reasoning = if restore && saved.reasoning.is_some() {
        saved.reasoning.clone().flatten()
    } else {
        launch.reasoning.clone().or(if launch.model.is_some() {
            None
        } else {
            saved.reasoning.clone().flatten()
        })
    };

    if let Some(wanted) = wanted_model {
        let (current, offered) = {
            let state = lock(shared);
            let option = state.option("model");
            (
                option
                    .and_then(current_value)
                    .map(str::to_owned)
                    .or(state.model.clone()),
                option.is_some_and(|option| option_values(option).any(|value| value == wanted)),
            )
        };
        if current.as_deref() != Some(&wanted) {
            let set = if offered {
                call(
                    shared,
                    "session/set_config_option",
                    json!({ "sessionId": session_id, "configId": "model", "value": wanted }),
                )
                .await
            } else {
                call(
                    shared,
                    "session/set_model",
                    json!({ "sessionId": session_id, "modelId": wanted }),
                )
                .await
            };
            let mut state = lock(shared);
            match set {
                Ok(result) => {
                    state.take_options(&result);
                    state.model = Some(wanted);
                }
                Err(error) if !model_from_saved => return Err(error),
                Err(_) => state.emit(AcpEvent::Notice(AcpNotice::SavedModelUnavailable(wanted))),
            }
        }
    }
    if let Some(mut wanted) = wanted_reasoning {
        let (current, offered) = {
            let state = lock(shared);
            let option = state.option("thought_level");
            let resolved = option.and_then(|level| reasoning_id(level, &wanted));
            if let Some(id) = resolved {
                wanted = id.to_owned();
            }
            (
                option.and_then(current_value).map(str::to_owned),
                option.is_none() || resolved.is_some(),
            )
        };
        if current.as_deref() != Some(&wanted) {
            if offered {
                let set =
                    call(shared, "session/set_config_option", json!({ "sessionId": session_id, "configId": "thought_level", "value": wanted }))
                        .await;
                let mut state = lock(shared);
                match set {
                    Ok(result) => state.take_options(&result),
                    Err(error) if !reasoning_from_saved => return Err(error),
                    Err(_) => state.emit(AcpEvent::Notice(AcpNotice::SavedReasoningNotRestored(
                        wanted,
                    ))),
                }
            } else if reasoning_from_saved {
                lock(shared).emit(AcpEvent::Notice(AcpNotice::SavedReasoningNotOffered(
                    wanted,
                )));
            }
        }
    }
    let managed = {
        let mut state = lock(shared);
        state
            .pending_auto_managed
            .take()
            .unwrap_or(state.auto_approval_managed)
    };
    let wanted_mode = if managed {
        if saved.mode.as_deref() == Some("plan") {
            "plan".to_owned()
        } else {
            "default".to_owned()
        }
    } else {
        saved.mode.clone().unwrap_or_else(|| "auto".into())
    };
    let (current, offered) = {
        let state = lock(shared);
        let option = state.option("mode");
        (
            option.and_then(current_value).map(str::to_owned),
            option.is_some_and(|option| option_values(option).any(|value| value == wanted_mode)),
        )
    };
    if !offered {
        let mut state = lock(shared);
        if managed && current.as_deref() != Some(wanted_mode.as_str()) {
            state.auto_approval_managed = false;
        }
        state.emit(AcpEvent::Notice(AcpNotice::ModeNotOffered(wanted_mode)));
    } else if current.as_deref() != Some(&wanted_mode) {
        let result = call(
            shared,
            "session/set_config_option",
            json!({ "sessionId": session_id, "configId": "mode", "value": wanted_mode }),
        )
        .await?;
        let mut state = lock(shared);
        state.take_options(&result);
        let confirmed = state
            .option("mode")
            .and_then(current_value)
            .is_some_and(|v| v == wanted_mode);
        if confirmed {
            state.auto_approval_managed = managed;
        } else if managed {
            state.auto_approval_managed = false;
        }
    } else {
        lock(shared).auto_approval_managed = managed;
    }

    let mut state = lock(shared);
    if launch.mcp_servers.len() > 1 {
        state.emit(AcpEvent::Notice(AcpNotice::ManyMcpServers));
    }
    state.save_settings();
    check_brain(&launch.brain, &session_id, launch.resume_id.is_some());
    let mut tracker = Tracker::new(&launch.brain, &session_id);
    tracker.sync(true);
    state.tracker = Some(tracker);
    state.drain_tracker();
    state.loaded = true;
    state.block = None;
    state.emit(AcpEvent::Controls);
    state.update_status();
    Ok(())
}

// Prompt receipts and subagent progress come from agy's private files, not
// the protocol. Say so loudly when the layout is not where it was.
pub(super) fn check_brain(brain: &std::path::Path, session_id: &str, resumed: bool) {
    if !brain.is_dir() {
        tracing::error!(path = %brain.display(), "Antigravity's brain directory is missing; prompt receipts and subagents will not work");
    } else if resumed
        && !brain
            .join(session_id)
            .join(".system_generated")
            .join("logs")
            .is_dir()
    {
        tracing::error!(
            "Antigravity's brain/<id>/.system_generated/logs layout is missing for a resumed session; agy may have changed it"
        );
    }
}

pub(super) fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
}

pub(super) fn current_value(option: &Value) -> Option<&str> {
    option.get("currentValue").and_then(Value::as_str)
}

// Option values, flattening grouped options.
pub(super) fn option_values(option: &Value) -> impl Iterator<Item = &str> {
    option_entries(option).filter_map(|entry| entry["value"].as_str())
}

pub(super) fn option_entries(option: &Value) -> impl Iterator<Item = &Value> {
    option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|entry| {
            entry["options"]
                .as_array()
                .map_or_else(|| std::slice::from_ref(entry), Vec::as_slice)
        })
}
