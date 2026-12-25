//! The command palette's core: the commands it lists where the client is,
//! and running them. The client builds most agent commands; the server adds
//! Close finished subagents, which needs the timeline.

use patterm_protocol::palette::{
    Command, CommandContext, CommandGroup, CommandInput, CommandKind, CommandList, CommandResult,
    CommandTarget, Navigate, RendererAction, RunCommand,
};
use patterm_protocol::processes::{CreateProcess, Process, ProcessStatus};
use patterm_protocol::projects::NewProject;
use patterm_protocol::workbench::{ProjectWorkbench, SessionDto, WorkbenchSnapshot};
use patterm_protocol::worktrees::{CreateWorktree, LinkWorktree};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::Value;

use crate::agents::finished::finished_subagents;
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::timeline::Actor;
use crate::{processes, quit, worktrees};

pub async fn list(app: &App, context: &CommandContext) -> AppResult<CommandList> {
    let snapshot = app.workbench.current(app).await?;
    let active = active_project(&snapshot, context);
    let agent = active.and_then(|project| current_agent(project, context));
    // An open agent is the current target before any process.
    let current = active
        .filter(|_| agent.is_none())
        .and_then(|project| current_process(project, context));
    let mut commands = Vec::new();
    if let (Some(project), Some(process)) = (active, current) {
        commands.extend(process_actions(&project.project.project.id, process, true));
    }
    // The client builds the rest of an agent's commands.
    if let Some(agent) = agent
        && agent.exited_at.is_none()
        && let Some(process_id) = agent.process_id.as_deref()
    {
        commands.extend(close_finished_command(&app.db, process_id).await?);
    }
    // Rows from the open project come first.
    let projects = active.into_iter().chain(
        snapshot
            .projects
            .iter()
            .filter(|project| !is(active, project)),
    );
    for project in projects {
        commands.extend(process_rows(project, active, current));
    }
    if let Some(project) = active {
        commands.extend(create_commands(&project.project.project.name));
        commands.extend(worktree_rows(project));
    }
    commands.push(Command {
        hint: Some("Register a local project directory".to_owned()),
        result: Some(renderer(RendererAction::PickProjectDirectory)),
        ..command(
            "renderer:project-create",
            "New project",
            CommandGroup::Create,
            CommandKind::Renderer,
        )
    });
    commands.extend(project_rows(&snapshot, active));
    commands.push(Command {
        hint: Some("Agents, conversations, and history".to_owned()),
        ..command(
            "renderer:workspace-search",
            "Search workspace content…",
            CommandGroup::Navigation,
            CommandKind::Renderer,
        )
    });
    commands.push(command(
        "renderer:settings",
        "Settings",
        CommandGroup::Navigation,
        CommandKind::Renderer,
    ));
    commands.extend(restart_agents_command(&app.db).await?);
    commands.push(Command {
        hint: Some("Stop agents, commands, and timers on this machine".to_owned()),
        confirmation: quit_confirmation(app).await?,
        confirm_verb: Some("quit and stop all".to_owned()),
        ..command(
            "renderer:quit",
            "Quit Patterm",
            CommandGroup::App,
            CommandKind::Renderer,
        )
    });
    Ok(CommandList { commands })
}

/// Runs a command. Each reports its own changes, so `refresh` only tells
/// the client to reload what it shows.
pub async fn run(app: &App, request: RunCommand) -> AppResult<CommandResult> {
    let id = request.id.as_str();
    let confirmed = request.input.get("confirmed") == Some(&Value::Bool(true));
    if app.lifecycle.stopping() && id != "renderer:quit" {
        return Err(AppError::refused("Patterm is shutting down"));
    }
    if let Some(navigation) = id.strip_prefix("navigate:") {
        return navigate(navigation).map(navigated);
    }
    let action = match id {
        "renderer:settings" => Some(RendererAction::Settings),
        "renderer:workspace-search" => Some(RendererAction::WorkspaceSearch),
        "renderer:terminal-search" => Some(RendererAction::TerminalSearch),
        "renderer:project-create" => Some(RendererAction::PickProjectDirectory),
        _ => None,
    };
    if let Some(action) = action {
        return Ok(renderer(action));
    }
    if id == "renderer:quit" {
        if !confirmed && quit_confirmation(app).await?.is_some() {
            return Err(AppError::refused(
                "Confirm Quit and stop all before shutting down",
            ));
        }
        let app = app.clone();
        // A client that goes away can't leave Quit half done.
        tokio::spawn(async move { quit::quit(&app).await })
            .await
            .map_err(AppError::internal)??;
        return Ok(renderer(RendererAction::Quit));
    }
    if id == "project:create" {
        let path = text(&request.input, "path")
            .ok_or_else(|| AppError::refused("Project path is required"))?;
        let created = crate::projects::create(
            app,
            NewProject {
                path,
                name: String::new(),
                create_directory: false,
            },
            &Actor::user(),
        )
        .await?;
        return Ok(CommandResult {
            navigate: Some(Navigate {
                project_id: created.project.id,
                ..Navigate::default()
            }),
            refresh: true,
            ..CommandResult::default()
        });
    }
    if id == "app:restart-agents" {
        if !confirmed {
            return Err(AppError::refused("Confirm restarting the agents first"));
        }
        let app = app.clone();
        // A client that goes away can't leave an agent stopped.
        let result = tokio::spawn(async move { app.restarts.restart_all(&app).await })
            .await
            .map_err(AppError::internal)??;
        return Ok(CommandResult {
            refresh: true,
            message: Some(restart_all_message(&result)),
            ..CommandResult::default()
        });
    }
    if let Some(conversation_id) = id.strip_prefix("history:resume:") {
        let project_id = request
            .context
            .active_project_id
            .clone()
            .ok_or_else(|| AppError::refused("No active project"))?;
        let resumed = crate::agents::resume::resume(
            app,
            crate::agents::resume::Conversation {
                conversation_id: conversation_id.to_owned(),
                project_id: project_id.clone(),
                actor_id: None,
                parent_process_id: None,
                name: None,
                initial_prompt: None,
                replace_process_id: text(&request.input, "replace_process_id"),
            },
        )
        .await?;
        return Ok(CommandResult {
            navigate: Some(Navigate {
                project_id,
                session_id: Some(resumed.session_id),
                ..Navigate::default()
            }),
            refresh: true,
            ..CommandResult::default()
        });
    }
    if let Some(rest) = id.strip_prefix("process:") {
        return run_process_command(app, rest, &request.input, confirmed).await;
    }
    if let Some(rest) = id.strip_prefix("timer:") {
        match rest.split_once(':') {
            Some(("cancel", timer_id)) if !timer_id.is_empty() => {
                app.timers.cancel(app, timer_id).await?
            }
            Some(("pause", timer_id)) if !timer_id.is_empty() => {
                app.timers.pause(app, timer_id).await?
            }
            Some(("resume", timer_id)) if !timer_id.is_empty() => {
                app.timers.resume(app, timer_id).await?
            }
            _ => return Err(AppError::refused(format!("unknown timer command {id}"))),
        }
        return Ok(CommandResult {
            refresh: true,
            ..CommandResult::default()
        });
    }
    if let Some(result) = run_worktree_command(app, &request).await? {
        return Ok(result);
    }
    let spawn = match id {
        "spawn:terminal" => Some(CreateProcess::default()),
        "spawn:process" => {
            let command = text(&request.input, "command")
                .ok_or_else(|| AppError::refused("Command is required"))?;
            Some(CreateProcess {
                name: text(&request.input, "name"),
                command: Some(command),
                auto_restart: Some(request.input.get("auto_restart") == Some(&Value::Bool(true))),
                ..CreateProcess::default()
            })
        }
        _ => None,
    };
    if let Some(input) = spawn {
        let project_id = request
            .context
            .active_project_id
            .ok_or_else(|| AppError::refused("No active project"))?;
        let created = processes::create(
            app,
            CreateProcess {
                project_id: project_id.clone(),
                ..input
            },
        )
        .await?;
        return Ok(CommandResult {
            navigate: Some(Navigate {
                project_id,
                terminal_process_id: Some(created.pty_process_id),
                ..Navigate::default()
            }),
            refresh: true,
            ..CommandResult::default()
        });
    }
    Err(AppError::refused(format!("unknown command {id}")))
}

/// `worktree:create`, `worktree:link`, `worktree:shell:<id>` and
/// `worktree:abandon:<id>`; `None` for any other command.
async fn run_worktree_command(app: &App, request: &RunCommand) -> AppResult<Option<CommandResult>> {
    let id = request.id.as_str();
    if !id.starts_with("worktree:") {
        return Ok(None);
    }
    if let Some(worktree_id) = id.strip_prefix("worktree:abandon:") {
        worktrees::abandon(app, worktree_id, &Actor::user()).await?;
        return Ok(Some(CommandResult {
            refresh: true,
            ..CommandResult::default()
        }));
    }
    let project_id = request
        .context
        .active_project_id
        .clone()
        .ok_or_else(|| AppError::refused("No active project"))?;
    let input = &request.input;
    let value = |key| text(input, key).or_else(|| text(input, "value"));
    let opened = |terminal_process_id: Option<String>| CommandResult {
        navigate: Some(Navigate {
            project_id: project_id.clone(),
            tab: terminal_process_id
                .is_none()
                .then(|| "worktrees".to_owned()),
            terminal_process_id,
            ..Navigate::default()
        }),
        refresh: true,
        ..CommandResult::default()
    };
    match id {
        "worktree:create" => {
            let name = value("name").ok_or_else(|| AppError::refused("A worktree needs a name"))?;
            worktrees::create(
                app,
                &project_id,
                CreateWorktree {
                    name,
                    repo_path: None,
                    base_ref: None,
                    branch: None,
                    worktree_path: None,
                },
                &Actor::user(),
            )
            .await?;
            Ok(Some(opened(None)))
        }
        "worktree:link" => {
            let worktree_path = value("worktree_path")
                .ok_or_else(|| AppError::refused("Worktree path is required"))?;
            worktrees::link(
                app,
                &project_id,
                LinkWorktree {
                    worktree_path,
                    repo_path: None,
                    branch: None,
                },
                &Actor::user(),
            )
            .await?;
            Ok(Some(opened(None)))
        }
        _ => {
            let worktree_id = id
                .strip_prefix("worktree:shell:")
                .ok_or_else(|| AppError::refused(format!("unknown command {id}")))?;
            let created = processes::create(
                app,
                CreateProcess {
                    project_id: project_id.clone(),
                    worktree_id: Some(worktree_id.to_owned()),
                    ..CreateProcess::default()
                },
            )
            .await?;
            Ok(Some(opened(Some(created.pty_process_id))))
        }
    }
}

async fn run_process_command(
    app: &App,
    command: &str,
    input: &serde_json::Map<String, Value>,
    confirmed: bool,
) -> AppResult<CommandResult> {
    let (action, process_id) = command
        .split_once(':')
        .filter(|(_, process_id)| !process_id.is_empty())
        .ok_or_else(|| AppError::refused("Process id is required"))?;
    match action {
        "rename" => {
            let name = text(input, "name")
                .or_else(|| text(input, "value"))
                .ok_or_else(|| AppError::refused("Name is required"))?;
            processes::rename(app, process_id, &name, processes::RenameSource::User).await?;
        }
        "close-finished" if !confirmed => {
            return Err(AppError::refused(
                "Confirm closing the finished subagents first",
            ));
        }
        // A paired host's process IDs hold a colon.
        "close-finished" if process_id.contains(':') => {
            return Err(AppError::refused(
                "Close finished subagents on the host that runs them.",
            ));
        }
        "close-finished" => {
            for child in finished_subagents(&app.db, process_id).await? {
                processes::close(app, &child.process_id).await?;
            }
        }
        "close" if !confirmed => return Err(AppError::refused("Confirm closing it first")),
        "close" => {
            processes::close(app, process_id).await?;
        }
        "stop" => {
            processes::stop(app, process_id).await?;
        }
        "restart" => {
            processes::restart(app, process_id).await?;
        }
        _ => {
            return Err(AppError::refused(format!(
                "unknown process command process:{command}"
            )));
        }
    }
    Ok(CommandResult {
        refresh: true,
        ..CommandResult::default()
    })
}

/// Restarts idle top-level agents everywhere, so they pick up MCP and settings
/// changes. Working agents are left to finish.
async fn restart_agents_command(db: &Database) -> AppResult<Option<Command>> {
    let (idle, working) = crate::agents::restart::idle_and_working(db).await?;
    if idle + working == 0 {
        return Ok(None);
    }
    let left = match working {
        0 => String::new(),
        1 => " 1 working agent keeps running.".to_owned(),
        _ => format!(" {working} working agents keep running."),
    };
    Ok(Some(Command {
        hint: Some("Resume each Integrated conversation in a new process".to_owned()),
        confirmation: Some(format!(
            "This restarts {} across all projects and resumes their conversations.{left}",
            count(idle as i64, "idle agent"),
        )),
        confirm_verb: Some("restart them".to_owned()),
        ..command(
            "app:restart-agents",
            "Restart all agents",
            CommandGroup::App,
            CommandKind::Backend,
        )
    }))
}

/// What Quit stops, when it stops anything: active agents, timers, and processes.
async fn quit_confirmation(app: &App) -> AppResult<Option<String>> {
    let (agents, commands): (i64, i64) = sqlx::query_as(
        "select coalesce(sum(kind = 'agent'), 0), coalesce(sum(kind != 'agent'), 0)
         from processes where status = 'running'",
    )
    .fetch_optional(app.db.read())
    .await?
    .unwrap_or_default();
    let timers = app.timers.list().len();
    if agents == 0 && commands == 0 && timers == 0 {
        return Ok(None);
    }
    Ok(Some(format!(
        "This stops {} and {} across all projects on this machine, including running sleeps and all Patterm timers. Saved conversations remain available to resume.",
        count(agents, "agent"),
        count(commands, "command"),
    )))
}

fn process_actions(project_id: &str, process: &Process, current: bool) -> Vec<Command> {
    let group = if current {
        CommandGroup::Current
    } else {
        CommandGroup::Process
    };
    let running = process.status == ProcessStatus::Running;
    let action = |id: &str, label: &str| Command {
        hint: Some(process.name.clone()),
        inline: true,
        ..command(
            &format!("{id}:{}", process.id),
            label,
            group,
            CommandKind::Backend,
        )
    };
    let mut actions = Vec::new();
    if !current && running {
        actions.push(Command {
            hint: Some(process.name.clone()),
            result: Some(navigated(open_process(project_id, &process.id))),
            ..command(
                &format!(
                    "navigate:process:{}:{}",
                    encode(project_id),
                    encode(&process.id)
                ),
                "Switch to process",
                group,
                CommandKind::Navigate,
            )
        });
    }
    actions.push(action("process:restart", "Restart process"));
    if running {
        actions.push(action("process:stop", "Stop process"));
    }
    actions.push(Command {
        input: Some(CommandInput {
            kind: "text".to_owned(),
            title: "Rename process".to_owned(),
            placeholder: Some("Process name".to_owned()),
            value: Some(process.name.clone()),
        }),
        ..action("process:rename", "Rename process…")
    });
    actions.push(Command {
        hint: Some(process.id.clone()),
        inline: true,
        result: Some(CommandResult {
            text: Some(process.id.clone()),
            ..renderer(RendererAction::Copy)
        }),
        ..command(
            &format!("renderer:copy:{}", process.id),
            "Copy process ID",
            group,
            CommandKind::Renderer,
        )
    });
    actions.push(Command {
        confirmation: Some("This stops the process.".to_owned()),
        confirm_verb: Some("close it".to_owned()),
        ..action("process:close", "Close process")
    });
    actions
}

/// Close finished subagents, when the agent has any.
async fn close_finished_command(db: &Database, process_id: &str) -> AppResult<Option<Command>> {
    let finished = finished_subagents(db, process_id).await?;
    if finished.is_empty() {
        return Ok(None);
    }
    let one = finished.len() == 1;
    let names: Vec<&str> = finished.iter().map(|child| child.name.as_str()).collect();
    let n = i64::try_from(finished.len()).unwrap_or(i64::MAX);
    Ok(Some(Command {
        hint: Some(format!("{} reported and idle", count(n, "subagent"))),
        confirmation: Some(format!(
            "This closes {}, which {} reported and {} idle.",
            list_names(&names),
            if one { "has" } else { "have" },
            if one { "is" } else { "are" },
        )),
        confirm_verb: Some(if one { "close it" } else { "close them" }.to_owned()),
        ..command(
            &format!("process:close-finished:{process_id}"),
            "Close finished subagents",
            CommandGroup::Current,
            CommandKind::Backend,
        )
    }))
}

/// The first three names, then how many more.
fn list_names(names: &[&str]) -> String {
    let shown = names.iter().take(3).copied().collect::<Vec<_>>().join(", ");
    if names.len() > 3 {
        format!("{shown}, and {} more", names.len() - 3)
    } else {
        shown
    }
}

/// Running processes switch to their terminal. Ended ones restart, since
/// their tabs are gone and nothing else brings them back.
fn process_rows(
    project: &ProjectWorkbench,
    active: Option<&ProjectWorkbench>,
    current: Option<&Process>,
) -> Vec<Command> {
    let project_id = &project.project.project.id;
    project
        .processes
        .iter()
        .filter(|process| process.status != ProcessStatus::Closed)
        .filter(|process| current.is_none_or(|current| current.id != process.id))
        .filter(|process| {
            process.status != ProcessStatus::Running || process.pty_process_id.is_some()
        })
        .map(|process| {
            let running = process.status == ProcessStatus::Running;
            let status = match process.status {
                ProcessStatus::Running => "",
                ProcessStatus::Stopped => "Stopped",
                ProcessStatus::Exited => "Exited",
                ProcessStatus::Failed => "Failed",
                ProcessStatus::Closed => "Ended",
            };
            let other_project = if is(active, project) {
                ""
            } else {
                project.project.project.name.as_str()
            };
            let hint = [status, other_project]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let (id, kind, primary, result) = if running {
                (
                    format!(
                        "navigate:process:{}:{}",
                        encode(project_id),
                        encode(&process.id)
                    ),
                    CommandKind::Navigate,
                    "Switch",
                    Some(navigated(open_process(project_id, &process.id))),
                )
            } else {
                (
                    format!("process:restart:{}", process.id),
                    CommandKind::Backend,
                    "Restart",
                    None,
                )
            };
            Command {
                hint: Some(hint).filter(|hint| !hint.is_empty()),
                primary: Some(primary.to_owned()),
                result,
                target: Some(CommandTarget {
                    kind: "process".to_owned(),
                    project_id: project_id.clone(),
                    process_id: Some(process.id.clone()),
                }),
                actions: process_actions(project_id, process, false),
                ..command(&id, &process.name, CommandGroup::Process, kind)
            }
        })
        .collect()
}

fn create_commands(project_name: &str) -> [Command; 4] {
    let worktrees = || vec!["worktrees".to_owned()];
    [
        command(
            "spawn:terminal",
            "New terminal",
            CommandGroup::Create,
            CommandKind::Backend,
        ),
        Command {
            hint: Some("Run a command in this project".to_owned()),
            input: Some(CommandInput {
                kind: "process-form".to_owned(),
                title: "New process".to_owned(),
                placeholder: None,
                value: None,
            }),
            ..command(
                "spawn:process",
                "New process…",
                CommandGroup::Create,
                CommandKind::Backend,
            )
        },
        Command {
            hint: Some(project_name.to_owned()),
            pages: worktrees(),
            input: Some(CommandInput {
                kind: "text".to_owned(),
                title: "Create worktree".to_owned(),
                placeholder: Some("Worktree name".to_owned()),
                value: None,
            }),
            ..command(
                "worktree:create",
                "Create worktree",
                CommandGroup::Create,
                CommandKind::Backend,
            )
        },
        Command {
            hint: Some("Choose an existing worktree directory".to_owned()),
            pages: worktrees(),
            input: Some(CommandInput {
                kind: "text".to_owned(),
                title: "Link worktree".to_owned(),
                placeholder: Some("/path/to/worktree".to_owned()),
                value: None,
            }),
            ..command(
                "worktree:link",
                "Link worktree…",
                CommandGroup::Create,
                CommandKind::Backend,
            )
        },
    ]
}

/// A row per worktree of the open project: Enter opens a terminal in it.
fn worktree_rows(project: &ProjectWorkbench) -> Vec<Command> {
    let project_id = &project.project.project.id;
    project
        .worktrees
        .iter()
        .map(|worktree| {
            let shell = format!("worktree:shell:{}", worktree.id);
            let label = worktree
                .branch
                .clone()
                .or_else(|| {
                    patterm_platform::path::name(&worktree.worktree_path).map(str::to_owned)
                })
                .unwrap_or_else(|| worktree.id.clone());
            Command {
                hint: Some(worktree.worktree_path.clone()),
                primary: Some("Open terminal".to_owned()),
                pages: vec!["worktrees".to_owned()],
                target: Some(CommandTarget {
                    kind: "worktree".to_owned(),
                    project_id: project_id.clone(),
                    process_id: None,
                }),
                actions: vec![
                    command(
                        &shell,
                        "Open terminal",
                        CommandGroup::Worktree,
                        CommandKind::Backend,
                    ),
                    Command {
                        hint: Some("Keeps files and branch".to_owned()),
                        ..command(
                            &format!("worktree:abandon:{}", worktree.id),
                            "Unlink worktree",
                            CommandGroup::Worktree,
                            CommandKind::Backend,
                        )
                    },
                ],
                ..command(&shell, &label, CommandGroup::Worktree, CommandKind::Backend)
            }
        })
        .collect()
}

fn project_rows(snapshot: &WorkbenchSnapshot, active: Option<&ProjectWorkbench>) -> Vec<Command> {
    snapshot
        .projects
        .iter()
        .filter(|project| !is(active, project))
        .map(|project| {
            let project = &project.project.project;
            Command {
                hint: Some(project.path.clone()),
                primary: Some("Open".to_owned()),
                result: Some(navigated(Navigate {
                    project_id: project.id.clone(),
                    ..Navigate::default()
                })),
                target: Some(CommandTarget {
                    kind: "project".to_owned(),
                    project_id: project.id.clone(),
                    process_id: None,
                }),
                ..command(
                    &format!("navigate:project:{}", encode(&project.id)),
                    &project.name,
                    CommandGroup::Project,
                    CommandKind::Navigate,
                )
            }
        })
        .collect()
}

/// `navigate:<kind>:<project>[:<tail>]`, each part URL-encoded, because a
/// paired host's IDs hold a colon.
fn navigate(navigation: &str) -> AppResult<Navigate> {
    let unknown = || AppError::refused(format!("unknown navigation command navigate:{navigation}"));
    let mut parts = navigation.split(':').map(decode);
    let (Some(kind), Some(project_id)) = (parts.next(), parts.next()) else {
        return Err(unknown());
    };
    let (kind, project_id, tail) = (kind?, project_id?, parts.next().transpose()?);
    if project_id.is_empty() {
        return Err(unknown());
    }
    let mut target = Navigate {
        project_id,
        ..Navigate::default()
    };
    match (kind.as_str(), tail) {
        ("project", _) => {}
        ("project-tab", Some(tab)) => target.tab = Some(tab),
        ("terminal", Some(terminal)) => target.terminal_process_id = Some(terminal),
        ("agent", Some(session)) => target.session_id = Some(session),
        ("process", Some(process)) => target.process_id = Some(process),
        _ => return Err(unknown()),
    }
    Ok(target)
}

fn active_project<'a>(
    snapshot: &'a WorkbenchSnapshot,
    context: &CommandContext,
) -> Option<&'a ProjectWorkbench> {
    let active = context.active_project_id.as_deref()?;
    snapshot
        .projects
        .iter()
        .find(|project| project.project.project.id == active)
}

/// The open agent, when it has a process.
fn current_agent<'a>(
    project: &'a ProjectWorkbench,
    context: &CommandContext,
) -> Option<&'a SessionDto> {
    let id = context.active_session_id.as_deref()?;
    project
        .project_sessions
        .iter()
        .find(|session| session.id == id && session.process_id.is_some())
}

/// The routed process, or the one behind the active terminal.
fn current_process<'a>(
    project: &'a ProjectWorkbench,
    context: &CommandContext,
) -> Option<&'a Process> {
    let open = |process: &&Process| process.status != ProcessStatus::Closed;
    if let Some(id) = &context.active_process_id
        && let Some(process) = project
            .processes
            .iter()
            .filter(open)
            .find(|process| &process.id == id)
    {
        return Some(process);
    }
    let terminal = context.active_terminal_id.as_deref()?;
    let mut matches = project.processes.iter().filter(|process| {
        process.pty_process_id.as_deref() == Some(terminal) || process.id == terminal
    });
    let first = matches.clone().next();
    matches
        .find(|process| process.status == ProcessStatus::Running)
        .or(first)
}

fn is(active: Option<&ProjectWorkbench>, project: &ProjectWorkbench) -> bool {
    active.is_some_and(|active| std::ptr::eq(active, project))
}

fn open_process(project_id: &str, process_id: &str) -> Navigate {
    Navigate {
        project_id: project_id.to_owned(),
        process_id: Some(process_id.to_owned()),
        ..Navigate::default()
    }
}

fn navigated(navigate: Navigate) -> CommandResult {
    CommandResult {
        navigate: Some(navigate),
        ..CommandResult::default()
    }
}

fn renderer(action: RendererAction) -> CommandResult {
    CommandResult {
        renderer_action: Some(action),
        ..CommandResult::default()
    }
}

fn command(id: &str, label: &str, group: CommandGroup, kind: CommandKind) -> Command {
    Command {
        id: id.to_owned(),
        label: label.to_owned(),
        hint: None,
        confirmation: None,
        confirm_verb: None,
        group,
        kind,
        input: None,
        target: None,
        primary: None,
        actions: Vec::new(),
        inline: false,
        pages: Vec::new(),
        result: None,
    }
}

fn text(input: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn count(count: i64, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// What JavaScript's `encodeURIComponent` escapes.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

fn encode(part: &str) -> String {
    utf8_percent_encode(part, URI_COMPONENT).to_string()
}

fn decode(part: &str) -> AppResult<String> {
    percent_decode_str(part)
        .decode_utf8()
        .map(Into::into)
        .map_err(|_| AppError::refused("A command ID is not URL-encoded"))
}

fn restart_all_message(result: &patterm_protocol::agents::AgentsRestarted) -> String {
    let count = |n: usize, noun: &str| {
        if n == 1 {
            format!("1 {noun}")
        } else {
            format!("{n} {noun}s")
        }
    };
    let working = result
        .skipped
        .iter()
        .filter(|item| item.reason == "working")
        .count();
    let failed: Vec<String> = result
        .skipped
        .iter()
        .filter(|item| item.reason != "working")
        .map(|item| format!("{} ({})", item.name, item.reason))
        .collect();
    let mut parts = vec![format!(
        "Restarted {}",
        count(result.restarted.len(), "agent")
    )];
    if working > 0 {
        parts.push(format!("{working} still working"));
    }
    if !failed.is_empty() {
        parts.push(format!(
            "{} could not restart: {}",
            failed.len(),
            failed.join("; ")
        ));
    }
    parts.join(" · ")
}
