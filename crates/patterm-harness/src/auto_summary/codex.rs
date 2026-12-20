use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use patterm_protocol::auto_summaries::SummaryProvider;
use serde_json::{Value, json};

use super::process::Cli;
use super::{
    ExecutableStamp, OUTPUT_LIMIT, Probe, SummaryError, SummaryRunner, SummaryUsage, contract,
    usage,
};

const FLAGS: &[&str] = &[
    "--ignore-user-config",
    "--ignore-rules",
    "--strict-config",
    "--ephemeral",
];

impl SummaryRunner {
    pub(super) async fn codex(
        &self,
        cli: Cli<'_>,
        model: &str,
        reasoning: Option<&str>,
        prompt: &str,
        input: &str,
    ) -> Result<(String, Vec<SummaryUsage>), SummaryError> {
        let (environment, login) = codex_environment(cli.directory.path(), cli.environment)?;
        let cli = Cli {
            environment: &environment,
            ..cli
        };
        // Declared after the CLI, so it drops before the CLI's directory goes.
        let _login = login;
        let directory = cli.directory.path();
        let stamp = ExecutableStamp::of(&cli.executable);
        let help = self.probe(&cli, stamp.as_ref(), Probe::CodexHelp).await?;
        if !FLAGS.iter().all(|flag| help.contains(flag)) {
            return Err(SummaryError::CodexIsolation);
        }

        // Settings can list a model newer than the bundled catalogue. Only
        // ask Codex to refresh when the bundled data cannot serve this run.
        let bundled = self.probe(&cli, stamp.as_ref(), Probe::Bundled).await;
        let catalog = match bundled.ok().and_then(|raw| catalog(&raw, model)) {
            Some(catalog) => catalog,
            None => {
                let raw = self.probe(&cli, stamp.as_ref(), Probe::Refreshed).await?;
                catalog(&raw, model).ok_or(SummaryError::CodexModel)?
            }
        };
        crate::write_private(
            &directory.join("models.json"),
            catalog.to_string().as_bytes(),
        )
        .and_then(|()| crate::write_private(&directory.join("instructions.txt"), prompt.as_bytes()))
        .map_err(|_| SummaryError::Directory)?;
        let args = codex_args(model, directory, reasoning)?;
        let output = cli.run(&args, input, OUTPUT_LIMIT).await?;
        Ok((
            codex_output(&output).ok_or(SummaryError::CodexResult)?,
            usage::usage(SummaryProvider::Codex, model, &output),
        ))
    }
}

fn codex_environment(
    directory: &Path,
    env: &HashMap<String, String>,
) -> Result<(HashMap<String, String>, Option<AuthCopy>), SummaryError> {
    let source = if let Some(home) = env.get("CODEX_HOME") {
        PathBuf::from(home)
    } else {
        patterm_platform::environment::home(env)
            .ok_or(SummaryError::CodexLogin)?
            .join(".codex")
    };
    let auth =
        std::path::absolute(source.join("auth.json")).map_err(|_| SummaryError::CodexLogin)?;
    if !auth.is_file() {
        return Err(SummaryError::CodexLogin);
    }
    let home = directory.join("codex");
    patterm_platform::fs::create_private_dir(&home).map_err(|_| SummaryError::Directory)?;
    // Native refreshes write through the link. The temporary home admits no
    // other native files, including config.toml and global AGENTS.md.
    let link = home.join("auth.json");
    let copy = match patterm_platform::fs::link_file(&auth, &link) {
        Ok(()) => None,
        Err(_) => Some(AuthCopy::new(auth, link).map_err(|_| SummaryError::Directory)?),
    };
    let mut env = env.clone();
    env.insert(
        "CODEX_HOME".into(),
        home.to_str().ok_or(SummaryError::Directory)?.into(),
    );
    Ok((env, copy))
}

/// Codex's login, copied where it can't be linked, as across Windows drives.
/// Dropping it returns tokens Codex refreshed, written in place as Codex does.
/// A login another Codex changed meanwhile stays: refresh tokens rotate, so
/// the newer one is valid.
struct AuthCopy {
    source: PathBuf,
    copy: PathBuf,
    original: Vec<u8>,
}

impl AuthCopy {
    fn new(source: PathBuf, copy: PathBuf) -> std::io::Result<Self> {
        let original = fs::read(&source)?;
        crate::write_private(&copy, &original)?;
        Ok(Self {
            source,
            copy,
            original,
        })
    }
}

impl Drop for AuthCopy {
    fn drop(&mut self) {
        let Ok(current) = fs::read(&self.copy) else {
            return;
        };
        if current != self.original
            && fs::read(&self.source).is_ok_and(|source| source == self.original)
            && let Err(error) = fs::write(&self.source, current)
        {
            tracing::warn!(%error, "could not save Codex's refreshed login");
        }
    }
}

fn catalog(raw: &str, model: &str) -> Option<Value> {
    let mut catalog: Value = serde_json::from_str(raw).ok()?;
    let models = catalog.get_mut("models")?.as_array_mut()?;
    let entry = models
        .iter_mut()
        .find(|entry| entry["slug"] == model)?
        .as_object_mut()?;
    // Keep the native metadata, with all model-selected tool sources disabled.
    entry.extend([
        ("shell_type".into(), json!("disabled")),
        ("apply_patch_tool_type".into(), Value::Null),
        ("tool_mode".into(), json!("direct")),
        ("multi_agent_version".into(), json!("disabled")),
        ("experimental_supported_tools".into(), json!([])),
        ("supports_search_tool".into(), json!(false)),
        ("include_skills_usage_instructions".into(), json!(false)),
        ("include_plugin_usage_instructions".into(), json!(false)),
        ("include_apps_usage_instructions".into(), json!(false)),
    ]);
    Some(json!({ "models": [entry] }))
}

fn codex_args(
    model: &str,
    directory: &Path,
    reasoning: Option<&str>,
) -> Result<Vec<String>, SummaryError> {
    let catalog = directory.join("models.json");
    let instructions = directory.join("instructions.txt");
    let directory = directory.to_str().ok_or(SummaryError::Directory)?;
    let catalog = catalog.to_str().ok_or(SummaryError::Directory)?;
    let instructions = instructions.to_str().ok_or(SummaryError::Directory)?;

    let mut args = vec!["exec".into()];
    args.extend(FLAGS.iter().copied().map(str::to_owned));
    args.extend(
        [
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--model",
            model,
            "--json",
            "--color",
            "never",
        ]
        .map(str::to_owned),
    );
    let mut set = |key: &str, value: Value| {
        args.extend(["-c".into(), format!("{key}={value}")]);
    };
    for (key, value) in [
        ("model_provider", json!("openai")),
        ("forced_login_method", json!("chatgpt")),
        ("cli_auth_credentials_store", json!("file")),
        ("approval_policy", json!("never")),
        ("model_catalog_json", json!(catalog)),
        ("model_instructions_file", json!(instructions)),
        ("project_doc_max_bytes", json!(0)),
        ("skills.include_instructions", json!(false)),
        ("developer_instructions", json!("")),
        ("web_search", json!("disabled")),
        ("tools.update_plan.enabled", json!(false)),
        (
            "tools.experimental_request_user_input.enabled",
            json!(false),
        ),
        ("history.persistence", json!("none")),
        ("log_dir", json!(directory)),
        ("sqlite_home", json!(directory)),
    ] {
        set(key, value);
    }
    for feature in [
        "shell_tool",
        "view_image",
        "apps",
        "plugins",
        "hooks",
        "memories",
        "multi_agent",
        "multi_agent_v2",
        "code_mode",
        "code_mode_only",
        "browser_use",
        "computer_use",
        "image_generation",
        "goals",
        "sleep_tool",
        "tool_suggest",
        "skill_search",
        "shell_snapshot",
        "workspace_dependencies",
    ] {
        set(&format!("features.{feature}"), json!(false));
    }
    set("features.skip_host_skill_discovery", json!(true));
    if let Some(reasoning) = reasoning {
        set("model_reasoning_effort", json!(reasoning));
    }
    args.push("-".into());
    Ok(args)
}

fn codex_output(output: &str) -> Option<String> {
    let mut completed = false;
    let mut final_message = None;
    for line in contract::trim(output).split('\n') {
        let event: Value = serde_json::from_str(line).ok()?;
        match event["type"].as_str() {
            Some("error" | "turn.failed") => return None,
            Some("turn.completed") => completed = true,
            Some("item.completed") if event["item"]["type"] == "agent_message" => {
                final_message = event["item"]["text"].as_str().map(str::to_owned);
            }
            _ if event.is_null() => return None,
            _ => {}
        }
    }
    if completed { final_message } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_uses_only_a_completed_turn_with_a_final_message() {
        let message = r#"{"type":"item.completed","item":{"type":"agent_message","text":"final"}}"#;
        let completed = r#"{"type":"turn.completed"}"#;
        assert_eq!(
            codex_output(&format!("{message}\r\n{completed}\r\n")).as_deref(),
            Some("final")
        );
        for tail in [
            "",
            r#"{"type":"turn.failed"}"#,
            "{\"type\":\"turn.completed\"}\n{\"type\":\"error\"}",
            "{\"type\":\"turn.completed\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\"}}",
        ] {
            assert!(codex_output(&format!("{message}\n{tail}")).is_none());
        }
    }
}
