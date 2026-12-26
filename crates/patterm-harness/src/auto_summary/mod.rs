//! Stateless native CLI invocations for automatic summaries.

mod codex;
mod contract;
mod process;
mod usage;

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use patterm_protocol::auto_summaries::{AutoSummarySettings, SummaryProvider};
use serde_json::Value;
use tokio::time::{Instant, timeout};

pub use contract::{
    SUMMARY_INPUT_BYTES, SUMMARY_SYSTEM_PROMPT, SUMMARY_TEST_SYSTEM_PROMPT, SummaryContext,
    SummaryCoverage, SummaryMemory, SummaryMode, SummaryResult, input_envelope,
};
pub use usage::SummaryUsage;

use crate::opencode::{OpenCodeDaemon, OpenCodeError};
use process::Cli;

const OUTPUT_LIMIT: usize = 16 * 1024;
const RUN_TIMEOUT: Duration = Duration::from_secs(30);
const CLAUDE_FLAGS: &[&str] = &[
    "--print",
    "--tools",
    "--strict-mcp-config",
    "--mcp-config",
    "--disable-slash-commands",
    "--no-session-persistence",
    "--setting-sources",
    "--settings",
    "--system-prompt",
    "--output-format",
    "--no-chrome",
];

#[derive(Debug, thiserror::Error)]
pub enum SummaryError {
    #[error("{} was not discovered. Install it and sign in with its native CLI.", .0.label())]
    Unavailable(SummaryProvider),
    #[error("Summary input exceeded the limit.")]
    InputLimit,
    #[error("Summary input could not be encoded.")]
    InputFormat,
    #[error("Summary output exceeded the limit.")]
    OutputLimit,
    #[error("Summary cancelled.")]
    Cancelled,
    #[error("Summary timed out.")]
    TimedOut,
    #[error("Could not prepare the isolated summary directory.")]
    Directory,
    #[error("Could not start the summariser CLI.")]
    Start,
    #[error("Could not read the summariser CLI result.")]
    Io,
    #[error("Summariser exited unsuccessfully. Check login, model access, and usage limits.")]
    Exit,
    #[error("This Claude CLI lacks required summary isolation flags. Update Claude Code.")]
    ClaudeIsolation,
    #[error("Summary reasoning requires a newer Claude Code. Update it or use the model default.")]
    ClaudeEffort,
    #[error("Summariser returned invalid JSON.")]
    ClaudeJson,
    #[error(
        "Summary failed. Check Claude login, model access, and subscription usage; no API fallback was used."
    )]
    ClaudeResult,
    #[error(
        "Summary requires Codex file-based ChatGPT login. Run codex -c cli_auth_credentials_store=\"file\" login."
    )]
    CodexLogin,
    #[error("Summary requires a newer Codex CLI with isolated ephemeral execution. Update Codex.")]
    CodexIsolation,
    #[error("Summary model is not in this Codex build. Update Codex or choose an available model.")]
    CodexModel,
    #[error("Summary failed. Check Codex login, model access, and output format.")]
    CodexResult,
    #[error("Summary requires an OpenCode OpenAI model ID, for example gpt-5.6-luna.")]
    OpenCodeModel,
    #[error(
        "Summary requires a running OpenCode service that supports /api/generate. Start or update OpenCode."
    )]
    OpenCodeUnavailable,
    #[error(transparent)]
    OpenCodeDaemon(#[from] OpenCodeError),
    #[error("Summariser did not return a short summary in the required format.")]
    ResultFormat,
}

/// A provider reply's validation result and the usage reported alongside it.
/// Usage is kept even when the reply does not match the required shape.
pub struct SummaryOutput {
    pub result: Result<SummaryResult, SummaryError>,
    pub usage: Vec<SummaryUsage>,
}

pub struct SummaryRequest<'a> {
    /// The available executable from discovery for `settings.provider`.
    pub executable: Option<&'a Path>,
    /// The validated settings snapshot, including the selected model and reasoning.
    pub settings: &'a AutoSummarySettings,
    pub text: &'a str,
    pub mode: SummaryMode,
    pub context: &'a SummaryContext,
    /// Transport to an already-running daemon, required for OpenCode.
    pub opencode: Option<&'a OpenCodeDaemon>,
}

/// Keeps the bounded help and model probes shared across invocations.
pub struct SummaryRunner {
    environment: HashMap<String, String>,
    probes: Mutex<VecDeque<CachedProbe>>,
}

impl SummaryRunner {
    /// Filters the caller's login environment for native summary CLI calls.
    pub fn new(environment: &HashMap<String, String>) -> Self {
        Self {
            environment: summary_environment(environment),
            probes: Mutex::default(),
        }
    }

    /// The cancellation future resolves when the caller asks to stop.
    /// Dropping this future also ends the private process group.
    pub async fn run(
        &self,
        request: SummaryRequest<'_>,
        cancelled: impl Future<Output = ()>,
    ) -> Result<SummaryOutput, SummaryError> {
        let input = contract::input(request.context, request.text, request.mode)?;
        let needs_memory = request.context.memory.is_some();
        let (text, usage) = tokio::select! {
            biased;
            () = cancelled => return Err(SummaryError::Cancelled),
            result = timeout(RUN_TIMEOUT, self.run_isolated(request, &input)) =>
                result.map_err(|_| SummaryError::TimedOut)??,
        };
        Ok(SummaryOutput {
            result: contract::result(&text, needs_memory),
            usage,
        })
    }

    async fn run_isolated(
        &self,
        request: SummaryRequest<'_>,
        input: &str,
    ) -> Result<(String, Vec<SummaryUsage>), SummaryError> {
        let provider = request.settings.provider;
        let executable = request
            .executable
            .ok_or(SummaryError::Unavailable(provider))?;
        let model = request.settings.models.of(provider);
        let prompt = request.mode.prompt();
        let cli = || Cli::new(executable, &self.environment);
        match provider {
            SummaryProvider::Claude => {
                self.claude(
                    &cli()?,
                    model,
                    request.settings.reasoning.claude.as_deref(),
                    prompt,
                    input,
                )
                .await
            }
            SummaryProvider::Codex => {
                self.codex(
                    cli()?,
                    model,
                    request.settings.reasoning.codex.as_deref(),
                    prompt,
                    input,
                )
                .await
            }
            SummaryProvider::Opencode => {
                let model = model.strip_prefix("openai/").unwrap_or(model);
                if model.is_empty() || model.contains(['/', '#']) {
                    return Err(SummaryError::OpenCodeModel);
                }
                let daemon = request.opencode.ok_or(SummaryError::OpenCodeUnavailable)?;
                let prompt = format!("{prompt}\n\n{input}");
                let text = daemon
                    .generate("openai", model, &prompt)
                    .await?
                    .ok_or(SummaryError::OpenCodeUnavailable)?;
                Ok((text, Vec::new()))
            }
        }
    }

    async fn claude(
        &self,
        cli: &Cli<'_>,
        model: &str,
        reasoning: Option<&str>,
        prompt: &str,
        input: &str,
    ) -> Result<(String, Vec<SummaryUsage>), SummaryError> {
        let stamp = ExecutableStamp::of(&cli.executable);
        let help = self.probe(cli, stamp.as_ref(), Probe::ClaudeHelp).await?;
        if !CLAUDE_FLAGS.iter().all(|flag| help.contains(flag)) {
            return Err(SummaryError::ClaudeIsolation);
        }
        if reasoning.is_some() && !help.contains("--effort") {
            return Err(SummaryError::ClaudeEffort);
        }
        let output = cli
            .run(&claude_args(model, reasoning, prompt), input, OUTPUT_LIMIT)
            .await?;
        Ok((
            claude_output(&output)?,
            usage::usage(SummaryProvider::Claude, model, &output),
        ))
    }

    async fn probe(
        &self,
        cli: &Cli<'_>,
        stamp: Option<&ExecutableStamp>,
        probe: Probe,
    ) -> Result<Arc<str>, SummaryError> {
        if let Some(stamp) = stamp {
            let cache = crate::lock(&self.probes);
            if let Some(entry) = cache
                .iter()
                .find(|entry| probe == entry.probe && stamp == &entry.stamp)
                && entry.expires.is_none_or(|expires| expires > Instant::now())
            {
                return Ok(entry.output.clone());
            }
        }

        let (args, limit): (&[&str], _) = match probe {
            Probe::ClaudeHelp => (&["--help"], 64 * 1024),
            Probe::CodexHelp => (&["exec", "--help"], 64 * 1024),
            Probe::Bundled => (&["debug", "models", "--bundled"], 2 * 1024 * 1024),
            Probe::Refreshed => (&["debug", "models"], 2 * 1024 * 1024),
        };
        let output: Arc<str> = cli.run(args, "", limit).await?.into();
        if let Some(stamp) = stamp {
            let mut cache = crate::lock(&self.probes);
            let entry = CachedProbe {
                stamp: stamp.clone(),
                probe,
                output: output.clone(),
                expires: (probe == Probe::Refreshed)
                    .then(|| Instant::now() + Duration::from_secs(300)),
            };
            if let Some(held) = cache
                .iter_mut()
                .find(|held| probe == held.probe && stamp == &held.stamp)
            {
                *held = entry;
            } else {
                if cache.iter().filter(|entry| entry.probe == probe).count() >= 32
                    && let Some(oldest) = cache.iter().position(|entry| entry.probe == probe)
                {
                    cache.remove(oldest);
                }
                cache.push_back(entry);
            }
        }
        Ok(output)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    ClaudeHelp,
    CodexHelp,
    Bundled,
    Refreshed,
}

#[derive(Clone, PartialEq, Eq)]
struct ExecutableStamp {
    path: PathBuf,
    modified: SystemTime,
    size: u64,
}

impl ExecutableStamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok()?;
        Some(Self {
            path: path.to_owned(),
            modified: metadata.modified().ok()?,
            size: metadata.len(),
        })
    }
}

struct CachedProbe {
    stamp: ExecutableStamp,
    probe: Probe,
    output: Arc<str>,
    expires: Option<Instant>,
}

fn summary_environment(env: &HashMap<String, String>) -> HashMap<String, String> {
    /// What Windows programs need to start, find the user's profile and run
    /// scripts.
    const WINDOWS: &[&str] = &[
        "SystemRoot",
        "SystemDrive",
        "windir",
        "ComSpec",
        "PATHEXT",
        "USERNAME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "CommonProgramFiles",
        "CommonProgramFiles(x86)",
        "CommonProgramW6432",
        "PROCESSOR_ARCHITECTURE",
    ];
    // Preserve native login locations and omit provider overrides and API keys.
    let names = [
        "HOME",
        "PATH",
        "SHELL",
        "LANG",
        "LC_ALL",
        "USER",
        "LOGNAME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ];
    let mut result: HashMap<_, _> = names
        .iter()
        .chain(if cfg!(windows) { WINDOWS } else { &[] })
        .filter_map(|name| {
            patterm_platform::environment::value(env, name)
                .map(|value| ((*name).to_owned(), value.to_owned()))
        })
        .collect();
    result.insert(
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
        "1".into(),
    );
    result
}

fn claude_args<'a>(model: &'a str, reasoning: Option<&'a str>, prompt: &'a str) -> Vec<&'a str> {
    let mut args = vec!["--print", "--model", model];
    if let Some(level) = reasoning {
        args.extend(["--effort", level]);
    }
    args.extend([
        "--output-format",
        "json",
        "--no-session-persistence",
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--disable-slash-commands",
        "--setting-sources",
        "",
        "--settings",
        r#"{"disableAllHooks":true,"claudeMdExcludes":["**"],"autoMemoryEnabled":false}"#,
        "--no-chrome",
        "--system-prompt",
        prompt,
    ]);
    args
}

fn claude_output(output: &str) -> Result<String, SummaryError> {
    let envelope: Value = serde_json::from_str(output).map_err(|_| SummaryError::ClaudeJson)?;
    let is_error = match &envelope["is_error"] {
        Value::Null | Value::Bool(false) => false,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        _ => true,
    };
    if envelope["type"] != "result" || envelope["subtype"] != "success" || is_error {
        return Err(SummaryError::ClaudeResult);
    }
    envelope["result"]
        .as_str()
        .map(str::to_owned)
        .ok_or(SummaryError::ClaudeResult)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "contract fixtures must succeed")]
mod tests {
    use std::fs;
    use std::future::{pending, ready};

    use patterm_protocol::auto_summaries::{SummaryModels, SummaryReasoning};
    use serde_json::json;

    use super::*;

    fn fixture(directory: &Path, script: &str) -> PathBuf {
        let path = directory.join("summary-cli");
        // A child writes it. If this process did, a test starting something at that moment would
        // inherit the open file, and Linux refuses to run a file that is open for writing.
        let written = std::process::Command::new("/bin/sh")
            .args(["-c", r#"printf '%s' "$1" > "$0" && chmod 700 "$0""#])
            .arg(&path)
            .arg(format!("#!/bin/sh\nset -eu\n{script}"))
            .status()
            .unwrap();
        assert!(written.success());
        path
    }

    fn relative_to(base: &Path, target: &Path) -> PathBuf {
        let base: Vec<_> = base.components().collect();
        let target: Vec<_> = target.components().collect();
        let shared = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
        let mut relative = PathBuf::new();
        for _ in shared..base.len() {
            relative.push("..");
        }
        for component in &target[shared..] {
            relative.push(component.as_os_str());
        }
        relative
    }

    fn environment(directory: &Path) -> HashMap<String, String> {
        [
            ("HOME", directory.to_str().unwrap()),
            ("PATH", "/usr/bin:/bin"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "synthetic-oauth"),
            ("OPENAI_API_KEY", "synthetic-api"),
            ("PATTERM_PROCESS_ID", "synthetic-process"),
            ("NODE_OPTIONS", "synthetic-option"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
    }

    fn request<'a>(
        executable: &'a Path,
        settings: &'a AutoSummarySettings,
        context: &'a SummaryContext,
    ) -> SummaryRequest<'a> {
        SummaryRequest {
            executable: Some(executable),
            settings,
            context,
            text: "synthetic input",
            mode: SummaryMode::Test,
            opencode: None,
        }
    }

    #[tokio::test]
    async fn claude_isolation_environment_stdin_and_probe_cache() {
        let scratch = tempfile::tempdir().unwrap();
        let executable = fixture(
            scratch.path(),
            r#"
if [ "$1" = --help ]; then
    printf probe >> "$HOME/probes"
    echo '--print --tools --strict-mcp-config --mcp-config --disable-slash-commands --no-session-persistence --setting-sources --settings --system-prompt --output-format --no-chrome --effort'
    exit
fi
[ "$(ls -ld . | cut -c1-10)" = drwx------ ]
[ "$CLAUDE_CODE_OAUTH_TOKEN" = synthetic-oauth ]
[ "$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" = 1 ]
[ -z "${PATTERM_PROCESS_ID+x}${OPENAI_API_KEY+x}${NODE_OPTIONS+x}" ]
printf '%s\n' "$@" > "$HOME/argv"
printf '%s' "$PWD" > "$HOME/cwd"
cat > "$HOME/input"
printf 'unretained diagnostics' >&2
echo '{"type":"result","subtype":"success","result":"{\"summary\":\" patterm okay \"}","usage":{"input_tokens":10,"cache_read_input_tokens":2,"cache_creation_input_tokens":1,"output_tokens":5,"cache_creation":{"ephemeral_1h_input_tokens":3},"output_tokens_details":{"thinking_tokens":4}},"total_cost_usd":0.1}'
"#,
        );
        let runner = SummaryRunner::new(&environment(scratch.path()));
        let settings = AutoSummarySettings {
            reasoning: SummaryReasoning {
                claude: Some("low".into()),
                ..SummaryReasoning::default()
            },
            ..AutoSummarySettings::default()
        };
        let context = SummaryContext::default();
        for _ in 0..2 {
            let result = runner
                .run(request(&executable, &settings, &context), pending())
                .await
                .unwrap();
            assert_eq!(result.result.expect("summary").summary, "patterm okay");
            let usage = &result.usage[0];
            assert_eq!(
                (
                    usage.model.as_str(),
                    usage.input_tokens,
                    usage.cache_read_tokens,
                    usage.cache_write_tokens,
                    usage.cache_write_1h_tokens,
                    usage.output_tokens,
                    usage.reasoning_tokens,
                    usage.reported_cost,
                ),
                ("haiku", 10, 2, 1, 3, 5, 4, Some(0.1))
            );
        }
        let read = |file| fs::read_to_string(scratch.path().join(file)).unwrap();
        assert_eq!(read("probes"), "probe");
        assert_eq!(read("input"), r#"{"terminal_output":"synthetic input"}"#);
        assert!(!Path::new(&read("cwd")).exists());
        assert_eq!(
            read("argv").lines().collect::<Vec<_>>(),
            [
                "--print",
                "--model",
                "haiku",
                "--effort",
                "low",
                "--output-format",
                "json",
                "--no-session-persistence",
                "--tools",
                "",
                "--strict-mcp-config",
                "--mcp-config",
                r#"{"mcpServers":{}}"#,
                "--disable-slash-commands",
                "--setting-sources",
                "",
                "--settings",
                r#"{"disableAllHooks":true,"claudeMdExcludes":["**"],"autoMemoryEnabled":false}"#,
                "--no-chrome",
                "--system-prompt",
                SUMMARY_TEST_SYSTEM_PROMPT
            ]
        );

        fixture(scratch.path(), "echo --print");
        assert!(matches!(
            runner
                .run(request(&executable, &settings, &context), pending())
                .await,
            Err(SummaryError::ClaudeIsolation)
        ));
    }

    #[tokio::test]
    async fn relative_discovered_executable_runs_from_the_private_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let executable = fixture(
            scratch.path(),
            r#"
if [ "$1" = --help ]; then
    echo '--print --tools --strict-mcp-config --mcp-config --disable-slash-commands --no-session-persistence --setting-sources --settings --system-prompt --output-format --no-chrome --effort'
    exit
fi
[ "$(ls -ld . | cut -c1-10)" = drwx------ ]
echo '{"type":"result","subtype":"success","result":"{\"summary\":\"patterm okay\"}"}'
"#,
        );
        let relative = relative_to(&std::env::current_dir().unwrap(), &executable);
        assert!(!relative.is_absolute());
        let runner = SummaryRunner::new(&environment(scratch.path()));
        let settings = AutoSummarySettings::default();
        let context = SummaryContext::default();
        let result = runner
            .run(
                SummaryRequest {
                    executable: Some(&relative),
                    ..request(&executable, &settings, &context)
                },
                pending(),
            )
            .await
            .unwrap();
        assert_eq!(result.result.expect("summary").summary, "patterm okay");
    }

    #[tokio::test]
    async fn codex_uses_only_linked_auth_and_refreshes_catalogue_on_miss() {
        let scratch = tempfile::tempdir().unwrap();
        let native = scratch.path().join(".codex");
        fs::create_dir(&native).unwrap();
        fs::write(native.join("auth.json"), "{}").unwrap();
        fs::write(native.join("config.toml"), "# synthetic config").unwrap();
        fs::write(native.join("AGENTS.md"), "synthetic instructions").unwrap();
        let executable = fixture(
            scratch.path(),
            r#"
[ -L "$CODEX_HOME/auth.json" ]
[ -f "$CODEX_HOME/auth.json" ]
[ ! -e "$CODEX_HOME/config.toml" ] && [ ! -e "$CODEX_HOME/AGENTS.md" ]
case "$1:${2-}" in
exec:--help)
    echo '--ignore-user-config --ignore-rules --strict-config --ephemeral' ;;
debug:models)
    if [ "${3-}" = --bundled ]; then
        printf bundled >> "$HOME/probes"
        echo '{"models":[{"slug":"bundled-model"}]}'
    else
        printf refreshed >> "$HOME/probes"
        echo '{"models":[{"slug":"newer-model","native_metadata":42,"experimental_supported_tools":["shell"]}]}'
    fi ;;
exec:--ignore-user-config)
    [ "$(ls -ld models.json | cut -c1-10)" = -rw------- ]
    [ "$(ls -ld instructions.txt | cut -c1-10)" = -rw------- ]
    printf '%s\n' "$@" > "$HOME/argv"
    printf '%s' "$PWD" > "$HOME/cwd"
    cat models.json > "$HOME/catalog"
    cat instructions.txt > "$HOME/instructions"
    cat > "$HOME/input"
    printf '{"synthetic_refresh":true}' > "$CODEX_HOME/auth.json"
    echo '{"type":"item.completed","item":{"type":"agent_message","text":"old intermediate message"}}'
    echo '{"type":"item.completed","item":{"type":"agent_message","text":"{\"summary\":\"patterm okay\"}"}}'
    echo '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":5}}' ;;
*) exit 7;;
esac
"#,
        );
        let runner = SummaryRunner::new(&environment(scratch.path()));
        let mut settings = AutoSummarySettings {
            provider: SummaryProvider::Codex,
            models: SummaryModels {
                codex: "newer-model".into(),
                ..SummaryModels::default()
            },
            ..AutoSummarySettings::default()
        };
        let context = SummaryContext::default();
        for _ in 0..2 {
            let result = runner
                .run(request(&executable, &settings, &context), pending())
                .await
                .unwrap();
            assert_eq!(result.result.expect("summary").summary, "patterm okay");
            let usage = &result.usage[0];
            assert_eq!(
                (
                    usage.model.as_str(),
                    usage.input_tokens,
                    usage.output_tokens,
                ),
                ("newer-model", 10, 5)
            );
        }
        let read = |file| fs::read_to_string(scratch.path().join(file)).unwrap();
        assert_eq!(read("probes"), "bundledrefreshed");
        assert_eq!(read("instructions"), SUMMARY_TEST_SYSTEM_PROMPT);
        assert_eq!(read("input"), r#"{"terminal_output":"synthetic input"}"#);
        assert_eq!(read(".codex/auth.json"), r#"{"synthetic_refresh":true}"#);
        assert_eq!(read(".codex/config.toml"), "# synthetic config");
        let cwd = read("cwd");
        assert!(!Path::new(&cwd).exists());
        let argv = read("argv");
        let args: Vec<_> = argv.lines().collect();
        let (prefix, rest) = args.split_at(13);
        assert_eq!(
            prefix,
            [
                "exec",
                "--ignore-user-config",
                "--ignore-rules",
                "--strict-config",
                "--ephemeral",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--model",
                "newer-model",
                "--json",
                "--color",
                "never",
            ]
        );
        assert_eq!(rest.last(), Some(&"-"));
        let (pairs, remainder) = rest[..rest.len() - 1].as_chunks::<2>();
        assert!(remainder.is_empty());
        let overrides: Vec<_> = pairs
            .iter()
            .map(|[flag, value]| {
                assert_eq!(*flag, "-c");
                *value
            })
            .collect();
        assert_eq!(
            &overrides[..15],
            [
                r#"model_provider="openai""#,
                r#"forced_login_method="chatgpt""#,
                r#"cli_auth_credentials_store="file""#,
                r#"approval_policy="never""#,
                &format!("model_catalog_json=\"{cwd}/models.json\""),
                &format!("model_instructions_file=\"{cwd}/instructions.txt\""),
                "project_doc_max_bytes=0",
                "skills.include_instructions=false",
                "developer_instructions=\"\"",
                r#"web_search="disabled""#,
                "tools.update_plan.enabled=false",
                "tools.experimental_request_user_input.enabled=false",
                r#"history.persistence="none""#,
                &format!("log_dir=\"{cwd}\""),
                &format!("sqlite_home=\"{cwd}\""),
            ]
        );
        assert_eq!(
            overrides[15..],
            [
                "features.shell_tool=false",
                "features.view_image=false",
                "features.apps=false",
                "features.plugins=false",
                "features.hooks=false",
                "features.memories=false",
                "features.multi_agent=false",
                "features.multi_agent_v2=false",
                "features.code_mode=false",
                "features.code_mode_only=false",
                "features.browser_use=false",
                "features.computer_use=false",
                "features.image_generation=false",
                "features.goals=false",
                "features.sleep_tool=false",
                "features.tool_suggest=false",
                "features.skill_search=false",
                "features.shell_snapshot=false",
                "features.workspace_dependencies=false",
                "features.skip_host_skill_discovery=true",
                r#"model_reasoning_effort="low""#,
            ]
        );
        assert_eq!(
            serde_json::from_str::<Value>(&read("catalog")).unwrap(),
            json!({
                "models": [{
                    "slug": "newer-model", "native_metadata": 42, "shell_type": "disabled", "apply_patch_tool_type": null,
                    "tool_mode": "direct", "multi_agent_version": "disabled", "experimental_supported_tools": [],
                    "supports_search_tool": false, "include_skills_usage_instructions": false,
                    "include_plugin_usage_instructions": false, "include_apps_usage_instructions": false,
                }]
            })
        );

        settings.models.codex = "unknown-model".into();
        assert!(matches!(
            runner
                .run(request(&executable, &settings, &context), pending())
                .await,
            Err(SummaryError::CodexModel)
        ));
        fs::remove_file(native.join("auth.json")).unwrap();
        assert!(matches!(
            runner
                .run(request(&executable, &settings, &context), pending())
                .await,
            Err(SummaryError::CodexLogin)
        ));
    }

    #[tokio::test]
    async fn opencode_requires_the_daemon_and_an_openai_model() {
        let scratch = tempfile::tempdir().unwrap();
        let executable = scratch.path().join("unused-cli");
        let runner = SummaryRunner::new(&environment(scratch.path()));
        let mut settings = AutoSummarySettings {
            provider: SummaryProvider::Opencode,
            ..AutoSummarySettings::default()
        };
        let context = SummaryContext::default();
        assert!(matches!(
            runner
                .run(request(&executable, &settings, &context), pending())
                .await,
            Err(SummaryError::OpenCodeUnavailable)
        ));
        for invalid in ["anthropic/other", "openai/", "synthetic#other"] {
            settings.models.opencode = invalid.into();
            assert!(matches!(
                runner
                    .run(request(&executable, &settings, &context), pending())
                    .await,
                Err(SummaryError::OpenCodeModel)
            ));
        }
        assert!(matches!(
            runner
                .run(request(&executable, &settings, &context), ready(()))
                .await,
            Err(SummaryError::Cancelled)
        ));
        assert!(matches!(
            runner
                .run(
                    SummaryRequest {
                        executable: None,
                        ..request(&executable, &settings, &context)
                    },
                    pending()
                )
                .await,
            Err(SummaryError::Unavailable(SummaryProvider::Opencode))
        ));
    }
}
