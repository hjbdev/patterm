//! A session's model, thinking level, agent and commands.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use base64::Engine as _;
use hyper::Method;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::activity::running;
use super::transport::location;
use super::{OpenCodeError, OpenCodeEvent, OpenCodeSession, rows, text};

// The TUI's built-in commands are session API calls, not native commands.
const BUILTIN_COMMANDS: [(&str, &str); 5] = [
    ("compact", "Compact the conversation"),
    ("undo", "Revert the latest message (/redo restores it)"),
    ("redo", "Restore what /undo reverted"),
    ("rename", "Rename the session"),
    ("shell", "Run a shell command"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeControls {
    /// The model in use as `provider/id`, empty when OpenCode lists none.
    pub model: String,
    pub models: Vec<ModelChoice>,
    /// `default`, or one of `variants`.
    pub variant: String,
    /// The model's thinking levels beside its default.
    pub variants: Vec<Choice>,
    pub agent: Option<String>,
    pub agents: Vec<Choice>,
    /// The built-in goal plugin is there; older daemons have none.
    pub goals: bool,
    pub commands: Vec<SlashCommand>,
    /// Changes when the controls may have.
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    /// `provider/id`.
    pub value: String,
    pub label: String,
    /// The provider's name, or its id when OpenCode gives none.
    pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodeSetting {
    Agent(String),
    /// `provider/id`. Changing it returns the thinking level to default.
    Model(String),
    /// `default`, or one of the model's variants.
    Variant(String),
}

/// What the TUI's `/goal` takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalAction {
    Set(String),
    Pause,
    Resume,
    Clear,
}

/// The model the native session runs, which survives a Patterm restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSettings {
    pub model: String,
    pub reasoning: Option<String>,
}

impl OpenCodeSession {
    pub async fn controls(&self) -> Result<OpenCodeControls, OpenCodeError> {
        let query = location(&self.cli.cwd);
        let read = |name: &str| {
            let route = format!("/api/{name}?{query}");
            async move { self.shared.get(&self.cli, &route).await }
        };
        let (models, agents, commands, default, providers, info) = tokio::join!(
            read("model"),
            read("agent"),
            read("command"),
            read("model/default"),
            // Provider names only label the model list, so the picker
            // survives without them.
            read("provider"),
            self.info(),
        );
        let (listed, agents, commands, default) = (models?, agents?, commands?, default?);
        let providers: HashMap<&str, &str> = providers
            .as_ref()
            .map_or(&[][..], rows)
            .iter()
            .filter_map(|provider| {
                let id = provider["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())?;
                let name = provider["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty());
                Some((id, name.unwrap_or(id)))
            })
            .collect();
        let models: Vec<ModelChoice> = rows(&listed)
            .iter()
            .filter(|model| model["enabled"] != false)
            .filter_map(|model| {
                let value = model_id(model)?;
                let provider = text(model, "providerID")?;
                Some(ModelChoice {
                    label: text(model, "name").map_or_else(|| value.clone(), str::to_owned),
                    provider: providers
                        .get(provider)
                        .copied()
                        .unwrap_or(provider)
                        .to_owned(),
                    value,
                })
            })
            .collect();
        let agents: Vec<Choice> = rows(&agents)
            .iter()
            .filter(|agent| agent["hidden"] != true && agent["mode"] != "subagent")
            .filter_map(|agent| {
                let id = text(agent, "id").or_else(|| text(agent, "name"))?;
                Some(Choice {
                    value: id.to_owned(),
                    label: text(agent, "name").unwrap_or(id).to_owned(),
                })
            })
            .collect();
        // The native session is authoritative: a Patterm restart forgets
        // picks, and another client can change them. Without it, they stand.
        let live = native_settings(&info);
        let (picked_agent, picked_model, picked_variant, launch_model, launch_reasoning) = self
            .state(|session| {
                (
                    session.agent.clone(),
                    session.model.clone(),
                    session.variant.clone(),
                    session.spec.model.clone(),
                    session.spec.reasoning.clone(),
                )
            })?;
        // A live model without a variant runs on the default thinking level.
        let variant = match &live {
            Some(live) => live.reasoning.clone(),
            None => picked_variant.or(if picked_model.is_some() {
                None
            } else {
                launch_reasoning
            }),
        };
        let model = live
            .map(|live| live.model)
            .or(picked_model)
            .or(launch_model)
            .or_else(|| model_id(&default["data"]))
            .or_else(|| models.first().map(|model| model.value.clone()))
            .unwrap_or_default();
        let variants = rows(&listed)
            .iter()
            .find(|listed| model_id(listed).as_deref() == Some(&model))
            .and_then(|model| model["variants"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|variant| {
                let id = text(variant, "id")?;
                let mut initial = id.chars();
                let capitalised = initial
                    .next()
                    .map(|first| first.to_uppercase().chain(initial).collect::<String>())?;
                Some(Choice {
                    value: id.to_owned(),
                    label: text(variant, "name").map_or(capitalised, str::to_owned),
                })
            })
            .collect();
        let custom = rows(&commands).iter().filter_map(|command| {
            let name = text(command, "name")?;
            (!builtin(name)).then(|| SlashCommand {
                name: name.to_owned(),
                description: text(command, "description").map(str::to_owned),
            })
        });
        Ok(OpenCodeControls {
            variant: variant.unwrap_or_else(|| "default".into()),
            variants,
            agent: picked_agent.or_else(|| agents.first().map(|agent| agent.value.clone())),
            agents,
            // The built-in goal plugin adds /goal.
            goals: rows(&commands)
                .iter()
                .any(|command| command["name"] == "goal"),
            commands: BUILTIN_COMMANDS
                .iter()
                .map(|(name, description)| SlashCommand {
                    name: (*name).to_owned(),
                    description: Some((*description).to_owned()),
                })
                .chain(custom)
                .collect(),
            revision: self.controls_revision(&info)?,
            model,
            models,
        })
    }

    pub(super) fn controls_revision(&self, info: &Value) -> Result<String, OpenCodeError> {
        let live = native_settings(info);
        let directory = text(&info["location"], "directory");
        let key = self.state(|session| {
            json!([
                self.shared.run.to_string(),
                self.shared.epoch.load(Ordering::SeqCst),
                directory.map_or_else(|| self.cli.cwd.to_string_lossy(), Into::into),
                live.as_ref().map(|live| &live.model),
                live.as_ref().and_then(|live| live.reasoning.as_ref()),
                session.model,
                session.variant,
                session.agent,
                session.spec.model,
                session.spec.reasoning,
            ])
        })?;
        let digest = Sha256::digest(key.to_string().as_bytes());
        let mut revision = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
        revision.truncate(16);
        Ok(revision)
    }

    pub async fn configure(&self, setting: OpenCodeSetting) -> Result<(), OpenCodeError> {
        let model = |model: &str, variant: Option<&str>| {
            let (provider, id) = split_model(model)?;
            let mut body = json!({ "model": { "providerID": provider, "id": id } });
            if let Some(variant) = variant {
                body["model"]["variant"] = variant.into();
            }
            Some(body)
        };
        let (route, body) = match &setting {
            OpenCodeSetting::Agent(agent) => ("/agent", json!({ "agent": agent })),
            OpenCodeSetting::Model(value) => (
                "/model",
                model(value, None)
                    .ok_or_else(|| OpenCodeError::refused("Invalid OpenCode model"))?,
            ),
            OpenCodeSetting::Variant(value) => {
                let controls = self.controls().await?;
                let known = !controls.variants.is_empty()
                    && (value == "default"
                        || controls
                            .variants
                            .iter()
                            .any(|variant| variant.value == *value));
                if !known {
                    return Err(OpenCodeError::refused("Unknown OpenCode variant"));
                }
                let variant = Some(value.as_str()).filter(|value| *value != "default");
                let body = (!controls.models.is_empty())
                    .then(|| model(&controls.model, variant))
                    .flatten()
                    .ok_or_else(|| OpenCodeError::refused("OpenCode model is unavailable"))?;
                ("/model", body)
            }
        };
        self.shared
            .api(&self.cli, Method::POST, &self.route(route), Some(body))
            .await?;
        self.state(|session| {
            match setting {
                OpenCodeSetting::Agent(agent) => session.agent = Some(agent),
                OpenCodeSetting::Model(model) => {
                    session.model = Some(model);
                    session.variant = None;
                }
                OpenCodeSetting::Variant(variant) => session.variant = Some(variant),
            }
            // The snapshot carries the controls revision.
            if session.watch.is_some() {
                session.out.emit(OpenCodeEvent::Stale);
            }
        })
    }

    /// Runs a slash command. Everything but the TUI's built-ins is a custom
    /// command the daemon runs.
    pub async fn command(&self, name: &str, text: &str) -> Result<Value, OpenCodeError> {
        // A custom command with a built-in's name wins.
        let custom = builtin(name) && {
            let route = format!("/api/command?{}", location(&self.cli.cwd));
            let listed = self.shared.get(&self.cli, &route).await;
            listed
                .as_ref()
                .map_or(&[][..], rows)
                .iter()
                .any(|command| command["name"] == name)
        };
        let argument = |missing: &str| {
            Some(text.trim())
                .filter(|text| !text.is_empty())
                .ok_or_else(|| OpenCodeError::refused(missing))
        };
        let (method, route, body) = match name {
            _ if custom => return self.native_command(name, text).await,
            "compact" => return self.compact().await,
            "rename" => {
                let title = argument("Give the new name after /rename")?;
                (Method::PATCH, "", Some(json!({ "title": title })))
            }
            "shell" => {
                let command = argument("Give a shell command after /shell")?;
                (Method::POST, "/shell", Some(json!({ "command": command })))
            }
            // Like the TUI: stage a revert of the latest prompt and its
            // reply, which /redo clears. The TUI never commits it. A running
            // turn is not reverted underneath itself.
            "undo" => {
                let active = self.shared.get(&self.cli, "/api/session/active").await?;
                if running(&active, &self.id)? == Some(true) {
                    return Err(OpenCodeError::refused(
                        "Stop the running turn before undoing it",
                    ));
                }
                let listing = self.get("/message?limit=50&order=desc").await?;
                let latest = rows(&listing)
                    .iter()
                    .filter(|row| row["type"] == "user")
                    .find_map(|row| row["id"].as_str().filter(|id| id.starts_with("msg_")))
                    .ok_or_else(|| OpenCodeError::refused("There is no message to undo"))?;
                (
                    Method::POST,
                    "/revert/stage",
                    Some(json!({ "messageID": latest })),
                )
            }
            "redo" => (Method::DELETE, "/revert", None),
            _ => return self.native_command(name, text).await,
        };
        self.shared
            .api(&self.cli, method, &self.route(route), body)
            .await
    }

    // A native command starts a turn. Built-ins other than compact do not:
    // /shell runs outside one.
    async fn native_command(&self, name: &str, text: &str) -> Result<Value, OpenCodeError> {
        self.shared.ensure_mcp(&self.cli, &self.id).await?;
        let body = json!({ "name": name, "text": text, "delivery": "queue" });
        let result = self
            .shared
            .api(&self.cli, Method::POST, &self.route("/command"), Some(body))
            .await?;
        self.admitted();
        Ok(result)
    }

    pub async fn compact(&self) -> Result<Value, OpenCodeError> {
        let body = json!({ "delivery": "queue" });
        let result = self
            .shared
            .api(&self.cli, Method::POST, &self.route("/compact"), Some(body))
            .await
            .map_err(|error| match error {
                // As for prompts, a 4xx answer is a definitive rejection.
                OpenCodeError::Command {
                    message,
                    status: status @ Some(400..=499),
                    ..
                } => OpenCodeError::Command {
                    message,
                    status,
                    definitive: true,
                },
                error => error,
            })?;
        self.admitted();
        Ok(result)
    }

    /// The goal plugin takes the same words as the TUI's `/goal`.
    pub async fn goal(&self, action: GoalAction) -> Result<Value, OpenCodeError> {
        let words = match &action {
            GoalAction::Set(objective) if objective.is_empty() => {
                return Err(OpenCodeError::refused("Describe the goal after /goal"));
            }
            GoalAction::Set(objective) => objective,
            GoalAction::Pause => "pause",
            GoalAction::Resume => "resume",
            GoalAction::Clear => "clear",
        };
        self.command("goal", words).await
    }

    /// OpenCode's server titles the session after its first message.
    pub async fn title(&self) -> Result<Option<String>, OpenCodeError> {
        let session = self.get("").await?;
        Ok(text(&session["data"], "title")
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned))
    }

    /// The daemon keeps a model change across a Patterm restart; the picks
    /// and the launch model do not. The variant lives on the native model
    /// too.
    pub async fn native_settings(&self) -> Result<Option<NativeSettings>, OpenCodeError> {
        Ok(native_settings(&self.get("").await?["data"]))
    }

    /// The directory the native session records. `session_move` changes it,
    /// so it can differ from the directory Patterm launched in.
    pub async fn session_directory(&self) -> Result<Option<PathBuf>, OpenCodeError> {
        let session = self.get("").await?;
        Ok(text(&session["data"]["location"], "directory").map(PathBuf::from))
    }
}

fn builtin(name: &str) -> bool {
    BUILTIN_COMMANDS.iter().any(|(builtin, _)| *builtin == name)
}

fn native_settings(info: &Value) -> Option<NativeSettings> {
    Some(NativeSettings {
        model: model_id(&info["model"])?,
        reasoning: text(&info["model"], "variant").map(str::to_owned),
    })
}

// A model row or reference as `provider/id`.
fn model_id(model: &Value) -> Option<String> {
    let provider = text(model, "providerID")?;
    let id = text(model, "id").or_else(|| text(model, "modelID"))?;
    Some(format!("{provider}/{id}"))
}

/// `provider/id`, split at the first slash: model ids can hold more.
pub(super) fn split_model(model: &str) -> Option<(&str, &str)> {
    model
        .split_once('/')
        .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
}
