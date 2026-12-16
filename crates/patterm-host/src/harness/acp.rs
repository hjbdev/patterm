//! Antigravity sessions: the ACP driver and its projection, with the prompt
//! and control handling AcpProviderService and the TypeScript ACP host did.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use patterm_harness::acp::projection::{AcpProjection, read_task_output};
use patterm_harness::acp::{
    self, AcpDriver, AcpError, AcpSetting, AcpSnapshot, AcpStatus, ContentBlock, McpPolicy,
};
use patterm_harness::projection::{DeliveryStatus, ImageStore, OlderPage, Snapshot};
use patterm_harness::{Delivery, FormAction, PermissionReply};
use patterm_protocol::harness_host::{self, Command, PromptOutcome};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::common::{
    FILE_DETAIL, VIDEO_DETAIL, attachment_data, file_note, is_video, path_only, video_note,
};
use super::sessions::{Boxed, Context, Live, Pumped, Sink, lock, pump};

struct Agy {
    driver: Held,
    projection: Mutex<AcpProjection>,
    images: Option<Mutex<ImageStore>>,
    /// agy's own session store, where task transcripts live.
    brain: std::path::PathBuf,
    sink: Sink,
}

type Held = super::common::Held<AcpDriver>;

pub(super) async fn start(
    launch: harness_host::AgyLaunch,
    context: Context,
) -> Result<Arc<dyn Live>, String> {
    let servers = launch
        .mcp_servers
        .iter()
        .filter_map(|server| {
            server
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    let brain = launch.brain.clone();
    let (driver, events) = AcpDriver::start(acp::AcpLaunch {
        executable: launch.executable,
        cwd: launch.cwd,
        env: launch.env,
        resume_id: launch.resume_id,
        context: launch.context,
        model: launch.model,
        reasoning: launch.reasoning,
        restore_saved_settings: launch.restore_saved_settings,
        mcp_servers: launch.mcp_servers,
        settings_directory: launch.settings_directory,
        brain: launch.brain,
        capture: None,
    })
    .map_err(|error| error.to_string())?;
    let live = Arc::new(Agy {
        driver: Held::new(driver),
        projection: Mutex::new(AcpProjection::new(context.images.clone(), servers)),
        images: context.images.map(|dir| Mutex::new(ImageStore::new(dir))),
        brain,
        sink: context.sink.clone(),
    });
    context.sink.spawn(pump(Arc::downgrade(&live), events));
    // The server records the native session for resume, so a start returns
    // once agy has opened it, or with why it couldn't.
    let deadline = tokio::time::Instant::now() + OPEN_TIMEOUT;
    loop {
        let snapshot = live.snapshot_of_driver()?;
        match snapshot.status {
            AcpStatus::Failed(detail) => {
                live.stop().await;
                return Err(detail);
            }
            AcpStatus::Starting if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            AcpStatus::Starting => {
                live.stop().await;
                return Err("Antigravity didn't open its session in time".into());
            }
            _ => return Ok(live),
        }
    }
}

/// Inside the server's two minutes for a start.
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

impl Agy {
    fn snapshot_of_driver(&self) -> Result<AcpSnapshot, String> {
        Ok(self.driver.get()?.snapshot())
    }

    async fn prompt(&self, prompt: harness_host::Prompt) -> Result<Value, String> {
        let client_message_id = Uuid::parse_str(&prompt.client_message_id)
            .map_err(|_| "A prompt's ID must be a UUID".to_owned())?;
        let mut blocks = vec![json!({ "type": "text", "text": prompt.text })];
        let mut attachments: Vec<Value> = prompt
            .references
            .iter()
            .map(|reference| {
                json!({ "type": "reference", "name": reference.name, "detail": format!("@{}", reference.relative_path) })
            })
            .collect();
        for reference in &prompt.references {
            blocks.push(json!({ "type": "resource_link", "uri": file_uri(&reference.path), "name": reference.name }));
        }
        for attachment in &prompt.attachments {
            // agy ignores embedded PDFs; a file link reaches its own reader,
            // with its normal file permissions. Videos, large files and
            // types no harness takes inline go the same way, with a note
            // saying where they are.
            let video = is_video(attachment);
            let path_only = path_only(attachment);
            if attachment.mime == "application/pdf" || path_only {
                let readable = tokio::fs::metadata(&attachment.path)
                    .await
                    .is_ok_and(|metadata| metadata.is_file())
                    && tokio::fs::File::open(&attachment.path).await.is_ok();
                if !readable {
                    let kind = if video {
                        "video"
                    } else if attachment.mime == "application/pdf" {
                        "PDF"
                    } else {
                        "file"
                    };
                    return Err(format!(
                        "Antigravity cannot read “{}” on this host. Attach the {kind} again before sending.",
                        attachment.name,
                    ));
                }
                if video {
                    blocks.push(json!({ "type": "text", "text": video_note(attachment, true) }));
                } else if path_only {
                    blocks.push(json!({ "type": "text", "text": file_note(attachment) }));
                }
                blocks.push(json!({
                    "type": "resource_link",
                    "uri": file_uri(&attachment.path),
                    "name": attachment.name,
                    "mimeType": attachment.mime,
                }));
                let mut descriptor =
                    json!({ "type": "file", "name": attachment.name, "mime": attachment.mime });
                if video {
                    descriptor["detail"] = VIDEO_DETAIL.into();
                } else if path_only {
                    descriptor["detail"] = FILE_DETAIL.into();
                }
                attachments.push(descriptor);
                continue;
            }
            let data = attachment_data(attachment).await?;
            let image = attachment.mime.starts_with("image/");
            if image {
                blocks.push(json!({ "type": "image", "mimeType": attachment.mime, "data": data }));
            } else {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&data)
                    .map_err(|_| format!("{} is not valid base64", attachment.name))?;
                blocks.push(json!({
                    "type": "resource",
                    "resource": {
                        "uri": format!("attachment:///{}", percent_encode(&attachment.name)),
                        "mimeType": attachment.mime,
                        "text": String::from_utf8_lossy(&bytes),
                    },
                }));
            }
            let stored = image
                .then(|| {
                    self.images
                        .as_ref()
                        .and_then(|images| lock(images).from_base64(&data, Some(&attachment.name)))
                })
                .flatten();
            let mut descriptor = json!({
                "type": if stored.is_some() { "image" } else { "file" },
                "name": attachment.name,
                "mime": attachment.mime,
            });
            if let Some(stored) = stored {
                descriptor["sha256"] = stored.sha256.into();
            }
            attachments.push(descriptor);
        }
        let blocks = blocks
            .into_iter()
            .map(serde_json::from_value::<ContentBlock>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("could not build the prompt: {error}"))?;
        let attachments: Vec<Map<String, Value>> = attachments
            .into_iter()
            .filter_map(|value| match value {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .collect();
        let driver = self.driver.get()?;
        {
            let mut projection = lock(&self.projection);
            projection.prompt(&client_message_id.to_string(), &attachments);
            self.sink.send(projection.transcript().take_events());
        }
        let outcome = match driver.prompt(client_message_id, prompt.text, blocks).await {
            Ok(()) => PromptOutcome::Accepted {
                message_id: None,
                turn_id: None,
                queued: false,
            },
            Err(AcpError::Busy) => PromptOutcome::Busy {
                turn_kind: "prompt".into(),
                error: AcpError::Busy.to_string(),
            },
            Err(error @ AcpError::Uncertain(_)) => PromptOutcome::Uncertain {
                error: error.to_string(),
            },
            Err(error) => return Err(error.to_string()),
        };
        serde_json::to_value(outcome).map_err(|error| error.to_string())
    }

    async fn slash(&self, name: &str, text: &str) -> Result<Value, String> {
        let text = if text.is_empty() {
            format!("/{name}")
        } else {
            format!("/{name} {text}")
        };
        self.prompt(harness_host::Prompt {
            client_message_id: Uuid::new_v4().to_string(),
            text,
            references: Vec::new(),
            attachments: Vec::new(),
        })
        .await
    }

    /// Returns the model and reasoning the server records for a relaunch.
    async fn configure(&self, selector: &str, value: &str) -> Result<Value, String> {
        let setting = if selector == "patterm_mcp" {
            AcpSetting::McpPolicy(match value {
                "allow" => McpPolicy::Allow,
                "ask" => McpPolicy::Ask,
                _ => return Err("Unknown ACP setting value".into()),
            })
        } else {
            AcpSetting::Option {
                id: selector.to_owned(),
                value: value.to_owned(),
            }
        };
        let driver = self.driver.get()?;
        driver
            .configure(setting)
            .await
            .map_err(|error| error.to_string())?;
        let controls = driver.snapshot().controls;
        let reasoning = controls
            .config_options
            .iter()
            .find(|option| option["id"] == "thought_level")
            .and_then(|option| option["currentValue"].as_str())
            .map(str::to_owned);
        Ok(json!({ "model": controls.model, "reasoning": reasoning }))
    }

    fn answer_form(
        &self,
        request_id: &str,
        action: harness_host::FormAction,
        answer: &Map<String, Value>,
    ) -> Result<(), String> {
        let driver = self.driver.get()?;
        let action = FormAction::from(action);
        let content = if action == FormAction::Accept {
            AcpProjection::form(&driver.snapshot(), request_id)
                .ok_or_else(|| "ACP input request is no longer pending".to_owned())?
                .content(answer)
                .map_err(|error| error.to_string())?
                .unwrap_or_default()
        } else {
            Map::new()
        };
        driver
            .answer_form(request_id, action, content)
            .map_err(|error| error.to_string())
    }
}

impl Pumped for Agy {
    type Event = patterm_harness::Event<acp::AcpEvent>;

    fn ends(event: &Self::Event) -> bool {
        matches!(event.event, acp::AcpEvent::Exited)
    }

    async fn apply(&self, event: Self::Event) -> bool {
        let driver = self.driver.get().ok().map(|driver| driver.snapshot());
        let mut projection = lock(&self.projection);
        if let Some(driver) = &driver {
            projection.apply(&event.event, driver);
        }
        let transcript = projection.transcript();
        self.sink.send(transcript.take_events());
        transcript.has_appends()
    }

    async fn flush(&self) {
        let mut projection = lock(&self.projection);
        let transcript = projection.transcript();
        transcript.flush_appends();
        self.sink.send(transcript.take_events());
    }
}

impl Live for Agy {
    fn native_id(&self) -> String {
        self.snapshot_of_driver()
            .ok()
            .and_then(|snapshot| snapshot.session_id)
            .unwrap_or_default()
    }

    fn status(&self) -> DeliveryStatus {
        self.snapshot_of_driver()
            .map_or(DeliveryStatus::Error, |snapshot| {
                AcpProjection::status(&snapshot)
            })
    }

    fn snapshot(&self) -> Boxed<'_, Result<Snapshot, String>> {
        Box::pin(async move {
            let driver = self.snapshot_of_driver()?;
            let mut projection = lock(&self.projection);
            let snapshot = projection.snapshot(&driver);
            self.sink.send(projection.transcript().take_events());
            Ok(snapshot)
        })
    }

    fn older<'a>(&'a self, cursor: &'a str) -> Boxed<'a, Result<OlderPage, String>> {
        Box::pin(async move {
            lock(&self.projection).older(cursor).map_err(|_| {
                "That history page is no longer available; reload the conversation".to_owned()
            })
        })
    }

    fn command(&self, command: Command) -> Boxed<'_, Result<Value, String>> {
        Box::pin(async move {
            let done = |result: Result<(), AcpError>| {
                result
                    .map(|()| json!({}))
                    .map_err(|error| error.to_string())
            };
            match command {
                Command::Prompt(prompt) => self.prompt(prompt).await,
                Command::FocusPrompt(_) => {
                    Err("Focus prompts are only supported on OpenCode".to_owned())
                }
                Command::Delivery { client_message_id } => {
                    let id = Uuid::parse_str(&client_message_id)
                        .map_err(|_| "A prompt's ID must be a UUID".to_owned())?;
                    let state = match self.driver.get()?.delivery(id) {
                        Delivery::Accepted => "accepted",
                        Delivery::Unknown => "unknown",
                    };
                    Ok(json!({ "state": state }))
                }
                Command::Interrupt => done(self.driver.get()?.interrupt()),
                Command::Permission { request_id, reply } => done(
                    self.driver
                        .get()?
                        .answer_permission(&request_id, &PermissionReply::from(reply)),
                ),
                Command::Question { .. } => {
                    Err("Antigravity questions are answered in the conversation".into())
                }
                Command::Form {
                    request_id,
                    action,
                    content,
                } => self
                    .answer_form(&request_id, action, &content)
                    .map(|()| json!({})),
                Command::Configure { selector, value } => self.configure(&selector, &value).await,
                // Rows name command tasks `tool:<id>`, as today.
                Command::StopTask { task_id } => {
                    let task_id = task_id.strip_prefix("tool:").unwrap_or(&task_id);
                    done(self.driver.get()?.stop_task(task_id))
                }
                Command::TaskOutput {
                    task_id,
                    since,
                    cursor,
                } => {
                    let driver = self.driver.get()?;
                    let query = lock(&self.projection).task_query(&driver, &self.brain, &task_id);
                    let output =
                        read_task_output(query, &task_id, since.as_deref(), cursor.as_deref())
                            .await
                            .map_err(|error| error.to_string())?;
                    serde_json::to_value(output).map_err(|error| error.to_string())
                }
                Command::Title { .. } => {
                    Ok(json!({ "title": self.snapshot_of_driver()?.controls.title }))
                }
                Command::Compact => self.slash("compact", "").await,
                Command::Command { name, text } => self.slash(&name, text.trim()).await,
                // agy has no memory hook; its agents read memory with tools.
                Command::Memory { .. } => Ok(json!({})),
                Command::Goal { .. } => Err("Antigravity has no native goals".into()),
                Command::RealtimeStart(_)
                | Command::RealtimeStop
                | Command::RealtimeAppendAudio(_)
                | Command::RealtimeAppendText { .. } => {
                    Err("Voice is only supported on Codex".into())
                }
                Command::UpdateQueued { .. } => Err("Antigravity has no prompt queue".into()),
            }
        })
    }

    fn stop(&self) -> Boxed<'_, ()> {
        Box::pin(async move {
            if let Some(driver) = self.driver.take() {
                driver.stop().await;
            }
        })
    }
}

fn file_uri(path: &std::path::Path) -> String {
    format!("file://{}", percent_encode_path(&path.to_string_lossy()))
}

/// As `encodeURIComponent`.
fn percent_encode(text: &str) -> String {
    encode(text, |byte| {
        byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte)
    })
}

/// As Node's `pathToFileURL`: the URL path set, plus `%`, `\\` and
/// whitespace, is escaped; everything else printable stays.
fn percent_encode_path(path: &str) -> String {
    encode(path, |byte| {
        byte.is_ascii_graphic() && !b"\"#<>?`{}%\\".contains(&byte)
    })
}

fn encode(text: &str, keep: impl Fn(u8) -> bool) -> String {
    text.bytes()
        .map(|byte| {
            if keep(byte) {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}
