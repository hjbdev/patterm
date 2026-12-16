//! OpenCode sessions in the harness host, sharing one daemon client: the
//! launch, prompt, control and reply handling OpenCodeServerService did
//! around its projection.

pub(super) mod shared;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use patterm_harness::opencode::{
    self, GoalAction, MemoryUpdate, OpenCodeError, OpenCodeEvent, OpenCodeProjection,
    OpenCodeSession, OpenCodeSetting, PromptFile, QueueAction, SessionSpec,
};
use patterm_harness::projection::{Change, DeliveryStatus, OlderPage, Snapshot, iso};
use patterm_harness::{Delivery, FormAction, PermissionReply};
use patterm_protocol::harness_host::{self, Command, PromptOutcome, TrackedPrompt, TrackedState};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::common::{Held, attachment_data, file_note, is_video, path_only, video_note};
use super::sessions::{Boxed, Context, Live, Pumped, Sink, lock, pump};
use shared::Daemon;

// How long a snapshot waits for the pump to apply the events its read
// already reflects. Past it the snapshot goes out anyway: a later event
// still corrects it.
const CATCH_UP: Duration = Duration::from_secs(2);
// Stopping interrupts the native turn, as the TypeScript service did. A
// daemon that does not answer must not hold up the host's shutdown.
const STOP_INTERRUPT: Duration = Duration::from_secs(5);

/// The native session and the client it's on. The session goes first: it
/// leaves the client's stream as it drops.
struct Attached {
    session: OpenCodeSession,
    // Keeps the shared client while this session is on it.
    #[expect(dead_code, reason = "held, never read")]
    daemon: Arc<Daemon>,
}

struct OpenCode {
    attached: Held<Attached>,
    projection: tokio::sync::Mutex<Projection>,
    native_id: String,
    status: Mutex<DeliveryStatus>,
    /// The prompts the driver tracks, as the server saves them.
    tracked: Mutex<Vec<TrackedPrompt>>,
    /// The revision of the last driver event the projection applied.
    applied: watch::Sender<u64>,
    sink: Sink,
}

struct Projection {
    inner: OpenCodeProjection,
    /// The controls the projection holds were read at this revision.
    controls: Option<String>,
    /// The stream reconnected: the next snapshot seeds stored parts again.
    reseed: bool,
    /// The stream gave up reconnecting: the next snapshot joins it again.
    resubscribe: bool,
}

pub(super) async fn start(
    launch: harness_host::OpenCodeLaunch,
    context: Context,
) -> Result<Arc<dyn Live>, String> {
    let daemon = context.opencode.daemon(&launch.daemon)?;
    let native = opencode::OpenCodeLaunch {
        executable: launch.executable.clone(),
        cwd: launch.cwd.clone(),
        resume_id: launch.resume_id.clone(),
        name: launch.name,
        context: launch.context,
        model: launch.model.clone(),
        reasoning: launch.reasoning.clone(),
        reconnect_mcp: launch.reconnect_mcp,
    };
    let native_id = daemon.launch(native.clone(), launch.mcp_servers).await?;
    let (session, events) = daemon.client.session(SessionSpec {
        executable: launch.executable,
        cwd: launch.cwd,
        session_id: native_id.clone(),
        model: launch.model,
        reasoning: launch.reasoning,
        tracked: launch.tracked.iter().map(from_wire).collect(),
    });
    let joined = async {
        session.subscribe().await?;
        session.snapshot().await
    };
    let first = match joined.await {
        Ok(first) => first,
        Err(error) => {
            // A session this launch created would otherwise run on unseen.
            if launch.resume_id.is_none() {
                let _ = daemon.client.cleanup_launch(&native, &native_id).await;
            }
            return Err(error.to_string());
        }
    };
    let mut projection = OpenCodeProjection::new(native_id.clone(), context.images);
    projection.seed(&first);
    let failed = daemon.failed();
    let tracked = session.tracked().iter().map(to_wire).collect();
    let live = Arc::new(OpenCode {
        attached: Held::new(Attached { session, daemon }),
        projection: tokio::sync::Mutex::new(Projection {
            inner: projection,
            controls: None,
            reseed: false,
            resubscribe: false,
        }),
        native_id,
        status: Mutex::new(shown(first.status.as_ref())),
        tracked: Mutex::new(tracked),
        applied: watch::Sender::new(0),
        sink: context.sink.clone(),
    });
    let events = pump(Arc::downgrade(&live), events);
    // The shared client's failure fails this session with its reason.
    context
        .sink
        .spawn_failing(async move { until_failed(failed, events).await });
    Ok(live)
}

/// Runs the pump until it ends, or returns why the shared client failed.
async fn until_failed(
    mut failed: watch::Receiver<Option<String>>,
    events: impl std::future::Future<Output = ()>,
) -> Option<String> {
    tokio::select! {
        () = events => None,
        reason = failed.wait_for(Option::is_some) => {
            reason.ok().and_then(|reason| reason.clone())
        }
    }
}

impl OpenCode {
    fn session(&self) -> Result<Arc<Attached>, String> {
        self.attached.get()
    }

    // Events the read reflects are applied before the projection shapes
    // it, so the snapshot's revision covers them.
    async fn caught_up(&self, revision: u64) {
        let mut applied = self.applied.subscribe();
        let _ =
            tokio::time::timeout(CATCH_UP, applied.wait_for(|applied| *applied >= revision)).await;
    }

    fn sent(&self, projection: &mut Projection) {
        let events = projection.inner.transcript().take_events();
        if let Some(status) = events.iter().rev().find_map(|event| match &event.change {
            Change::Status { status, .. } => Some(*status),
            _ => None,
        }) {
            *lock(&self.status) = status;
        }
        self.sink.send(events);
    }

    async fn prompt(&self, prompt: harness_host::Prompt, relayed: bool) -> Result<Value, String> {
        // Project files stay file URLs that OpenCode reads or lists itself;
        // uploads travel inline, so OpenCode never asks for access to
        // Patterm's store.
        let mut files: Vec<PromptFile> = prompt
            .references
            .iter()
            .map(|reference| PromptFile::Reference {
                path: reference.path.clone(),
                name: reference.relative_path.clone(),
                directory: reference.directory,
            })
            .collect();
        // Videos, large files and types no harness takes inline are saved
        // paths OpenCode is told about; everything else travels inline, so
        // OpenCode never asks for access to Patterm's store.
        let mut text = prompt.text;
        for attachment in &prompt.attachments {
            if path_only(attachment) {
                let note = if is_video(attachment) {
                    video_note(attachment, false)
                } else {
                    file_note(attachment)
                };
                text = [text.trim(), &note]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                continue;
            }
            files.push(PromptFile::Inline {
                mime: attachment.mime.clone(),
                name: attachment.name.clone(),
                data: attachment_data(attachment).await?,
            });
        }
        let attached = self.session()?;
        let sent = attached
            .session
            .prompt(opencode::Prompt {
                text,
                files,
                message_id: Some(prompt.client_message_id),
                relayed,
                guard: None,
            })
            .await;
        match sent {
            Ok(opencode::PromptOutcome::Admitted(id)) => outcome(PromptOutcome::Accepted {
                message_id: Some(id),
                turn_id: None,
                queued: false,
            }),
            // Only a guard withdraws a prompt, and the host sets none.
            Ok(opencode::PromptOutcome::Dropped) => Err("The message was withdrawn".into()),
            // The driver already looked for it in the transcript and inbox.
            Err(OpenCodeError::UncertainDelivery(error)) => {
                outcome(PromptOutcome::Uncertain { error })
            }
            Err(error) => Err(error.to_string()),
        }
    }

    async fn configure(&self, selector: &str, value: &str) -> Result<(), String> {
        let setting = match selector {
            "agent" => OpenCodeSetting::Agent(value.to_owned()),
            "model" => OpenCodeSetting::Model(value.to_owned()),
            "variant" => OpenCodeSetting::Variant(value.to_owned()),
            _ => return Err("Unknown OpenCode setting".into()),
        };
        self.session()?
            .session
            .configure(setting)
            .await
            .map_err(|error| error.to_string())
    }

    async fn task_output(
        &self,
        task_id: &str,
        since: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<Value, String> {
        let attached = self.session()?;
        let projection = self.projection.lock().await;
        let output = projection
            .inner
            .task_output(&attached.session, task_id, since, cursor)
            .await
            .map_err(|error| error.to_string())?;
        serde_json::to_value(output).map_err(|error| error.to_string())
    }

    async fn command(&self, command: Command) -> Result<Value, String> {
        let attached = self.session()?;
        let session = &attached.session;
        let done = |result: Result<(), OpenCodeError>| {
            result
                .map(|()| json!({}))
                .map_err(|error| error.to_string())
        };
        match command {
            Command::Prompt(prompt) => self.prompt(prompt, false).await,
            Command::FocusPrompt(prompt) => self.prompt(prompt, true).await,
            Command::Delivery { client_message_id } => {
                let state = match session.reconcile(&client_message_id).await {
                    Delivery::Accepted => "accepted",
                    Delivery::Unknown => "unknown",
                };
                Ok(json!({ "state": state }))
            }
            Command::Interrupt => done(session.interrupt(false).await),
            Command::UpdateQueued { message_id, steer } => {
                let action = if steer {
                    QueueAction::Steer
                } else {
                    QueueAction::Cancel
                };
                done(session.update_queued(&message_id, action).await)
            }
            Command::Permission { request_id, reply } => done(
                session
                    .answer_permission(&request_id, PermissionReply::from(reply))
                    .await,
            ),
            Command::Question { .. } => {
                Err("OpenCode uses native forms instead of questions".into())
            }
            Command::Form {
                request_id,
                action,
                content,
            } => done(
                session
                    .answer_form(&request_id, FormAction::from(action), content)
                    .await,
            ),
            Command::Configure { selector, value } => {
                self.configure(&selector, &value).await.map(|()| json!({}))
            }
            Command::StopTask { task_id } => done(session.stop_task(&task_id).await),
            Command::TaskOutput {
                task_id,
                since,
                cursor,
            } => {
                self.task_output(&task_id, since.as_deref(), cursor.as_deref())
                    .await
            }
            // OpenCode's server titles the session after its first message.
            Command::Title { .. } => {
                let title = session.title().await.map_err(|error| error.to_string())?;
                Ok(json!({ "title": title }))
            }
            Command::Memory {
                changes,
                snapshot,
                full,
            } => done(
                session
                    .update_memory(MemoryUpdate {
                        changes,
                        full,
                        snapshot: Box::new(move || snapshot),
                    })
                    .await,
            ),
            Command::Goal { action, objective } => {
                let action = match action {
                    harness_host::GoalAction::Set => {
                        GoalAction::Set(objective.unwrap_or_default().trim().to_owned())
                    }
                    harness_host::GoalAction::Pause => GoalAction::Pause,
                    harness_host::GoalAction::Resume => GoalAction::Resume,
                    harness_host::GoalAction::Clear => GoalAction::Clear,
                };
                started(session.goal(action).await)
            }
            Command::Compact => started(session.compact().await),
            Command::Command { name, text } => started(session.command(&name, &text).await),
            Command::RealtimeStart(_)
            | Command::RealtimeStop
            | Command::RealtimeAppendAudio(_)
            | Command::RealtimeAppendText { .. } => Err("Voice is only supported on Codex".into()),
        }
    }
}

impl Pumped for OpenCode {
    type Event = patterm_harness::Event<OpenCodeEvent>;

    /// The daemon reconnects; a dead client fails its sessions instead.
    fn ends(_: &Self::Event) -> bool {
        false
    }

    async fn apply(&self, event: Self::Event) -> bool {
        let attached = self.session().ok();
        let mut projection = self.projection.lock().await;
        projection.inner.apply(&event);
        match &event.event {
            // Its stored parts are read now, so its events land on the rows
            // a snapshot shows.
            OpenCodeEvent::Subagent(_) => {
                if let Some(attached) = &attached {
                    projection.inner.seed_subagents(&attached.session).await;
                }
            }
            OpenCodeEvent::Reconnecting => projection.reseed = true,
            OpenCodeEvent::Disconnected => projection.resubscribe = true,
            _ => {}
        }
        self.sent(&mut projection);
        let held = projection.inner.transcript().has_appends();
        drop(projection);
        // The server keeps tracked prompts for the next launch, from the
        // session's info.
        if matches!(event.event, OpenCodeEvent::Tracked)
            && let Some(attached) = &attached
        {
            *lock(&self.tracked) = attached.session.tracked().iter().map(to_wire).collect();
            self.sink.announce();
        }
        self.applied.send_replace(event.revision);
        held
    }

    async fn flush(&self) {
        let mut projection = self.projection.lock().await;
        projection.inner.transcript().flush_appends();
        self.sent(&mut projection);
    }
}

impl Live for OpenCode {
    fn native_id(&self) -> String {
        self.native_id.clone()
    }

    fn status(&self) -> DeliveryStatus {
        if self.attached.get().is_err() {
            return DeliveryStatus::Error;
        }
        *lock(&self.status)
    }

    fn snapshot(&self) -> Boxed<'_, Result<Snapshot, String>> {
        Box::pin(async move {
            let attached = self.session()?;
            let rejoin = std::mem::take(&mut self.projection.lock().await.resubscribe);
            if rejoin && let Err(error) = attached.session.subscribe().await {
                self.projection.lock().await.resubscribe = true;
                return Err(error.to_string());
            }
            let native = attached
                .session
                .snapshot()
                .await
                .map_err(|error| error.to_string())?;
            self.caught_up(native.revision).await;
            let mut projection = self.projection.lock().await;
            if std::mem::take(&mut projection.reseed) {
                projection.inner.seed(&native);
            }
            if projection.controls.as_deref() != Some(native.controls_revision.as_str()) {
                // The snapshot keeps the controls it had when a read fails.
                if projection.inner.refresh(&attached.session).await.is_ok() {
                    projection.controls = Some(native.controls_revision.clone());
                }
            }
            let has_status = native.status.is_some();
            let snapshot = projection.inner.snapshot(native);
            self.sent(&mut projection);
            if has_status {
                *lock(&self.status) = snapshot.status;
            }
            Ok(snapshot)
        })
    }

    fn older<'a>(&'a self, cursor: &'a str) -> Boxed<'a, Result<OlderPage, String>> {
        Box::pin(async move {
            let attached = self.session()?;
            let projection = self.projection.lock().await;
            projection
                .inner
                .older(&attached.session, cursor)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn command(&self, command: Command) -> Boxed<'_, Result<Value, String>> {
        Box::pin(OpenCode::command(self, command))
    }

    fn saved(&self) -> Option<Value> {
        Some(json!({ "tracked": *lock(&self.tracked) }))
    }

    fn stop(&self) -> Boxed<'_, ()> {
        Box::pin(async move {
            let Some(attached) = self.attached.take() else {
                return;
            };
            // The native session outlives Patterm's hold on it; its turn
            // stops with the agent.
            let _ = tokio::time::timeout(STOP_INTERRUPT, attached.session.interrupt(false)).await;
            attached.session.unsubscribe();
        })
    }
}

/// How a command that may start a turn went. A refusal before OpenCode ran
/// it is an error; a failure after it may have run is uncertain. OpenCode
/// queues behind a running turn rather than refusing, so nothing is busy.
fn started(result: Result<Value, OpenCodeError>) -> Result<Value, String> {
    match result {
        Ok(_) => outcome(PromptOutcome::Accepted {
            message_id: None,
            turn_id: None,
            queued: false,
        }),
        Err(OpenCodeError::UncertainDelivery(error)) => outcome(PromptOutcome::Uncertain { error }),
        Err(OpenCodeError::Command {
            message,
            status,
            definitive: false,
        }) if !status.is_some_and(|status| (400..500).contains(&status)) => {
            outcome(PromptOutcome::Uncertain { error: message })
        }
        Err(error) => Err(error.to_string()),
    }
}

fn outcome(outcome: PromptOutcome) -> Result<Value, String> {
    serde_json::to_value(outcome).map_err(|error| error.to_string())
}

fn shown(status: Option<&opencode::OpenCodeStatus>) -> DeliveryStatus {
    use opencode::OpenCodeStatus as Native;
    match status {
        None => DeliveryStatus::Unknown,
        Some(Native::Idle) => DeliveryStatus::Idle,
        Some(Native::Working) => DeliveryStatus::Working,
        Some(Native::Permission) => DeliveryStatus::Permission,
        Some(Native::Question) => DeliveryStatus::Question,
        Some(Native::Failed(_)) => DeliveryStatus::Error,
    }
}

fn to_wire(tracked: &opencode::TrackedPrompt) -> TrackedPrompt {
    TrackedPrompt {
        message_id: tracked.message_id.clone(),
        text: tracked.text.clone(),
        files: u32::try_from(tracked.files).unwrap_or(u32::MAX),
        state: match tracked.state {
            opencode::TrackedState::Uncertain => TrackedState::Uncertain,
            opencode::TrackedState::Pending => TrackedState::Pending,
            opencode::TrackedState::Dropped => TrackedState::Dropped,
        },
        created_at: iso(tracked.created_at),
    }
}

fn from_wire(tracked: &TrackedPrompt) -> opencode::TrackedPrompt {
    opencode::TrackedPrompt {
        message_id: tracked.message_id.clone(),
        text: tracked.text.clone(),
        files: usize::try_from(tracked.files).unwrap_or(usize::MAX),
        state: match tracked.state {
            TrackedState::Uncertain => opencode::TrackedState::Uncertain,
            TrackedState::Pending => opencode::TrackedState::Pending,
            TrackedState::Dropped => opencode::TrackedState::Dropped,
        },
        // Only ordering and the tracked limit read it; a time the server
        // garbled sorts as new rather than failing the launch.
        created_at: parse_iso(&tracked.created_at).unwrap_or_else(SystemTime::now),
    }
}

/// `YYYY-MM-DDTHH:MM:SS[.fff]Z`, as [`iso`] writes it.
fn parse_iso(text: &str) -> Option<SystemTime> {
    let text = text.strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let mut date = date.splitn(3, '-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (clock, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock = clock.splitn(3, ':').map(str::parse::<i64>);
    let (hour, minute, second) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    let millis: i64 = format!("{fraction:0<3}").get(..3)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Days from the civil date, after Howard Hinnant's algorithm.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let of_cycle = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    let days = era * 146_097 + of_cycle - 719_468;
    let total = ((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millis;
    let total = u64::try_from(total).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_millis(total))
}
