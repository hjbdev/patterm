//! Turns: prompts and their receipts, steers, stops and failures.

use super::*;

impl State {
    pub(super) fn find_pending(&self, request_id: &str) -> Option<&(Value, AcpPending)> {
        self.pending
            .iter()
            .find(|(_, pending)| pending.request_id() == request_id)
    }

    pub(super) fn settle(&mut self, request_id: &str) {
        self.pending
            .retain(|(_, pending)| pending.request_id() != request_id);
        self.emit(AcpEvent::Closed {
            request_id: request_id.to_owned(),
        });
        self.background_activity();
        self.update_status();
    }

    // agy takes a prompt while its own background tools run, and queues one
    // sent during an unsolicited reply. Since 1.5 it keeps a turn open until
    // its background tasks and subagents finish, and a prompt sent into that
    // turn steers it. It refuses one while an approval waits. A steer waits
    // for the earlier prompt's receipt, which must not pass for its own, and
    // an unconfirmed Stop keeps input out.
    pub(super) fn accepts_prompt(&self) -> bool {
        !self.cancelling
            && self.pending.is_empty()
            && !self.configuring
            && (!self.active || (self.user_confirmed && self.admission.is_none()))
    }

    // A tool left running after its turn is not model work: a daemon can
    // outlive the session. Only fresh output or an approval keeps it working.
    pub(super) fn busy(&self) -> bool {
        self.active
            || self.background_quiet.is_some()
            || !self.pending.is_empty()
            || self.cancelling
    }

    pub(super) fn update_status(&mut self) {
        if self.loaded
            && !self.busy()
            && !self.configuring
            && !self.failed
            && !self.stopping
            && let Some(target) = self.pending_auto_managed.take()
        {
            self.sync_auto_mode_to(target, None);
        }
        let next = if self.failed {
            AcpStatus::Failed(self.status_detail.clone())
        } else if self
            .pending
            .iter()
            .any(|(_, pending)| matches!(pending, AcpPending::Permission { .. }))
        {
            AcpStatus::Permission
        } else if !self.pending.is_empty() {
            AcpStatus::Question
        } else if self.busy()
            || self.auto_mode_syncing
            || (self.configuring && self.pending_auto_managed.is_some())
        {
            AcpStatus::Working(if self.cancelling {
                Some(WorkingDetail::Stopping)
            } else if self.active {
                None
            } else if !self.running.is_empty() {
                Some(WorkingDetail::BackgroundTools)
            } else {
                Some(WorkingDetail::RecentActivity)
            })
        } else if self.loaded {
            AcpStatus::Idle
        } else {
            self.status.clone()
        };
        if next != self.status {
            self.status = next.clone();
            self.emit(AcpEvent::Status(next));
        }
    }

    // ACP has no stop reason for an unsolicited burst. Running tools and open
    // approvals outlive the quiet window; silence covers text alone.
    pub(super) fn background_activity(&mut self) {
        if !self.loaded || self.active || self.failed || self.cancelling || self.stopping {
            return;
        }
        let token = self.next_timer();
        self.background_quiet = Some(token);
        self.after(BACKGROUND_QUIET, move |state| {
            if state.background_quiet == Some(token) {
                state.background_quiet = None;
                state.update_status();
            }
        });
        self.update_status();
    }

    // Without a foreground turn ACP has no reply to confirm Stop. agy fails
    // each background tool it kills; an unsolicited reply has no signal at
    // all. Neither can leave a turn stuck, so this never fails the session.
    pub(super) fn stop_background(&mut self) -> Result<(), AcpError> {
        let params = json!({ "sessionId": self.session_id });
        self.write(&Message::notification("session/cancel", &params));
        self.cancel_pending();
        self.background_quiet = None;
        self.request_command_stops();
        if !self.running.is_empty() {
            self.cancelling = true;
            self.cancel_watching_tools = true;
            let token = self.next_timer();
            self.cancel_deadline = Some(token);
            self.after(CANCEL_TIMEOUT, move |state| {
                if state.cancel_deadline != Some(token) {
                    return;
                }
                for id in state.running.clone() {
                    state.stopped.insert(&id);
                }
                state.finish_tools(ToolEnd::Stopped, false);
                state.running.clear();
                state.finish_cancellation();
                state.update_status();
                state.emit(AcpEvent::Tasks);
            });
        }
        self.update_status();
        self.emit(AcpEvent::Tasks);
        Ok(())
    }

    pub(super) fn request_command_stops(&mut self) {
        for command in &mut self.commands {
            if self.running.contains(&command.id) {
                command.stop_requested = true;
            }
        }
    }

    pub(super) fn cancel_turn(&mut self) -> Result<(), AcpError> {
        let params = json!({ "sessionId": self.session_id });
        self.write(&Message::notification("session/cancel", &params));
        self.cancel_pending();
        self.cancelling = true;
        self.cancel_watching_tools = false;
        let token = self.next_timer();
        self.cancel_deadline = Some(token);
        self.after(CANCEL_TIMEOUT, move |state| {
            if state.cancel_deadline == Some(token) {
                let error = RpcFailure::transport(
                    "Antigravity did not confirm cancellation. Restart the agent before sending another message.",
                );
                state.fail(&error, true);
            }
        });
        self.update_status();
        Ok(())
    }

    pub(super) fn finish_cancellation(&mut self) {
        self.cancel_deadline = None;
        self.cancel_watching_tools = false;
        self.cancelling = false;
    }

    // Every open prompt goes back unanswered, as agy's protocol defines.
    pub(super) fn cancel_pending(&mut self) {
        for (rpc_id, pending) in std::mem::take(&mut self.pending) {
            let result = match pending {
                AcpPending::Permission { .. } => json!({ "outcome": { "outcome": "cancelled" } }),
                AcpPending::Form { .. } => json!({ "action": "cancel" }),
            };
            // agy's stdin may already be closed.
            self.write(&Message::result(&rpc_id, &result));
            self.emit(AcpEvent::Closed {
                request_id: pending.request_id().to_owned(),
            });
        }
    }

    pub(super) fn end_turn(&mut self, stop_reason: Option<&str>) {
        self.admit();
        if stop_reason == Some("cancelled") {
            self.finish_tools(ToolEnd::ResponseStopped, false);
        } else {
            self.finish_tools(ToolEnd::EndedBeforeStart, true);
        }
        if stop_reason != Some("cancelled") && self.cancelling && !self.running.is_empty() {
            // A natural end does not acknowledge Stop for tools still running.
            // Watch them, keeping the deadline.
            self.cancel_watching_tools = true;
        } else {
            self.finish_cancellation();
        }
        let notice = match stop_reason {
            Some("max_tokens") => Some(AcpNotice::StoppedAtTokenLimit),
            Some("max_turn_requests") => Some(AcpNotice::StoppedAtRequestLimit),
            Some("refusal") => Some(AcpNotice::Refused),
            _ => None,
        };
        if let Some(notice) = notice {
            self.emit(AcpEvent::Notice(notice));
        }
        self.active = false;
        self.echo = None;
        self.block = None;
        self.cancel_pending();
        if let Some(tracker) = &mut self.tracker {
            tracker.sync(false);
        }
        self.drain_tracker();
        self.check_session_layout();
        self.save_settings();
        if !self.stopping && !matches!(self.status, AcpStatus::Failed(_)) {
            self.update_status();
            if !self.running.is_empty() {
                self.emit(AcpEvent::Tasks);
            }
        }
    }

    // A session's own files appear with its first input; once a turn has
    // ended they should be there.
    pub(super) fn check_session_layout(&mut self) {
        if self.layout_checked || self.session_id.is_empty() {
            return;
        }
        self.layout_checked = true;
        let logs = self
            .launch
            .brain
            .join(&self.session_id)
            .join(".system_generated")
            .join("logs");
        for (name, affected) in [
            ("transcript.jsonl", "subagents"),
            ("transcript_full.jsonl", "prompt receipts"),
        ] {
            if !logs.join(name).is_file() {
                tracing::error!(
                    "Antigravity wrote no brain/<id>/.system_generated/logs/{name} for this session; agy may have changed its layout, so {affected} will not work"
                );
            }
        }
    }

    pub(super) fn fail(&mut self, error: &RpcFailure, fatal: bool) {
        self.receipt = None;
        if let Some((_, admission)) = self.admission.take() {
            // An RPC error is a definitive rejection. Losing the pipe after
            // dispatch cannot prove whether agy already did the work.
            let _ = admission.send(Err(if error.transport {
                AcpError::Uncertain(Some(error.message.clone()))
            } else {
                AcpError::Rejected(error.message.clone())
            }));
        }
        self.finish_cancellation();
        self.background_quiet = None;
        self.failed = fatal;
        for (_, pending) in std::mem::take(&mut self.pending) {
            self.emit(AcpEvent::Closed {
                request_id: pending.request_id().to_owned(),
            });
        }
        self.finish_tools(ToolEnd::Failed(error.message.clone()), false);
        self.status_detail.clone_from(&error.message);
        self.status = AcpStatus::Failed(error.message.clone());
        self.emit(AcpEvent::Status(self.status.clone()));
        self.emit(AcpEvent::Tasks);
    }

    pub(super) fn admit(&mut self) {
        // Assistant output and tool requests can belong to background work.
        // Only evidence tied to this input, or its own RPC reply, counts.
        self.receipt = None;
        if let Some(echo) = self.echo.clone()
            && !self.user_confirmed
        {
            self.user_confirmed = true;
            self.deliveries.insert(&echo.client_message_id);
            self.emit(AcpEvent::PromptAdmitted {
                client_message_id: echo.client_message_id,
                text: echo.text,
            });
            // A late receipt opens the turn to steering; every status lets
            // held input retry, and nothing else announces this.
            if self.active && self.admission.is_none() {
                self.emit(AcpEvent::Status(self.status.clone()));
            }
        }
        if let Some((_, admission)) = self.admission.take() {
            let _ = admission.send(Ok(()));
        }
    }

    pub(super) fn send_prompt(
        &mut self,
        client_message_id: String,
        text: String,
        prompt: Vec<ContentBlock>,
    ) -> Result<Option<oneshot::Receiver<Result<(), AcpError>>>, AcpError> {
        self.ready()?;
        if self.deliveries.contains(&client_message_id) {
            return Ok(None);
        }
        if !self.accepts_prompt() {
            return Err(AcpError::Busy);
        }
        if prompt.is_empty() {
            return Err(AcpError::EmptyPrompt);
        }
        let was_working = matches!(self.status, AcpStatus::Working(_));
        let joined = self.active.then(|| Joined {
            turn: self.current_turn,
            echo: self.echo.clone(),
            plain: self.plain_text_prompt,
        });
        self.turn_seq += 1;
        let turn = self.turn_seq;
        self.current_turn = turn;
        self.open_turns.insert(turn);
        self.background_quiet = None;
        self.active = true;
        self.cancelling = false;
        self.status_detail.clear();
        self.block = None;
        self.user_confirmed = false;
        self.echo = Some(Echo {
            client_message_id: client_message_id.clone(),
            text: text.clone(),
        });
        let (sender, receiver) = oneshot::channel();
        let token = self.next_timer();
        self.admission = Some((token, sender));
        self.after(ADMISSION_TIMEOUT, move |state| {
            if state
                .admission
                .as_ref()
                .is_some_and(|(current, _)| *current == token)
                && let Some((_, admission)) = state.admission.take()
            {
                let _ = admission.send(Err(AcpError::Uncertain(None)));
            }
        });
        // Text alone cannot confirm references or attachments. Inline images
        // are recorded in agy's transcript receipt; references and text files
        // are not, so those wait for the ACP reply.
        let leads_with_text =
            matches!(prompt.first(), Some(ContentBlock::Text(first)) if first.text == text);
        let images: Option<Vec<String>> = prompt[1..]
            .iter()
            .map(|part| match part {
                ContentBlock::Image(image) => Some(image.mime_type.clone()),
                _ => None,
            })
            .collect();
        self.plain_text_prompt = leads_with_text && prompt.len() == 1;
        self.receipt = match images {
            Some(images) if leads_with_text => {
                Receipt::new(&self.launch.brain, &self.session_id, &text, images)
            }
            _ => None,
        };
        self.emit(AcpEvent::PromptSent { client_message_id });
        self.update_status();
        if was_working {
            self.last_turn_boundary_at = Some(SystemTime::now());
            self.emit(AcpEvent::TurnBoundary);
        }
        // A turn changes what Stop on a background command does.
        if !self.running.is_empty() {
            self.emit(AcpEvent::Tasks);
        }
        // The result arrives only at turn end; permissions and cancellation
        // keep flowing meanwhile.
        let params = json!({ "sessionId": self.session_id, "prompt": prompt });
        self.send_request(
            "session/prompt",
            &params,
            None,
            Waiter::Apply(Box::new(move |state, outcome| {
                state.prompt_ended(turn, joined, outcome)
            })),
        );
        self.usage.last_model_activity_at = Some(SystemTime::now());
        Ok(Some(receiver))
    }

    pub(super) fn prompt_ended(
        &mut self,
        turn: u64,
        joined: Option<Joined>,
        outcome: Result<Value, RpcFailure>,
    ) {
        self.open_turns.remove(&turn);
        match outcome {
            Ok(result) => {
                if self.failed || self.stopping {
                    return;
                }
                if let Some(usage) = result.get("usage") {
                    let add = |total: Option<u64>, key: &str| {
                        Some(
                            total.unwrap_or(0)
                                + usage.get(key).and_then(Value::as_u64).unwrap_or(0),
                        )
                    };
                    self.usage.input_tokens = add(self.usage.input_tokens, "inputTokens");
                    self.usage.output_tokens = add(self.usage.output_tokens, "outputTokens");
                    self.emit(AcpEvent::Usage);
                }
                // A steer ends the prompt it joined with end_turn while the
                // work goes on.
                if turn == self.current_turn {
                    let stop_reason = result
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    self.end_turn(stop_reason.as_deref());
                }
            }
            Err(error) => {
                if self.failed || self.stopping {
                    if turn == self.current_turn {
                        self.active = false;
                        self.echo = None;
                    }
                    return;
                }
                // agy refuses a steer that races an approval request. The
                // turn it would have joined goes on, and the message waits
                // like any other.
                if let Some(joined) = joined
                    && turn == self.current_turn
                    && self.admission.is_some()
                    && !error.transport
                {
                    self.receipt = None;
                    if let Some((_, admission)) = self.admission.take() {
                        let _ = admission.send(Err(AcpError::Busy));
                    }
                    self.current_turn = joined.turn;
                    self.echo = joined.echo;
                    self.user_confirmed = true;
                    self.plain_text_prompt = joined.plain;
                    if !self.open_turns.contains(&joined.turn) {
                        self.end_turn(None);
                    }
                    return;
                }
                if turn != self.current_turn {
                    return;
                }
                self.active = false;
                self.echo = None;
                self.cancel_pending();
                self.fail(&error, error.transport);
            }
        }
    }

    pub(super) fn tick(&mut self) {
        if let Some(receipt) = &mut self.receipt {
            match receipt.poll() {
                Some(true) => self.admit(),
                Some(false) => self.receipt = None,
                None => {}
            }
        }
        if self.last_sync.elapsed() >= SUBAGENT_POLL
            && let Some(tracker) = &mut self.tracker
            && tracker.needs_poll()
        {
            self.last_sync = Instant::now();
            tracker.sync(false);
            self.drain_tracker();
        }
    }

    pub(super) fn drain_tracker(&mut self) {
        let Some(tracker) = &mut self.tracker else {
            return;
        };
        let (events, tasks_changed) = tracker.take();
        for event in events {
            self.emit(AcpEvent::Subagent(event));
        }
        if tasks_changed {
            self.emit(AcpEvent::Tasks);
        }
    }
}
