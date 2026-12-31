//! Application state, runtime initialization, and logging setup.

use std::io::IsTerminal as _;
use std::sync::Arc;

use axum::http::StatusCode;
use patterm_protocol::remote::RemoteAccessMode;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::access::ServerAccess;
use crate::agent_messages::AgentMessages;
use crate::agents::Agents;
use crate::agents::compaction::IdleCompaction;
use crate::agents::files::WorktreeFiles;
use crate::agents::requests::ParentRequests;
use crate::agents::restart::Restarts;
use crate::auto_permissions::AutoPermissions;
use crate::auto_summaries::AutoSummaries;
use crate::automations::Automations;
use crate::bots::Bots;
use crate::bots::discord::Discord;
use crate::bots::relay::Relay;
use crate::browser::Browsers;
use crate::config::ServerConfig;
use crate::database::Database;
use crate::diffs::Diffs;
use crate::error::AppError;
use crate::events::Events;
use crate::figures::Figures;
use crate::harness::Harnesses;
use crate::harnesses::models::ModelCatalog;
use crate::harnesses::sign_in::SignInChecks;
use crate::history::HistoryService;
use crate::hosts::Supervisor;
use crate::http::{self, InFlight};
use crate::lifecycle::Lifecycle;
use crate::mcp::Tools;
use crate::mcp::external::service::External;
use crate::mcp::permissions::Approvals;
use crate::outbound_http::OutboundHttp;
use crate::pairing::Peers;
use crate::projects::LaunchFence;
use crate::push::Push;
use crate::push::presence::Presence;
use crate::remote::{RemoteStatus, Tailscale};
use crate::routines::Routines;
use crate::sandboxes::Sandboxes;
use crate::secrets::Secrets;
use crate::snooze::ProjectSnoozes;
use crate::socket::{Operations, Sockets};
use crate::telemetry::Telemetry;
use crate::terminals::Terminals;
use crate::timers::Timers;
use crate::updates::Updates;
use crate::uploads::Uploads;
use crate::usage::Usage;
use crate::usage::antigravity::AntigravityQuota;
use crate::workbench::Workbench;

/// Shared application handle cloned cleanly into request handlers, sockets, and tasks.
pub type App = Arc<AppState>;

/// Optional overrides injected at construction time (for startup plans and tests).
#[derive(Default)]
pub struct AppOverrides {
    pub remote_status: Option<RemoteStatus>,
    pub sockets: Option<Sockets>,
    pub tailscale: Option<Tailscale>,
    pub updates: Option<Updates>,
    pub sandboxes: Option<Sandboxes>,
}

/// Complete server state replacing the old runtime service container.
pub struct AppState {
    pub config: ServerConfig,
    pub access: ServerAccess,
    pub db: Database,
    pub events: Events,
    pub http: OutboundHttp,
    pub supervisor: Supervisor,
    pub terminals: Terminals,
    pub agent_messages: AgentMessages,
    pub external: External,
    pub harnesses: Harnesses,
    pub agents: Agents,
    pub approvals: Approvals,
    pub auto_permissions: AutoPermissions,
    pub parent_requests: ParentRequests,
    pub restarts: Restarts,
    pub compaction: IdleCompaction,
    pub uploads: Uploads,
    pub worktree_files: WorktreeFiles,
    pub model_catalog: ModelCatalog,
    pub sign_in_checks: SignInChecks,
    pub figures: Figures,
    pub secrets: Secrets,
    pub remote_status: RemoteStatus,
    pub tailscale: Tailscale,
    pub browsers: Browsers,
    pub updates: Updates,
    pub routines: Routines,
    pub automations: Automations,
    pub sandboxes: Sandboxes,
    pub snoozes: ProjectSnoozes,
    pub push: Push,
    pub presence: Presence,
    pub bots: Bots,
    pub discord: Discord,
    pub bots_relay: Relay,
    pub lifecycle: Lifecycle,
    pub in_flight: InFlight,
    pub launch_fence: LaunchFence,
    pub workbench: Workbench,
    pub diffs: Diffs,
    pub timers: Timers,
    pub peers: Peers,
    pub history: HistoryService,
    pub auto_summaries: AutoSummaries,
    pub usage: Usage,
    pub antigravity_quota: AntigravityQuota,
    pub telemetry: Telemetry,
    pub sockets: Sockets,
    pub mcp_tools: Tools,
}

impl AppState {
    /// Opens `app.db`, initializes TLS and all services, and wires peer callbacks
    /// without forming any `Arc` reference cycle.
    pub async fn build(
        config: ServerConfig,
        access: ServerAccess,
        overrides: AppOverrides,
    ) -> Result<App, sqlx::Error> {
        patterm_mcp_client::ensure_crypto();
        let db = Database::open(&config.app_database()).await?;
        let remote_status = overrides.remote_status.unwrap_or_else(|| {
            RemoteStatus::new(
                RemoteAccessMode::Local,
                config.public_origin.clone(),
                Vec::new(),
            )
        });
        let updates = overrides.updates.unwrap_or_else(|| {
            Updates::new(
                crate::updates::detect(&config.app_root),
                config.supervised,
                &config.data_dir,
            )
        });
        let sockets = overrides.sockets.unwrap_or_else(|| {
            let mut operations = Operations::default();
            crate::terminals::socket::register(&mut operations);
            crate::agents::socket::register(&mut operations);
            crate::agents::new_session::register(&mut operations);
            crate::secrets::socket::register(&mut operations);
            crate::browser::socket::register(&mut operations);
            crate::push::presence::register(&mut operations);
            crate::bots::socket::register(&mut operations);
            crate::feed::register(&mut operations);
            Sockets::new(operations)
        });

        let app = Arc::new(Self {
            supervisor: Supervisor::new(&config.data_dir, config.host_binary.clone()),
            terminals: Terminals::default(),
            agent_messages: AgentMessages::live(),
            external: External::default(),
            harnesses: Harnesses::default(),
            agents: Agents::default(),
            approvals: Approvals::default(),
            auto_permissions: AutoPermissions::new(&config.data_dir),
            parent_requests: ParentRequests::default(),
            restarts: Restarts::default(),
            compaction: IdleCompaction::default(),
            uploads: Uploads::new(&config.data_dir),
            worktree_files: WorktreeFiles::default(),
            model_catalog: ModelCatalog::default(),
            sign_in_checks: SignInChecks::default(),
            figures: Figures::new(&config.data_dir),
            secrets: Secrets::new(&config.data_dir),
            remote_status,
            tailscale: overrides.tailscale.unwrap_or_default(),
            browsers: Browsers::new(&config.data_dir.join("browser"), config.browser_idle_retire),
            updates,
            routines: Routines::new(&config.data_dir),
            automations: Automations::new(&config.data_dir),
            sandboxes: overrides
                .sandboxes
                .unwrap_or_else(|| Sandboxes::new(&config.data_dir)),
            snoozes: ProjectSnoozes::default(),
            push: Push::new(&config.data_dir, &config.public_origin),
            presence: Presence::default(),
            bots: Bots::new(&config.data_dir),
            discord: Discord::new(),
            bots_relay: Relay::default(),
            lifecycle: Lifecycle::default(),
            in_flight: InFlight::default(),
            launch_fence: LaunchFence::default(),
            workbench: Workbench::default(),
            diffs: Diffs::default(),
            timers: Timers::default(),
            peers: Peers::default(),
            history: HistoryService::default(),
            auto_summaries: AutoSummaries::default(),
            usage: Usage::default(),
            antigravity_quota: AntigravityQuota::default(),
            telemetry: Telemetry::default(),
            sockets,
            mcp_tools: Tools::build(crate::mcp::register),
            config,
            access,
            db,
            events: Events::default(),
            http: OutboundHttp::default(),
        });

        // Weak handles break ownership cycles while letting peer callbacks reach App.
        let deliver_app = Arc::downgrade(&app);
        app.peers.provide_deliver(Arc::new(move |process_id, text| {
            let weak = deliver_app.clone();
            Box::pin(async move {
                let app = weak.upgrade().ok_or_else(|| {
                    AppError::http(StatusCode::SERVICE_UNAVAILABLE, "Server is stopping")
                })?;
                crate::cross_host::local_deliver(&app, process_id, text).await
            })
        }));

        let routine_app = Arc::downgrade(&app);
        app.peers.provide_routine(Arc::new(move |call| {
            let weak = routine_app.clone();
            Box::pin(async move {
                let app = weak.upgrade().ok_or_else(|| {
                    AppError::http(StatusCode::SERVICE_UNAVAILABLE, "Server is stopping")
                })?;
                crate::mcp::tools::routines::serve_remote(&app, call).await
            })
        }));

        Ok(app)
    }

    /// Builds the complete Axum router bound to this application state.
    pub fn into_router(self: Arc<Self>) -> axum::Router {
        http::router(self)
    }
}

/// Installs the global `tracing_subscriber` formatting layer to stderr using [`log_filter`].
pub fn init_logging() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let filter = EnvFilter::try_new(log_filter())?;
    let json = std::env::var("LOG_FORMAT")
        .ok()
        .is_some_and(|format| format.eq_ignore_ascii_case("json"));
    if json {
        tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .json(),
            )
            .try_init()?;
    } else {
        tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(std::io::stderr().is_terminal())
                    .with_writer(std::io::stderr),
            )
            .try_init()?;
    }
    Ok(())
}

/// `RUST_LOG`, else `LOG_LEVEL`, else `info`, with transport targets silenced.
/// rmcp's worker logs a server's failed start at `error` with the reply's body,
/// and its Streamable HTTP client logs failed requests with reqwest's error,
/// which holds the full URL and any credential in its query. Tungstenite's
/// protocol target logs outgoing frames before they are masked, and Discord's
/// Identify/Resume frames carry the bot token.
pub fn log_filter() -> String {
    let set = |name| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let chosen = set("RUST_LOG")
        .or_else(|| set("LOG_LEVEL"))
        .unwrap_or_else(|| "info".to_owned());
    log_filter_from(&chosen)
}

pub fn log_filter_from(chosen: &str) -> String {
    format!(
        "{chosen},rmcp::transport::worker=off,rmcp::transport::streamable_http_client=off,tungstenite::protocol=off,tungstenite::protocol::frame=off"
    )
}
