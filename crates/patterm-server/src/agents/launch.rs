//! Launching an Integrated agent: its rows, its private files, and its
//! harness's launch on the current harness host (TypeScript
//! `HarnessLauncher`).
//!
//! The process and session rows are written before the CLI starts, so the
//! agent's helper resolves its identity while the CLI is still loading its
//! tools; the TypeScript server reserved launching identities for this. A
//! launch that fails marks both rows ended.

use std::path::{Path, PathBuf};

use laravel::db::{self, AnyTransaction};
use laravel::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harness_host::{
    AgyLaunch, ClaudeLaunch, CodexInstructions, CodexLaunch, Launch, OpenCodeDaemon,
    OpenCodeLaunch, REFUSED_UNMATERIALISED_CODEX_THREAD, SessionInfo, Start,
};
use serde::Serialize;
use serde_json::json;

use super::context;
use super::delivery::{Helper, SessionFiles, uses_code_mode};
use crate::bots::Bots;
use crate::config::ServerConfig;
use crate::database::{APP, APP_READ};
use crate::harness::Harnesses;
use crate::hosts::{Supervisor, child_environment};
use crate::mcp::external::delivery::LaunchEntries;
use crate::memory::{ASSISTANT_BOT_ID, MemoryCaller, Role};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

/// What to launch, with the harness, executable and model already chosen.
#[derive(Clone, Debug)]
pub struct Plan {
    pub harness: String,
    pub executable: PathBuf,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub project_id: String,
    pub worktree_id: Option<String>,
    pub cwd: String,
    /// Who asked: an agent's session ID, or `user`.
    pub actor_id: Option<String>,
    pub parent_process_id: Option<String>,
    pub session_role: String,
    pub bot_id: Option<String>,
    /// The name the user or agent gave it.
    pub name: Option<String>,
    pub resume: Option<Resume>,
    /// Keeps the process ID and session of an agent being restarted.
    pub replacing: Option<Replacing>,
}

/// A conversation to continue.
#[derive(Clone, Debug, Default)]
pub struct Resume {
    pub resume_id: String,
    /// The session it came from, whose todos and links it inherits.
    pub source_session_id: Option<String>,
    /// A restart picks up changed MCP servers.
    pub reconnect_mcp: bool,
    pub restore_saved_settings: bool,
}

/// The rows a relaunch reuses: the process keeps its ID and place.
#[derive(Clone, Debug)]
pub struct Replacing {
    pub process_id: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Launched {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
}

pub fn display_name(harness: &str) -> &'static str {
    match harness {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "agy" => "Antigravity",
        _ => "Agent",
    }
}

/// The context to send and, for a bot, the digest of its base instructions.
async fn context_of(plan: &Plan, figures: bool) -> laravel::Result<(String, Option<String>)> {
    match plan.session_role.as_str() {
        "assistant" | "bot" => {
            let bot_id = plan.bot_id.as_deref().unwrap_or(ASSISTANT_BOT_ID);
            laravel::resolve::<Bots>()
                .await?
                .context(bot_id, &plan.harness)
                .await
        }
        "routine" => Ok((context::routine(), None)),
        _ => {
            let text = context::project(&plan.project_id, figures, uses_code_mode(&plan.harness));
            Ok((with_memory(plan, text).await?, None))
        }
    }
}

/// The most a launch context holds with its memory, as JSON.
const CONTEXT_BYTES: usize = 7900;

/// A project agent's context with as much of the shared-memory snapshot as
/// fits (TypeScript `withMemory`). JSON escaping grows notes, so the limit
/// shrinks until the whole text fits. Routines get theirs another way.
async fn with_memory(plan: &Plan, text: String) -> laravel::Result<String> {
    let caller = MemoryCaller {
        role: Role::Agent,
        bot: None,
        project_id: Some(plan.project_id.clone()),
        session_id: None,
        name: None,
        harness: Some(plan.harness.clone()),
    };
    let json_len = |value: &str| serde_json::to_string(value).map_or(usize::MAX, |json| json.len());
    let room = CONTEXT_BYTES.saturating_sub(json_len(&text).saturating_add(2));
    let mut limit = room.min(4000);
    while limit >= 1000 {
        let snapshot = crate::memory::snapshot(&caller, Some(limit)).await?;
        if snapshot.is_empty() {
            break;
        }
        let joined = format!("{text}\n\n{snapshot}");
        if json_len(&joined) <= CONTEXT_BYTES {
            return Ok(joined);
        }
        limit -= 500;
    }
    Ok(text)
}

/// Registers the agent and starts it. Returns once the harness host holds
/// the session; its first prompt is the caller's to send.
pub async fn launch(plan: Plan) -> laravel::Result<(Launched, SessionInfo)> {
    let config = laravel::resolve::<ServerConfig>().await?;
    let harnesses = laravel::resolve::<Harnesses>().await?;
    let supervisor = laravel::resolve::<Supervisor>().await?;
    let identity = format!("mcp_{}", uuid::Uuid::new_v4());
    let name = plan
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| display_name(&plan.harness).to_owned(), str::to_owned);
    let registered = register(&plan, &identity, &name).await?;
    // Off the launch's path, as the TypeScript launcher's setImmediate was.
    let indexed = registered.session_id.clone();
    laravel::task::spawn(async move { crate::search::reindex_session(&indexed).await });
    let launched = Launched {
        session_id: registered.session_id.clone(),
        process_id: registered.process_id.clone(),
        harness: plan.harness.clone(),
        name,
    };

    let started = async {
        let files = SessionFiles::create(&config, &launched.session_id)
            .map_err(|error| failed(format!("the agent's files could not be written: {error}")))?;
        let saved = saved_settings(&plan, &launched.session_id).await?;
        // Agents hear about html_render only while figures are on.
        let figures = crate::figures::enabled().await?;
        let (context, mut instructions) = context_of(&plan, figures).await?;
        // The user's MCP servers, in this harness's form behind Patterm's
        // shims.
        let helper = Helper::of(&config);
        let external = crate::mcp::external::delivery::launch_entries(
            &plan.harness,
            &helper.binary,
            &helper.socket,
            &files.identity_file(),
            Path::new(&plan.cwd),
        )
        .await?;
        let mut launch = assemble(&config, &plan, &files, &identity, &saved, context, external)?;
        if let Launch::Codex(codex) = &mut launch {
            codex.instructions =
                codex_instructions(codex.resume_id.as_deref(), instructions.take()).await?;
        }
        // A resumed OpenCode session goes on settling what it was tracking.
        if let (Launch::OpenCode(opencode), Some(resume)) = (&mut launch, &plan.resume) {
            opencode.tracked = super::opencode::tracked(&resume.resume_id).await?;
        }
        let start = Start {
            session_id: launched.session_id.clone(),
            images: Some(config.transcript_images()),
            launch,
        };
        if let Some(instructions) = instructions {
            // A host can survive the server as soon as it accepts the launch.
            db::connection(APP)?
                .query(
                    "update sessions set runtime_state = json_set(
                       coalesce(runtime_state, '{}'), '$.botInstructions', ?) where id = ?",
                )
                .bind(instructions)
                .bind(&launched.session_id)
                .statement()
                .await?;
        }
        harnesses
            .start(&supervisor, start)
            .await
            .map_err(launch_failure)
    }
    .await;
    match started {
        Ok(info) => {
            if let Some(predecessor) = &registered.predecessor {
                inherit(&launched.session_id, &plan.project_id, predecessor).await?;
            }
            record_started(&plan, &launched, &info).await?;
            Ok((launched, info))
        }
        Err(error) => {
            ended(&launched, "failed", Some(&error.to_string())).await?;
            // It never held the conversation, so a later resume takes
            // context from the session that did.
            db::connection(APP)?
                .query("update sessions set resume_id = null where id = ?")
                .bind(&launched.session_id)
                .statement()
                .await?;
            SessionFiles::existing(&config, &launched.session_id).remove();
            Err(error)
        }
    }
}

/// Starts a hibernated agent's CLI again under its own session, MCP
/// identity and conversation, with the settings it last saved (TypeScript
/// `HarnessLauncher.wakeIntegrated`). It leaves `hibernatedAt` for the
/// caller to clear once the agent is followed, so a failed wake, or a
/// restart before it's followed, keeps it hibernated.
pub async fn wake(session_id: &str) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct Row {
        process_id: String,
        project_id: String,
        harness: String,
        model: Option<String>,
        reasoning: Option<String>,
        service_tier: Option<String>,
        cwd: Option<String>,
        process_cwd: Option<String>,
        worktree_id: Option<String>,
        resume_id: Option<String>,
        session_role: String,
        bot_id: Option<String>,
        mcp_identity: Option<String>,
        display_name: Option<String>,
        parent_process_id: Option<String>,
        saved: Option<String>,
    }
    let row = db::connection(APP_READ)?
        .query(
            "select sessions.process_id, sessions.project_id, sessions.harness, sessions.model,
               sessions.reasoning, sessions.service_tier, sessions.cwd, processes.cwd as process_cwd,
               sessions.worktree_id, sessions.resume_id, sessions.session_role, sessions.bot_id,
               sessions.mcp_identity, sessions.display_name, processes.parent_process_id,
               json_extract(sessions.runtime_state, '$.saved') as saved
             from sessions join processes on processes.id = sessions.process_id
             where sessions.id = ? and sessions.exited_at is null and processes.status = 'running'",
        )
        .bind(session_id)
        .select_one_as::<Row>()
        .await?
        .ok_or_else(|| unwakeable("it has ended".to_owned()))?;
    let (Some(resume_id), Some(identity)) = (row.resume_id.clone(), row.mcp_identity.clone())
    else {
        return Err(unwakeable("it has no conversation to resume".to_owned()));
    };
    let harness = patterm_protocol::harnesses::HarnessId::parse(&row.harness)
        .ok_or_else(|| unwakeable(format!("unknown harness: {}", row.harness)))?;
    let executable = crate::harnesses::executable(harness)
        .await?
        .ok_or_else(|| unwakeable(format!("harness not available: {}", row.harness)))?;
    let config = laravel::resolve::<ServerConfig>().await?;
    let harnesses = laravel::resolve::<Harnesses>().await?;
    let supervisor = laravel::resolve::<Supervisor>().await?;
    let plan = Plan {
        harness: row.harness.clone(),
        executable,
        model: row.model,
        reasoning: row.reasoning,
        service_tier: row.service_tier,
        project_id: row.project_id,
        worktree_id: row.worktree_id,
        cwd: row
            .cwd
            .or(row.process_cwd)
            .unwrap_or_else(|| "/".to_owned()),
        actor_id: None,
        parent_process_id: row.parent_process_id,
        session_role: row.session_role,
        bot_id: row.bot_id,
        name: row.display_name,
        resume: Some(Resume {
            resume_id,
            source_session_id: None,
            reconnect_mcp: false,
            restore_saved_settings: true,
        }),
        replacing: Some(Replacing {
            process_id: row.process_id,
        }),
    };
    let saved = row
        .saved
        .and_then(|saved| serde_json::from_str(&saved).ok())
        .unwrap_or(serde_json::Value::Null);
    let files = SessionFiles::create(&config, session_id)
        .map_err(|error| unwakeable(format!("the agent's files could not be written: {error}")))?;
    let figures = crate::figures::enabled().await?;
    let (context, mut instructions) = context_of(&plan, figures).await?;
    let helper = Helper::of(&config);
    let external = crate::mcp::external::delivery::launch_entries(
        &plan.harness,
        &helper.binary,
        &helper.socket,
        &files.identity_file(),
        Path::new(&plan.cwd),
    )
    .await?;
    let mut launch = assemble(&config, &plan, &files, &identity, &saved, context, external)?;
    if let Launch::Codex(codex) = &mut launch {
        codex.instructions =
            codex_instructions(codex.resume_id.as_deref(), instructions.take()).await?;
    }
    let start = Start {
        session_id: session_id.to_owned(),
        images: Some(config.transcript_images()),
        launch,
    };
    let retry_unmaterialised =
        plan.harness == "codex" && matches!(plan.session_role.as_str(), "assistant" | "bot");
    let info = match harnesses.start(&supervisor, start.clone()).await {
        Ok(info) => info,
        Err(crate::hosts::HostError::StartRefused { reason, .. })
            if retry_unmaterialised && reason == REFUSED_UNMATERIALISED_CODEX_THREAD =>
        {
            tracing::warn!(
                session_id,
                "a hibernated Codex bot's thread was never saved; starting without it"
            );
            let mut fresh = start;
            if let Launch::Codex(codex) = &mut fresh.launch {
                codex.resume_id = None;
                // A fresh thread takes the current instructions as its own;
                // there is no earlier thread to update.
                if let Some(instructions) = &mut codex.instructions {
                    instructions.refresh = false;
                }
            }
            harnesses
                .start(&supervisor, fresh)
                .await
                .map_err(|error| wake_failure(session_id, error))?
        }
        Err(error) => return Err(wake_failure(session_id, error)),
    };
    // Decided by the write: a session that ended while its CLI started
    // keeps its end, and the CLI stops again.
    let woken = db::connection(APP)?
        .query(
            "update sessions set resume_id = ?, runtime_state = json_patch(json_set(
               coalesce(runtime_state, '{}'), '$.hostKind', 'harness', '$.epoch', ?), ?)
             where id = ? and exited_at is null",
        )
        .bind(&info.native_id)
        .bind(&info.epoch)
        .bind(
            json!({
                "botInstructions": instructions,
                "codexInstructions": info.codex_instructions,
            })
            .to_string(),
        )
        .bind(session_id)
        .statement()
        .await?;
    if woken.rows_affected() == 0 {
        if let Err(error) = harnesses.stop(session_id).await {
            tracing::warn!(%error, session_id, "a woken agent whose session ended would not stop");
        }
        return Err(unwakeable("it has ended".to_owned()));
    }
    if let Some(saved) = &info.saved {
        save_settings(session_id, saved).await?;
    }
    Ok(())
}

/// Compare with a digest the harness actually applied to this native thread.
async fn codex_instructions(
    thread_id: Option<&str>,
    digest: Option<String>,
) -> laravel::Result<Option<CodexInstructions>> {
    let Some(digest) = digest else {
        return Ok(None);
    };
    let refresh = if let Some(thread_id) = thread_id {
        let applied: Option<String> = db::connection(APP_READ)?
            .query(
                "select coalesce(json_extract(runtime_state, '$.codexInstructions'),
                                 json_extract(runtime_state, '$.adapterData.instructionsHash')) as applied
                 from sessions where harness = 'codex' and resume_id = ? and applied is not null
                 order by started_at desc, rowid desc limit 1",
            )
            .bind(thread_id)
            .scalar()
            .await?;
        applied.as_deref() != Some(&digest)
    } else {
        false
    };
    Ok(Some(CodexInstructions { digest, refresh }))
}

/// A host may have applied the instructions, or started a fresh thread,
/// before the previous server could record either. The host's answer is the
/// authority for the live session, so its native ID is persisted even when
/// no instruction digest exists.
pub(super) async fn record_reattached_instructions(info: &SessionInfo) -> laravel::Result<()> {
    let mut runtime = serde_json::Map::new();
    runtime.insert("hostKind".into(), json!("harness"));
    runtime.insert("epoch".into(), json!(info.epoch));
    if let Some(digest) = &info.codex_instructions {
        runtime.insert("codexInstructions".into(), json!(digest));
    }
    db::connection(APP)?
        .query(
            "update sessions set resume_id = ?, runtime_state =
               json_patch(coalesce(runtime_state, '{}'), ?)
             where id = ? and exited_at is null and process_id is not null and harness = ?",
        )
        .bind(&info.native_id)
        .bind(json!(runtime).to_string())
        .bind(&info.session_id)
        .bind(info.harness.as_str())
        .statement()
        .await?;
    Ok(())
}

/// Each harness's launch, with Patterm's MCP server in its own form.
fn assemble(
    config: &ServerConfig,
    plan: &Plan,
    files: &SessionFiles,
    identity: &str,
    saved: &serde_json::Value,
    context: String,
    external: LaunchEntries,
) -> laravel::Result<Launch> {
    let saved_text = |key: &str| {
        saved
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let saved_flag = |key: &str| {
        saved
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    let helper = Helper::of(config);
    let cwd = PathBuf::from(&plan.cwd);
    let env: Vec<(String, String)> = child_environment().into_iter().collect();
    let resume_id = plan.resume.as_ref().map(|resume| resume.resume_id.clone());
    let io =
        |error: std::io::Error| failed(format!("the agent's files could not be written: {error}"));
    Ok(match plan.harness.as_str() {
        "claude" => {
            files.write_identity(identity).map_err(io)?;
            Launch::Claude(ClaudeLaunch {
                executable: plan.executable.clone(),
                cwd,
                env,
                native_id: resume_id
                    .clone()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                resume: resume_id.is_some(),
                mcp_config: helper
                    .claude_config(
                        files,
                        match external {
                            LaunchEntries::Claude(servers) => servers,
                            _ => serde_json::Map::new(),
                        },
                    )
                    .map_err(io)?,
                context,
                settings: None,
                // The assistant and bots get their memory before each prompt.
                memory_hook: matches!(plan.session_role.as_str(), "assistant" | "bot")
                    && crate::memory::push::supported(Some("claude")),
                model: plan.model.clone(),
                effort: plan.reasoning.clone(),
            })
        }
        "codex" => {
            let mut env = env;
            env.extend(helper.codex_env());
            let mut config = helper.codex_config();
            let mut headers_helpers = Vec::new();
            if let LaunchEntries::Codex {
                overrides,
                env: server_env,
                headers_helpers: helpers,
            } = external
            {
                config.extend(overrides);
                env.extend(server_env);
                headers_helpers = helpers;
            }
            Launch::Codex(CodexLaunch {
                executable: plan.executable.clone(),
                cwd,
                env,
                config,
                headers_helpers,
                identity: Some(identity.to_owned()),
                resume_id,
                context,
                instructions: None,
                // What the user picks now wins over what the conversation
                // last saved.
                model: plan.model.clone().or_else(|| saved_text("model")),
                effort: plan.reasoning.clone().or_else(|| saved_text("effort")),
                service_tier: plan
                    .service_tier
                    .clone()
                    .or_else(|| saved_text("service_tier")),
                service_tier_explicit: plan.service_tier.is_some()
                    || saved_flag("service_tier_explicit"),
                plan_mode: saved_flag("plan_mode"),
                answered_plan: saved_text("answered_plan"),
            })
        }
        "agy" => {
            files.write_identity(identity).map_err(io)?;
            Launch::Agy(AgyLaunch {
                executable: plan.executable.clone(),
                cwd,
                env,
                resume_id,
                context,
                model: plan.model.clone(),
                reasoning: plan.reasoning.clone(),
                restore_saved_settings: plan
                    .resume
                    .as_ref()
                    .is_some_and(|resume| resume.restore_saved_settings),
                mcp_servers: {
                    let mut servers = helper.agy_servers(files);
                    if let LaunchEntries::Agy(external) = external {
                        servers.extend(external);
                    }
                    servers
                },
                settings_directory: files.dir.join("settings"),
                brain: antigravity_brain(),
            })
        }
        "opencode" => Launch::OpenCode(OpenCodeLaunch {
            daemon: opencode_daemon(config, &helper, env),
            executable: plan.executable.clone(),
            cwd,
            resume_id,
            name: plan.name.clone(),
            context,
            model: plan.model.clone(),
            reasoning: plan.reasoning.clone(),
            reconnect_mcp: plan
                .resume
                .as_ref()
                .is_some_and(|resume| resume.reconnect_mcp),
            mcp_servers: match external {
                LaunchEntries::OpenCode(servers) => servers,
                _ => Vec::new(),
            },
            tracked: Vec::new(),
        }),
        other => {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unknown harness: {other}"),
            ));
        }
    })
}

/// OpenCode's shared daemon: every session a host starts must agree on it.
pub fn opencode_daemon(
    config: &ServerConfig,
    helper: &Helper,
    mut env: Vec<(String, String)>,
) -> OpenCodeDaemon {
    // The host refuses a later session whose daemon settings differ from
    // the first's, and the environment comes from a HashMap: sort it so
    // every launch and restart sends the same spec.
    env.sort();
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"));
    OpenCodeDaemon {
        state_home,
        home,
        env,
        token_directory: config.data_dir.clone(),
        shim: vec![helper.binary.to_string_lossy().into_owned()],
        socket: helper.socket.to_string_lossy().into_owned(),
    }
}

/// Antigravity's state directory, where its private transcript files live.
fn antigravity_brain() -> PathBuf {
    std::env::home_dir()
        .unwrap_or_else(|| PathBuf::from("/"))
        .join(".gemini/antigravity-cli/brain")
}

/// A harness conversation is attached to one live agent at most. It runs
/// inside registration's write transaction, so two simultaneous resumes of
/// one conversation can't both pass.
async fn refuse_attached(
    tx: &mut AnyTransaction<'_>,
    harness: &str,
    resume_id: &str,
    replacing: Option<&Replacing>,
) -> laravel::Result<()> {
    let attached: Option<String> = tx
        .query(
            "select id from sessions where harness = ? and resume_id = ? and exited_at is null
               and (? is null or process_id is not ?)",
        )
        .bind(harness)
        .bind(resume_id)
        .bind(replacing.map(|replacing| replacing.process_id.as_str()))
        .bind(replacing.map(|replacing| replacing.process_id.as_str()))
        .scalar()
        .await?;
    if attached.is_some() {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            format!(
                "{} session is already attached to Patterm",
                display_name(harness)
            ),
        ));
    }
    Ok(())
}

struct Registered {
    process_id: String,
    session_id: String,
    /// The session a resumed conversation takes its context from.
    predecessor: Option<String>,
}

async fn register(plan: &Plan, identity: &str, name: &str) -> laravel::Result<Registered> {
    let session_id = format!("session_{}", uuid::Uuid::new_v4());
    let now = now_iso();
    let actor = plan.actor_id.clone().unwrap_or_else(|| "user".to_owned());
    let display_name = plan
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let resume_status = if plan.resume.is_some() {
        "imported"
    } else {
        "unknown"
    };
    let (process_id, predecessor) = db::connection(APP)?
        .transaction(async |tx| {
            if let Some(resume) = &plan.resume {
                refuse_attached(tx, &plan.harness, &resume.resume_id, plan.replacing.as_ref())
                    .await?;
            }
            let process_id = match &plan.replacing {
                Some(replacing) => {
                    tx.query(
                        "update processes set status = 'running', name = ?, cwd = ?, exited_at = null,
                           exit_code = null, activity = 'idle', asking = null, turn_started_at = null,
                           background_tasks = 0, close_requested_at = null,
                           close_request_summary = null, goal_status = null, updated_at = ?
                         where id = ?",
                    )
                    .bind(name)
                    .bind(&plan.cwd)
                    .bind(&now)
                    .bind(&replacing.process_id)
                    .statement()
                    .await?;
                    replacing.process_id.clone()
                }
                None => {
                    if let Some(parent) = plan.parent_process_id.as_deref() {
                        crate::processes::refuse_closed_parent(tx, parent).await?;
                    }
                    let process_id = crate::processes::next_id(tx).await?;
                    tx.query(
                        "insert into processes (id, project_id, parent_process_id, kind, name, status,
                           cwd, argv, created_at, updated_at)
                         values (?, ?, ?, 'agent', ?, 'running', ?, '[]', ?, ?)",
                    )
                    .bind(&process_id)
                    .bind(&plan.project_id)
                    .bind(plan.parent_process_id.as_deref())
                    .bind(name)
                    .bind(&plan.cwd)
                    .bind(&now)
                    .bind(&now)
                    .statement()
                    .await?;
                    process_id
                }
            };
            tx.query(
                "insert into sessions (id, project_id, process_id, mcp_identity, harness, interface_mode,
                   session_role, resume_status, resume_id, started_at, cwd, worktree_id, last_title,
                   display_name, model, reasoning, service_tier, created_by_actor, bot_id,
                   resumed_from_session_id)
                 values (?, ?, ?, ?, ?, 'integrated', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&session_id)
            .bind(&plan.project_id)
            .bind(&process_id)
            .bind(identity)
            .bind(&plan.harness)
            .bind(&plan.session_role)
            .bind(resume_status)
            .bind(plan.resume.as_ref().map(|resume| resume.resume_id.as_str()))
            .bind(&now)
            .bind(&plan.cwd)
            .bind(plan.worktree_id.as_deref())
            .bind(name)
            .bind(display_name)
            .bind(plan.model.as_deref())
            .bind(plan.reasoning.as_deref())
            .bind(plan.service_tier.as_deref())
            .bind(&actor)
            .bind(plan.bot_id.as_deref())
            .bind(
                plan.resume
                    .as_ref()
                    .and_then(|resume| resume.source_session_id.as_deref()),
            )
            .statement()
            .await?;
            let predecessor = match &plan.resume {
                Some(resume) => {
                    predecessor(tx, &session_id, plan, &resume.resume_id, resume.source_session_id.as_deref())
                        .await?
                }
                None => None,
            };
            if plan.replacing.is_none() {
                TimelineEvent {
                    event_type: "process.started",
                    project_id: Some(&plan.project_id),
                    session_id: None,
                    process_id: Some(&process_id),
                    actor: &system(),
                    metadata: json!({ "name": name, "kind": "agent", "auto_restart": false }),
                }
                .append()
                .await?;
            }
            let mut metadata = json!({
                "harness": plan.harness,
                "session_role": plan.session_role,
                "process_id": process_id,
                "worktree_id": plan.worktree_id,
            });
            for (key, value) in [
                ("model", &plan.model),
                ("reasoning", &plan.reasoning),
                ("service_tier", &plan.service_tier),
            ] {
                if let Some(value) = value {
                    metadata[key] = json!(value);
                }
            }
            TimelineEvent {
                event_type: "session.started",
                project_id: Some(&plan.project_id),
                session_id: Some(&session_id),
                process_id: None,
                actor: &system(),
                metadata,
            }
            .append()
            .await?;
            Ok((process_id, predecessor))
        })
        .await?;
    super::changed(&[ChangeTopic::Workbench]).await?;
    Ok(Registered {
        process_id,
        session_id,
        predecessor,
    })
}

/// Links a session can hold, as `session_worktrees` allows.
const SESSION_WORKTREE_LIMIT: &str = "10";

/// The session a resumed conversation continues, recorded on the new row
/// with its generated title. Runs inside registration's transaction, after
/// the new row exists; its context moves only once the agent has started
/// (`inherit`), so a failed launch leaves it where it was.
async fn predecessor(
    tx: &mut AnyTransaction<'_>,
    session_id: &str,
    plan: &Plan,
    resume_id: &str,
    source: Option<&str>,
) -> laravel::Result<Option<String>> {
    let project_id = plan.project_id.as_str();
    let predecessor: Option<String> = tx
        .query(
            "select id from sessions
             where project_id = ? and harness = ? and resume_id = ? and id != ?
               and (? is null or id = ?)
             order by started_at desc, rowid desc limit 1",
        )
        .bind(project_id)
        .bind(&plan.harness)
        .bind(resume_id)
        .bind(session_id)
        .bind(source)
        .bind(source)
        .scalar()
        .await?;
    let Some(predecessor) = predecessor else {
        if source.is_some() {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Resume source does not match this project and native conversation",
            ));
        }
        return Ok(None);
    };
    tx.query("update sessions set resumed_from_session_id = ? where id = ?")
        .bind(&predecessor)
        .bind(session_id)
        .statement()
        .await?;
    // A resumed conversation keeps its generated title and last recap until
    // the next one replaces them.
    tx.query(
        "update sessions set auto_title = (select auto_title from sessions where id = ?)
         where id = ? and auto_title is null",
    )
    .bind(&predecessor)
    .bind(session_id)
    .statement()
    .await?;
    tx.query(
        "update processes set (auto_summary, auto_status, auto_summary_at,
             auto_summary_provider, auto_summary_model, auto_summary_coverage) =
           (select p.auto_summary, p.auto_status, p.auto_summary_at,
              p.auto_summary_provider, p.auto_summary_model, p.auto_summary_coverage
            from processes p join sessions s on s.process_id = p.id where s.id = ?)
         where id = (select process_id from sessions where id = ?) and auto_summary is null
           and exists (select 1 from processes p join sessions s on s.process_id = p.id
             where s.id = ? and p.auto_summary is not null)",
    )
    .bind(&predecessor)
    .bind(session_id)
    .bind(&predecessor)
    .statement()
    .await?;
    Ok(Some(predecessor))
}

/// A resumed conversation's new session takes over its predecessor's
/// context (TypeScript `SessionContextService.inherit`): links, scratchpads,
/// secrets, worktree links and open todo assignments, once the agent has
/// started.
async fn inherit(session_id: &str, project_id: &str, predecessor: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .transaction(async |tx| move_context(tx, session_id, project_id, predecessor).await)
        .await
}

async fn move_context(
    tx: &mut AnyTransaction<'_>,
    session_id: &str,
    project_id: &str,
    predecessor: &str,
) -> laravel::Result<()> {
    let statements: [(&str, Vec<&str>); 5] = [
        (
            "insert or ignore into session_references (session_id, reference_id)
             select ?, a.reference_id from session_references a
             join external_references r on r.id = a.reference_id
             where a.session_id = ? and r.project_id = ?",
            vec![session_id, predecessor, project_id],
        ),
        (
            "insert or ignore into session_scratchpads (session_id, scratchpad_id)
             select ?, a.scratchpad_id from session_scratchpads a
             join scratchpads s on s.id = a.scratchpad_id
             where a.session_id = ? and s.project_id = ?",
            vec![session_id, predecessor, project_id],
        ),
        // Secrets follow the conversation. Unique names keep a secret the
        // new session already holds.
        (
            "update session_secrets set session_id = ? where session_id = ?
               and name not in (select name from session_secrets where session_id = ?)",
            vec![session_id, predecessor, session_id],
        ),
        // Keep link order. The new session's own worktree is never a link.
        // A conversation that moved worktrees keeps the one it worked in
        // before, within the link limit.
        (
            "insert or ignore into session_worktrees (session_id, worktree_id, created_at)
             select ?, p.worktree_id, p.started_at from sessions p
             join worktrees w on w.id = p.worktree_id
             where p.id = ? and w.project_id = ?
               and p.worktree_id is not (select worktree_id from sessions where id = ?)
               and (select count(*) from session_worktrees a where a.session_id = p.id
                 and a.worktree_id is not (select worktree_id from sessions where id = ?))
                 < cast(? as integer)",
            vec![
                session_id,
                predecessor,
                project_id,
                session_id,
                session_id,
                SESSION_WORKTREE_LIMIT,
            ],
        ),
        (
            "insert or ignore into session_worktrees (session_id, worktree_id, created_at)
             select ?, a.worktree_id, a.created_at from session_worktrees a
             join worktrees w on w.id = a.worktree_id
             where a.session_id = ? and w.project_id = ?
               and a.worktree_id is not (select worktree_id from sessions where id = ?)
             order by a.created_at, a.rowid",
            vec![session_id, predecessor, project_id, session_id],
        ),
    ];
    for (sql, binds) in statements {
        let mut query = tx.query(sql);
        for bind in binds {
            query = query.bind(bind);
        }
        query.statement().await?;
    }
    #[derive(db::FromRow)]
    struct Assignment {
        todo_id: String,
    }
    let assignments = tx
        .query(
            "select a.todo_id from todo_assignments a join todos t on t.id = a.todo_id
             where a.session_id = ? and t.project_id = ? and t.status != 'completed'",
        )
        .bind(predecessor)
        .bind(project_id)
        .select_as::<Assignment>()
        .await?;
    for assignment in assignments {
        tx.query(
            "update todo_assignments set assignee_id = ?, session_id = ?
             where todo_id = ? and session_id = ?",
        )
        .bind(session_id)
        .bind(session_id)
        .bind(&assignment.todo_id)
        .bind(predecessor)
        .statement()
        .await?;
        tx.query("update todos set revision = revision + 1, updated_at = ? where id = ?")
            .bind(now_iso())
            .bind(&assignment.todo_id)
            .statement()
            .await?;
        TimelineEvent {
            event_type: "todo.assignment_transferred",
            project_id: Some(project_id),
            session_id: Some(session_id),
            process_id: None,
            actor: &system(),
            metadata: json!({
                "todo_id": assignment.todo_id,
                "from_session_id": predecessor,
                "to_session_id": session_id,
            }),
        }
        .append()
        .await?;
    }
    Ok(())
}

/// Whether a launched agent's session ended while it started, as a close
/// of its parent does.
pub async fn ended_meanwhile(session_id: &str) -> laravel::Result<bool> {
    let exited: Option<Option<String>> = db::connection(APP)?
        .query("select exited_at from sessions where id = ?")
        .bind(session_id)
        .scalar()
        .await?;
    Ok(!matches!(exited, Some(None)))
}

/// The harness took the session: its native ID is the one to resume.
async fn record_started(
    plan: &Plan,
    launched: &Launched,
    info: &SessionInfo,
) -> laravel::Result<()> {
    let resume_status = if plan.resume.is_some() {
        "imported"
    } else {
        "found"
    };
    db::connection(APP)?
        .query(
            "update sessions set resume_id = ?, resume_status = ?, runtime_state = json_patch(json_set(
               coalesce(runtime_state, '{}'), '$.hostKind', 'harness', '$.epoch', ?), ?) where id = ?",
        )
        .bind(&info.native_id)
        .bind(resume_status)
        .bind(&info.epoch)
        .bind(json!({ "codexInstructions": info.codex_instructions }).to_string())
        .bind(&launched.session_id)
        .statement()
        .await?;
    if let Some(saved) = &info.saved {
        save_settings(&launched.session_id, saved).await?;
    }
    // The resume ID and its status are indexed.
    crate::search::reindex_session(&launched.session_id).await;
    Ok(())
}

/// Keeps the launch fields a session changed (`SessionInfo::saved`) for
/// its next launch, and the model, effort and tier the workbench shows.
pub async fn save_settings(session_id: &str, saved: &serde_json::Value) -> laravel::Result<()> {
    // OpenCode's tracked prompts keep their own table, by native session.
    let mut saved = saved.clone();
    if let Some(tracked) = saved
        .as_object_mut()
        .and_then(|saved| saved.remove("tracked"))
        && let Err(error) = super::opencode::save(session_id, tracked).await
    {
        tracing::warn!(%error, session_id, "OpenCode's tracked prompts could not be saved");
    }
    let text = |key: &str| saved.get(key).and_then(serde_json::Value::as_str);
    db::connection(APP)?
        .query(
            "update sessions set
               runtime_state = json_set(coalesce(runtime_state, '{}'), '$.saved', json(?)),
               model = coalesce(?, model), reasoning = coalesce(?, reasoning),
               service_tier = coalesce(?, service_tier)
             where id = ?",
        )
        .bind(saved.to_string())
        .bind(text("model"))
        .bind(text("effort").or_else(|| text("reasoning")))
        .bind(text("service_tier"))
        .bind(session_id)
        .statement()
        .await?;
    Ok(())
}

/// What the conversation's last session saved for its next launch.
async fn saved_settings(plan: &Plan, session_id: &str) -> laravel::Result<serde_json::Value> {
    let Some(resume) = &plan.resume else {
        return Ok(serde_json::Value::Null);
    };
    let saved: Option<String> = db::connection(APP_READ)?
        .query(
            "select json_extract(runtime_state, '$.saved') from sessions
             where harness = ? and resume_id = ? and id != ?
               and json_extract(runtime_state, '$.saved') is not null
             order by started_at desc, rowid desc limit 1",
        )
        .bind(&plan.harness)
        .bind(&resume.resume_id)
        .bind(session_id)
        .scalar()
        .await?;
    Ok(saved
        .and_then(|saved| serde_json::from_str(&saved).ok())
        .unwrap_or(serde_json::Value::Null))
}

/// Marks an agent's rows ended: `failed` when it never started, `exited`
/// or `stopped` when it ended. A process already ended keeps its status.
pub async fn ended(launched: &Launched, status: &str, error: Option<&str>) -> laravel::Result<()> {
    let now = now_iso();
    db::connection(APP)?
        .transaction(async |tx| {
            tx.query(
                "update processes set status = ?, activity = 'idle', asking = null,
                   turn_started_at = null, exited_at = ?, updated_at = ?
                 where id = ? and status = 'running'",
            )
            .bind(status)
            .bind(&now)
            .bind(&now)
            .bind(&launched.process_id)
            .statement()
            .await?;
            tx.query("update sessions set exited_at = coalesce(exited_at, ?) where id = ?")
                .bind(&now)
                .bind(&launched.session_id)
                .statement()
                .await?;
            if let Some(error) = error {
                TimelineEvent {
                    event_type: "session.launch_failed",
                    project_id: None,
                    session_id: Some(&launched.session_id),
                    process_id: Some(&launched.process_id),
                    actor: &system(),
                    metadata: json!({ "error": error }),
                }
                .append()
                .await?;
            }
            Ok(())
        })
        .await?;
    super::changed(&[ChangeTopic::Workbench, ChangeTopic::Context]).await
}

fn system() -> Actor {
    Actor {
        kind: ActorKind::System,
        id: None,
    }
}

/// A wake that failed: the caller hears why, and the agent stays
/// hibernated.
fn unwakeable(reason: String) -> laravel::Error {
    laravel::abort_with(
        StatusCode::CONFLICT,
        format!(
            "The agent was hibernating and could not wake: {reason}. Its conversation is saved; try again, or restart the agent."
        ),
    )
}

fn wake_failure(session_id: &str, error: crate::hosts::HostError) -> laravel::Error {
    tracing::warn!(%error, session_id, "a hibernated agent's host would not start it");
    unwakeable(match error {
        crate::hosts::HostError::Refused(message)
        | crate::hosts::HostError::StartRefused { message, .. } => message,
        _ => "its host did not start it".to_owned(),
    })
}

/// A Codex thread the CLI was asked to resume but had never saved. The
/// caller may launch fresh instead; every other launch failure keeps the
/// conversation.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct UnmaterialisedThread(String);

fn launch_failure(error: crate::hosts::HostError) -> laravel::Error {
    match error {
        crate::hosts::HostError::StartRefused { message, reason }
            if reason == REFUSED_UNMATERIALISED_CODEX_THREAD =>
        {
            laravel::Error::new(StatusCode::BAD_GATEWAY, UnmaterialisedThread(message))
        }
        crate::hosts::HostError::StartRefused { message, .. } => failed(message),
        crate::hosts::HostError::Refused(message) => failed(message),
        error => failed(error.to_string()),
    }
}

fn failed(message: String) -> laravel::Error {
    laravel::abort_with(StatusCode::BAD_GATEWAY, message)
}
