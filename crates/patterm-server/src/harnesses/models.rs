//! The models each harness offers, cached in `harness.models.v1`.
//!
//! Discovery is best-effort. Claude Code names its models in its stream-json
//! `initialize` reply, with built-in aliases when it isn't installed; Codex
//! prints its catalogue with `debug models`; OpenCode serves models over its
//! API; agy lists them with `models`. A live session's own list is preferred
//! when the session service offers one ([`ModelSource`]). A provider that
//! fails keeps its previous list and records the error, so clients show
//! stale options rather than none.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{
    CatalogSource, HarnessId, HarnessModel, HarnessModelCatalog, HarnessProviderCatalog,
    ServiceTier,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::sync::Mutex;

use super::run::{self, Run};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::settings;

pub const KEY: &str = "harness.models.v1";
const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// The `initialize` request's ID, so its reply can be told apart.
const CLAUDE_REQUEST_ID: &str = "patterm_models";
/// Claude Code's `--effort` levels.
const CLAUDE_REASONING_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// OpenCode's model list and, if it answered, its provider list.
pub type OpenCodeLists = (Value, Option<Value>);

/// Lists from running agents, which the session service offers once it
/// runs them. Every method defaults to none, which falls back to the CLI.
pub trait ModelSource: Send + Sync {
    /// The models a live Claude or Codex session reports.
    fn live_models(&self, _harness: HarnessId) -> BoxFuture<'_, Option<Vec<HarnessModel>>> {
        Box::pin(async { None })
    }

    /// OpenCode's `/api/model` and `/api/provider` answers from its running
    /// daemon. `None` asks the CLI instead; an error fails the refresh.
    fn opencode_lists<'a>(
        &'a self,
        _executable: &'a Path,
    ) -> BoxFuture<'a, Option<Result<OpenCodeLists, String>>> {
        Box::pin(async { None })
    }
}

/// Refreshes the catalogue, one refresh at a time. Held as an application
/// instance.
#[derive(Default)]
pub struct ModelCatalog {
    refreshing: Mutex<()>,
    /// Full refreshes finished, so a caller that waited behind one takes its
    /// result instead of starting another.
    refreshed: AtomicU64,
    source: RwLock<Option<Arc<dyn ModelSource>>>,
}

/// The cached catalogue; an unreadable one reads as empty.
pub async fn read(db: &Database) -> AppResult<HarnessModelCatalog> {
    let mut catalog = settings::read_raw(db, KEY)
        .await?
        .map(|json| {
            serde_json::from_str(&json).unwrap_or_else(|error| {
                tracing::warn!(key = KEY, %error, "the stored model catalogue no longer reads; using none");
                HarnessModelCatalog::default()
            })
        })
        .unwrap_or_default();
    if let Some(codex) = &mut catalog.providers.codex {
        for model in &mut codex.models {
            patterm_harness::codex::complete_reasoning_efforts(&model.id, &mut model.reasoning);
        }
    }
    Ok(catalog)
}

impl ModelCatalog {
    /// Lets running agents answer before the CLIs are asked.
    pub fn set_source(&self, source: Arc<dyn ModelSource>) {
        if let Ok(mut slot) = self.source.write() {
            *slot = Some(source);
        }
    }

    fn source(&self) -> Option<Arc<dyn ModelSource>> {
        self.source.read().ok().and_then(|slot| slot.clone())
    }

    /// Asks every harness again.
    pub async fn refresh(&self, app: &App) -> AppResult<HarnessModelCatalog> {
        let seen = self.refreshed.load(Ordering::Acquire);
        let _refreshing = self.refreshing.lock().await;
        if self.refreshed.load(Ordering::Acquire) != seen {
            return read(&app.db).await;
        }
        let catalog = self.run(app, &HarnessId::ALL).await?;
        self.refreshed.fetch_add(1, Ordering::AcqRel);
        Ok(catalog)
    }

    /// Asks only the harnesses whose lists are missing, failed, empty or an
    /// hour old, and Claude's when its aliases stand in for an installed CLI.
    pub async fn refresh_if_stale(&self, app: &App) -> AppResult<HarnessModelCatalog> {
        let _refreshing = self.refreshing.lock().await;
        let current = read(&app.db).await?;
        let now = jiff::Timestamp::now();
        let mut stale = Vec::new();
        for harness in HarnessId::ALL {
            if is_stale(&app.db, harness, current.providers.get(harness), now).await? {
                stale.push(harness);
            }
        }
        if stale.is_empty() {
            return Ok(current);
        }
        self.run(app, &stale).await
    }

    async fn run(&self, app: &App, targets: &[HarnessId]) -> AppResult<HarnessModelCatalog> {
        let mut catalog = read(&app.db).await?;
        let environment = crate::shell_environment::resolved().await;
        let source = self.source();
        let mut runs = Vec::new();
        for &harness in targets {
            let executable = super::executable(&app.db, harness).await?;
            let environment = Arc::clone(&environment);
            let source = source.clone();
            runs.push((
                harness,
                tokio::spawn(async move {
                    let started = std::time::Instant::now();
                    let result =
                        discover(harness, executable.as_deref(), &environment, source).await;
                    (result, started.elapsed())
                }),
            ));
        }
        for (harness, discovery) in runs {
            let previous = catalog.providers.get(harness).cloned();
            let (result, elapsed) = discovery
                .await
                .unwrap_or_else(|error| (Err(error.to_string()), Duration::ZERO));
            let entry = match result {
                Ok(entry) => {
                    tracing::debug!(harness = %harness, elapsed_ms = elapsed.as_millis(), models = entry.models.len(), "harness models refreshed");
                    entry
                }
                Err(error) => {
                    tracing::debug!(harness = %harness, elapsed_ms = elapsed.as_millis(), %error, "harness model refresh failed");
                    HarnessProviderCatalog {
                        harness,
                        source: previous.as_ref().map_or(
                            if harness == HarnessId::OpenCode {
                                CatalogSource::Api
                            } else {
                                CatalogSource::Cli
                            },
                            |previous| previous.source,
                        ),
                        refreshed_at: previous
                            .as_ref()
                            .and_then(|previous| previous.refreshed_at.clone()),
                        error: Some(error),
                        models: previous.map(|previous| previous.models).unwrap_or_default(),
                    }
                }
            };
            catalog.providers.set(harness, Some(entry));
        }
        settings::write_raw(
            app,
            KEY,
            &serde_json::to_string(&catalog)?,
            &[ChangeTopic::Settings],
        )
        .await?;
        Ok(catalog)
    }

    /// Refreshes stale lists now, then every hour.
    pub fn start(app: &App) {
        let app = Arc::clone(app);
        tokio::spawn(async move {
            if let Err(error) = app.model_catalog.refresh_if_stale(&app).await {
                tracing::warn!(%error, "the harness model catalogue could not refresh");
            }
            let mut every = tokio::time::interval(REFRESH_INTERVAL);
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            every.tick().await;
            loop {
                every.tick().await;
                if let Err(error) = app.model_catalog.refresh(&app).await {
                    tracing::warn!(%error, "the harness model catalogue could not refresh");
                }
            }
        });
    }
}

async fn is_stale(
    db: &Database,
    harness: HarnessId,
    previous: Option<&HarnessProviderCatalog>,
    now: jiff::Timestamp,
) -> AppResult<bool> {
    let Some(previous) = previous else {
        return Ok(true);
    };
    let Some(refreshed_at) = previous.refreshed_at.as_deref() else {
        return Ok(true);
    };
    if previous.error.is_some() || previous.models.is_empty() {
        return Ok(true);
    }
    if harness == HarnessId::Claude
        && previous.source == CatalogSource::Builtin
        && super::executable(db, harness).await?.is_some()
    {
        return Ok(true);
    }
    let Ok(refreshed_at) = refreshed_at.parse::<jiff::Timestamp>() else {
        return Ok(true);
    };
    let age = now.duration_since(refreshed_at);
    Ok(age.is_negative() || age.unsigned_abs() >= REFRESH_INTERVAL)
}

async fn discover(
    harness: HarnessId,
    executable: Option<&Path>,
    environment: &HashMap<String, String>,
    source: Option<Arc<dyn ModelSource>>,
) -> Result<HarnessProviderCatalog, String> {
    let entry = |source, models| HarnessProviderCatalog {
        harness,
        source,
        refreshed_at: Some(crate::time::now_iso()),
        error: None,
        models,
    };
    let Some(executable) = executable else {
        // The aliases cover a missing Claude Code.
        return if harness == HarnessId::Claude {
            Ok(builtin_claude_catalog(crate::time::now_iso()))
        } else {
            Err(format!("{harness} was not discovered."))
        };
    };
    let failed = || {
        format!(
            "{} model discovery failed.",
            executable
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
        )
    };
    match harness {
        HarnessId::Claude | HarnessId::Codex => {
            if let Some(source) = &source
                && let Some(models) = source.live_models(harness).await
                && !models.is_empty()
            {
                return Ok(entry(CatalogSource::Cli, models));
            }
            let models = if harness == HarnessId::Claude {
                parse_claude_catalog(
                    &initialize_claude(executable, environment)
                        .await
                        .ok_or_else(failed)?,
                )?
            } else {
                let output = cli(executable, &["debug", "models"], environment)
                    .await
                    .ok_or_else(failed)?;
                parse_codex_catalog(
                    &serde_json::from_str(&output).map_err(|error| error.to_string())?,
                )?
            };
            Ok(entry(CatalogSource::Cli, models))
        }
        HarnessId::Agy => {
            // Listing makes no model request. Its versioned IDs already name
            // the thinking level, so there are no reasoning options.
            let output = cli(executable, &["models"], environment)
                .await
                .ok_or_else(failed)?;
            Ok(entry(CatalogSource::Cli, parse_agy_catalog(&output)?))
        }
        HarnessId::OpenCode => {
            let daemon = match &source {
                Some(source) => source.opencode_lists(executable).await,
                None => None,
            };
            let (models, providers) = match daemon {
                Some(lists) => lists?,
                None => {
                    let models = cli(executable, &["api", "GET", "/api/model"], environment);
                    // Provider names only label the models, so the catalogue
                    // survives without them.
                    let providers = cli(executable, &["api", "GET", "/api/provider"], environment);
                    let (models, providers) = tokio::join!(models, providers);
                    let models = models.ok_or_else(failed)?;
                    (
                        serde_json::from_str(&models).map_err(|error| error.to_string())?,
                        providers.and_then(|providers| serde_json::from_str(&providers).ok()),
                    )
                }
            };
            Ok(entry(
                CatalogSource::Api,
                parse_opencode_catalog(&models, providers.as_ref())?,
            ))
        }
    }
}

/// Runs the CLI from the home directory; its stdout when it succeeded.
/// Errors echo argv and provider diagnostics, so callers report only that
/// discovery failed.
async fn cli(
    executable: &Path,
    args: &[&str],
    environment: &HashMap<String, String>,
) -> Option<String> {
    let home = std::env::home_dir();
    let output = run::capture(Run {
        executable,
        args,
        environment,
        cwd: home.as_deref(),
        timeout: TIMEOUT,
        limit: OUTPUT_LIMIT,
    })
    .await?;
    (output.code == Some(0) && !output.overflowed).then(|| output.stdout())
}

/// Sends Claude Code only its `initialize` control request: no prompt is
/// submitted and the session isn't kept.
async fn initialize_claude(
    executable: &Path,
    environment: &HashMap<String, String>,
) -> Option<Value> {
    let mut command = patterm_platform::command::command(executable, environment);
    if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    command
        .args([
            "-p",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--no-session-persistence",
            "--strict-mcp-config",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let (mut child, _group) = patterm_platform::process::spawn_group(&mut command).ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let request = json!({
        "type": "control_request",
        "request_id": CLAUDE_REQUEST_ID,
        "request": { "subtype": "initialize" },
    });
    let reply = tokio::time::timeout(TIMEOUT, async move {
        stdin
            .write_all(format!("{request}\n").as_bytes())
            .await
            .ok()?;
        let mut lines = BufReader::new(stdout);
        let mut line = String::new();
        let mut read = 0;
        loop {
            line.clear();
            let size = lines.read_line(&mut line).await.ok()?;
            read += size;
            if size == 0 || read > OUTPUT_LIMIT {
                return None;
            }
            let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let response = &event["response"];
            if event["type"] != "control_response" || response["request_id"] != CLAUDE_REQUEST_ID {
                continue;
            }
            return (response["subtype"] == "success").then(|| response["response"].clone());
        }
    })
    .await
    .ok()
    .flatten();
    let _ = child.start_kill();
    let _ = child.wait().await;
    reply
}

/// Claude Code's aliases for the latest model in each family. Full model IDs
/// can still be typed into a preset.
pub fn builtin_claude_catalog(refreshed_at: String) -> HarnessProviderCatalog {
    let reasoning: Vec<String> = CLAUDE_REASONING_LEVELS.map(str::to_owned).to_vec();
    HarnessProviderCatalog {
        harness: HarnessId::Claude,
        source: CatalogSource::Builtin,
        refreshed_at: Some(refreshed_at),
        error: None,
        models: [
            ("fable", "Fable (latest)"),
            ("opus", "Opus (latest)"),
            ("sonnet", "Sonnet (latest)"),
            ("haiku", "Haiku (latest)"),
        ]
        .into_iter()
        .map(|(id, label)| HarnessModel {
            id: id.to_owned(),
            label: label.to_owned(),
            reasoning: reasoning.clone(),
            default_reasoning: None,
            provider: None,
            service_tiers: None,
        })
        .collect(),
    }
}

/// A trimmed, non-empty string field.
fn field<'a>(record: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    record
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Every non-blank string in `values`, as given.
fn strings<'a>(values: impl Iterator<Item = Option<&'a Value>>) -> Vec<String> {
    values
        .flatten()
        .filter_map(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

/// The `initialize` reply's `models`. `default` is left out: a preset
/// without a model already uses it.
pub fn parse_claude_catalog(value: &Value) -> Result<Vec<HarnessModel>, String> {
    let models = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or("Claude model catalog is not valid JSON")?;
    let parsed: Vec<HarnessModel> = models
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|record| {
            let id = field(record, "value").filter(|id| *id != "default")?;
            Some(HarnessModel {
                id: id.to_owned(),
                label: field(record, "displayName").unwrap_or(id).to_owned(),
                reasoning: record
                    .get("supportedEffortLevels")
                    .and_then(Value::as_array)
                    .map(|levels| strings(levels.iter().map(Some)))
                    .unwrap_or_default(),
                default_reasoning: None,
                provider: None,
                service_tiers: None,
            })
        })
        .collect();
    if parsed.is_empty() {
        return Err("Claude model catalog has no selectable models".to_owned());
    }
    Ok(parsed)
}

/// `codex debug models`: only entries listed in Codex's own picker.
pub fn parse_codex_catalog(value: &Value) -> Result<Vec<HarnessModel>, String> {
    let models = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or("Codex model catalog is not valid JSON")?;
    let parsed: Vec<HarnessModel> = models
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|record| {
            let slug = field(record, "slug")?;
            if record.get("visibility").and_then(Value::as_str) != Some("list") {
                return None;
            }
            let mut reasoning = record
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .map(|levels| strings(levels.iter().map(|level| level.get("effort"))))
                .unwrap_or_default();
            patterm_harness::codex::complete_reasoning_efforts(slug, &mut reasoning);
            let service_tiers = record
                .get("service_tiers")
                .and_then(Value::as_array)
                .map(|tiers| {
                    tiers
                        .iter()
                        .filter_map(Value::as_object)
                        .filter_map(|tier| {
                            let id = field(tier, "id")?;
                            Some(ServiceTier {
                                id: id.to_owned(),
                                label: field(tier, "name").unwrap_or(id).to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(HarnessModel {
                id: slug.to_owned(),
                label: field(record, "display_name").unwrap_or(slug).to_owned(),
                reasoning,
                default_reasoning: field(record, "default_reasoning_level").map(str::to_owned),
                provider: None,
                service_tiers: Some(service_tiers),
            })
        })
        .collect();
    if parsed.is_empty() {
        return Err("Codex model catalog has no selectable models".to_owned());
    }
    Ok(parsed)
}

/// `agy models`: one `id<TAB>label` line per model.
pub fn parse_agy_catalog(output: &str) -> Result<Vec<HarnessModel>, String> {
    let models: Vec<HarnessModel> = output
        .lines()
        .filter_map(|line| {
            let (id, label) = line.split_once('\t')?;
            let valid = !id.is_empty() && !id.contains(char::is_whitespace) && !label.is_empty();
            valid.then(|| HarnessModel {
                id: id.to_owned(),
                label: label.to_owned(),
                reasoning: Vec::new(),
                default_reasoning: None,
                provider: None,
                service_tiers: None,
            })
        })
        .collect();
    if models.is_empty() {
        return Err("Antigravity returned no selectable models".to_owned());
    }
    Ok(models)
}

/// OpenCode's `/api/model` answer, `{ data: [...] }`, labelled by
/// `/api/provider`'s names. `id` is OpenCode's own model key; speed
/// variants such as Fast share the upstream `modelID`, so that is only a
/// fallback.
pub fn parse_opencode_catalog(
    value: &Value,
    providers: Option<&Value>,
) -> Result<Vec<HarnessModel>, String> {
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or("OpenCode model catalog is not valid JSON")?;
    let names = providers.map(opencode_provider_names).unwrap_or_default();
    let mut parsed: Vec<HarnessModel> = data
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|record| {
            let provider = field(record, "providerID")?;
            let model = field(record, "id").or_else(|| field(record, "modelID"))?;
            if record.get("enabled") == Some(&Value::Bool(false)) {
                return None;
            }
            Some(HarnessModel {
                id: format!("{provider}/{model}"),
                label: field(record, "name").unwrap_or(model).to_owned(),
                reasoning: record
                    .get("variants")
                    .and_then(Value::as_array)
                    .map(|variants| strings(variants.iter().map(|variant| variant.get("id"))))
                    .unwrap_or_default(),
                default_reasoning: None,
                provider: Some(
                    names
                        .get(provider)
                        .cloned()
                        .unwrap_or_else(|| provider.to_owned()),
                ),
                service_tiers: None,
            })
        })
        .collect();
    if parsed.is_empty() {
        return Err("OpenCode model catalog has no models".to_owned());
    }
    parsed.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(parsed)
}

/// Provider names by ID, from `/api/provider`'s `{ data: [...] }`.
pub fn opencode_provider_names(value: &Value) -> HashMap<String, String> {
    let data = value
        .as_array()
        .or_else(|| value.get("data").and_then(Value::as_array));
    data.into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter_map(|record| {
            let id = field(record, "id")?;
            let name = field(record, "name").unwrap_or(id);
            Some((id.to_owned(), opencode_provider_label(name)))
        })
        .collect()
}

/// Every model runs in OpenCode, so its own plans drop the prefix: "OpenCode
/// Go" shows as "Go", and plain "OpenCode", its Zen plan, as "Zen".
pub fn opencode_provider_label(name: &str) -> String {
    let rest = name
        .get(..8)
        .filter(|prefix| prefix.eq_ignore_ascii_case("opencode"))
        .map(|_| &name[8..])
        .filter(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        .map_or(name, str::trim_start);
    if rest.is_empty() {
        "Zen".to_owned()
    } else {
        rest.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_lists_its_models_without_the_default() {
        let models = parse_claude_catalog(&json!({ "models": [
            { "value": "default", "displayName": "Default" },
            { "value": " opus ", "displayName": "Opus 5.5", "supportedEffortLevels": ["low", "", "max", 3] },
            { "value": "haiku" },
        ]}))
        .expect("models");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "opus");
        assert_eq!(models[0].reasoning, ["low", "max"]);
        assert_eq!(models[1].label, "haiku");
        assert!(parse_claude_catalog(&json!({ "models": [] })).is_err());
    }

    #[test]
    fn codex_offers_only_listed_models_with_their_tiers() {
        let astra = parse_codex_catalog(&json!({ "models": [
            { "slug": "gpt-6.2-astra", "visibility": "list",
              "supported_reasoning_levels": [{ "effort": "ultra" }] },
            { "slug": "gpt-6.3-astra", "visibility": "list",
              "supported_reasoning_levels": [{ "effort": "ultra" }] },
            { "slug": "gpt-6.3-astra", "visibility": "list",
              "supported_reasoning_levels": [{ "effort": "ultra" }, { "effort": "persistent" }] },
        ]}))
        .expect("Astra models");
        assert_eq!(astra[0].reasoning, ["ultra"]);
        assert_eq!(astra[1].reasoning, ["ultra", "persistent"]);
        assert_eq!(astra[2].reasoning, astra[1].reasoning);
        let models = parse_codex_catalog(&json!({ "models": [
            { "slug": "gpt-5", "display_name": "GPT-5", "visibility": "list",
              "default_reasoning_level": "medium",
              "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "high" }],
              "service_tiers": [{ "id": "priority", "name": "Fast" }, { "id": "flex" }, { "name": "x" }] },
            { "slug": "internal", "visibility": "hide" },
        ]}))
        .expect("models");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].default_reasoning.as_deref(), Some("medium"));
        let tiers = models[0].service_tiers.as_deref().expect("tiers");
        assert_eq!(tiers.len(), 2);
        assert_eq!(tiers[1].label, "flex");
    }

    #[test]
    fn opencode_models_are_sorted_and_labelled_by_provider() {
        let models = parse_opencode_catalog(
            &json!({ "data": [
                { "id": "gpt-fast", "modelID": "gpt", "providerID": "openai", "name": "GPT Fast", "variants": [{ "id": "high" }] },
                { "modelID": "big", "providerID": "opencode" },
                { "id": "off", "providerID": "openai", "enabled": false },
            ]}),
            Some(&json!({ "data": [{ "id": "opencode", "name": "OpenCode" }, { "id": "openai", "name": "OpenAI" }] })),
        )
        .expect("models");
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            ["openai/gpt-fast", "opencode/big"]
        );
        assert_eq!(models[0].provider.as_deref(), Some("OpenAI"));
        assert_eq!(models[1].provider.as_deref(), Some("Zen"));
        assert_eq!(opencode_provider_label("OpenCode Go"), "Go");
        assert_eq!(opencode_provider_label("opencodex"), "opencodex");
    }

    #[test]
    fn agy_lists_tab_separated_models() {
        let models =
            parse_agy_catalog("gemini-3-pro\tGemini 3 Pro\nnot a model\n\n").expect("models");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].label, "Gemini 3 Pro");
        assert!(parse_agy_catalog("").is_err());
    }

    #[test]
    fn the_builtin_claude_catalogue_matches_the_typescript_one() {
        let catalog = builtin_claude_catalog("2026-12-04T00:00:00.000Z".to_owned());
        assert_eq!(
            serde_json::to_value(&catalog).expect("json")["models"][0],
            json!({ "id": "fable", "label": "Fable (latest)", "reasoning": ["low", "medium", "high", "xhigh", "max"], "defaultReasoning": null })
        );
    }
}
