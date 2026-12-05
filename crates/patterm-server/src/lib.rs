//! Patterm's server on Laravel Rust: HTTP, sign-in, app data, and the
//! startup that guards them.

pub mod access;
pub mod agent_messages;
pub mod agents;
pub mod auto_summaries;
pub mod backup;
pub mod bots;
pub mod browser;
pub mod config;
pub mod context;
pub mod conversations;
pub mod cross_host;
pub mod database;
pub mod diffs;
pub mod directories;
pub mod events;
pub mod figures;
pub mod git;
pub mod harness;
pub mod harnesses;
pub mod history;
pub mod hosts;
pub mod http;
pub mod import;
pub mod lifecycle;
pub mod mcp;
pub mod memory;
pub mod notifications;
pub mod onboarding;
pub mod pairing;
pub mod palette;
pub mod paths;
pub mod peer;
pub mod processes;
pub mod projects;
pub mod push;
pub mod quit;
pub mod relay;
pub mod remote;
pub mod routines;
pub mod runtime_lock;
pub mod search;
pub mod secrets;
pub mod service;
pub mod session_worktrees;
pub mod settings;
pub mod shell_environment;
pub mod snooze;
pub mod socket;
pub mod status_labels;
pub mod tab_layouts;
pub mod telemetry;
pub mod terminals;
pub mod time;
pub mod timeline;
pub mod timers;
pub mod transcript_images;
pub mod updates;
pub mod uploads;
pub mod usage;
pub mod workbench;
pub mod worktrees;

use laravel::Application;
use laravel::config::Env;
use laravel::foundation::ApplicationBuilder;
use laravel::http::middleware::{
    ConvertEmptyStringsToNull, HandleCors, SpoofMethods, TrimStrings, TrustHosts,
};

use crate::access::ServerAccess;
use crate::config::ServerConfig;
use crate::hosts::Supervisor;
use crate::lifecycle::Lifecycle;
use crate::socket::{Operations, Sockets};
use crate::terminals::Terminals;

/// Laravel reads only these variables, never the process's environment or a
/// `.env` file. Logging variables pass through.
fn laravel_env(config: &ServerConfig) -> Env {
    let fixed = [
        ("APP_NAME", "Patterm".to_owned()),
        ("APP_ENV", "production".to_owned()),
        ("APP_DEBUG", "false".to_owned()),
        ("APP_URL", config.public_origin.clone()),
        // Laravel serves `<base>/public` before routing; the data directory has none.
        (
            "APP_BASE_PATH",
            config.data_dir.to_string_lossy().into_owned(),
        ),
        ("LOG_CHANNEL", "stderr".to_owned()),
        // Browser sign-in is a Laravel session in app.db's private
        // `owner_sessions` table, kept for a year and scoped to this data
        // directory. It is separate from the imported Patterm `sessions`
        // table, which holds agents.
        ("SESSION_DRIVER", "database".to_owned()),
        ("SESSION_TABLE", "owner_sessions".to_owned()),
        ("SESSION_COOKIE", http::SESSION_COOKIE.to_owned()),
        ("SESSION_LIFETIME", (365 * 24 * 60).to_string()),
        ("SESSION_EXPIRE_ON_CLOSE", "false".to_owned()),
        // The session row only names the owner; the ID is the bearer token,
        // as in every session store, and app.db is private.
        ("SESSION_ENCRYPT", "false".to_owned()),
        ("SESSION_HTTP_ONLY", "true".to_owned()),
        ("SESSION_SAME_SITE", "strict".to_owned()),
        (
            "SESSION_SECURE_COOKIE",
            if config.secure() { "true" } else { "false" }.to_owned(),
        ),
    ];
    let format = std::env::var("LOG_FORMAT")
        .ok()
        .map(|format| ("LOG_FORMAT", format));
    fixed
        .into_iter()
        .chain([("RUST_LOG", log_filter())])
        .chain(format)
        .collect()
}

/// `RUST_LOG`, else `LOG_LEVEL`, else `info`, as Laravel would choose, with
/// transport targets silenced. rmcp's worker logs a server's failed start at
/// `error` with the reply's body, and its Streamable HTTP client logs failed
/// requests with reqwest's error, which holds the full URL and any credential
/// in its query. Tungstenite's protocol target logs outgoing frames before
/// they are masked, and Discord's Identify/Resume frames carry the bot token.
/// Patterm reports those failures in its own words.
fn log_filter() -> String {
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

fn log_filter_from(chosen: &str) -> String {
    format!(
        "{chosen},rmcp::transport::worker=off,rmcp::transport::streamable_http_client=off,tungstenite::protocol=off,tungstenite::protocol::frame=off"
    )
}

pub fn configure(config: ServerConfig, access: ServerAccess) -> ApplicationBuilder {
    let database = config.app_database();
    Application::configure()
        .replace_env(laravel_env(&config))
        .with_config(move |laravel, _env| database::configure_connections(laravel, &database))
        .with_services(move |app| {
            app.instance(Supervisor::new(
                &config.data_dir,
                config.host_binary.clone(),
            ));
            app.instance(Terminals::default());
            // Types into agents and terminals for notices and close requests.
            app.instance(agent_messages::AgentMessages::live());
            app.instance(mcp::external::service::External::default());
            app.instance(harness::Harnesses::default());
            app.instance(agents::Agents::default());
            app.instance(mcp::permissions::Approvals::default());
            app.instance(agents::requests::ParentRequests::default());
            app.instance(agents::restart::Restarts::default());
            app.instance(agents::compaction::IdleCompaction::default());
            app.instance(uploads::Uploads::new(&config.data_dir));
            app.instance(agents::files::WorktreeFiles::default());
            app.instance(harnesses::models::ModelCatalog::default());
            app.instance(harnesses::sign_in::SignInChecks::default());
            app.instance(figures::Figures::new(&config.data_dir));
            app.instance(secrets::Secrets::new(&config.data_dir));
            app.instance(remote::RemoteStatus::new(
                patterm_protocol::remote::RemoteAccessMode::Local,
                config.public_origin.clone(),
                Vec::new(),
            ));
            app.instance(remote::Tailscale::default());
            app.instance(browser::Browsers::new(
                &config.data_dir.join("browser"),
                config.browser_idle_retire,
            ));
            app.instance(updates::Updates::new(
                updates::detect(&config.app_root),
                config.supervised,
                &config.data_dir,
            ));
            app.instance(routines::Routines::new(&config.data_dir));
            app.instance(snooze::ProjectSnoozes::default());
            app.instance(push::Push::new(&config.data_dir, &config.public_origin));
            app.instance(push::presence::Presence::default());
            app.instance(bots::Bots::new(&config.data_dir));
            app.instance(bots::discord::Discord::new());
            app.instance(bots::relay::Relay::default());
            app.instance(config);
            app.instance(access);
            app.instance(Lifecycle::default());
            app.instance(http::InFlight::default());
            app.instance(projects::LaunchFence::default());
            app.instance(workbench::Workbench::default());
            app.instance(diffs::Diffs::default());
            app.instance(timers::Timers::default());
            let peers = pairing::Peers::default();
            peers.provide_deliver(cross_host::local_deliver());
            peers.provide_routine(std::sync::Arc::new(|call| {
                Box::pin(mcp::tools::routines::serve_remote(call))
            }));
            app.instance(peers);
            app.instance(memory::review::MemoryReview::default());
            app.instance(memory::push::MemoryPush::default());
            app.instance(history::HistoryService::default());
            app.instance(auto_summaries::AutoSummaries::default());
            app.instance(usage::Usage::default());
            app.instance(usage::antigravity::AntigravityQuota::default());
            app.instance(telemetry::Telemetry::default());
            // Each milestone's socket operations are added here.
            let mut operations = Operations::default();
            terminals::socket::register(&mut operations);
            agents::socket::register(&mut operations);
            agents::new_session::register(&mut operations);
            secrets::socket::register(&mut operations);
            browser::socket::register(&mut operations);
            push::presence::register(&mut operations);
            bots::socket::register(&mut operations);
            app.instance(Sockets::new(operations));
            app.instance(mcp::Tools::build(mcp::register));
        })
        .with_events(|events, _| {
            events.listen(http::send_data_changes);
            events.listen(workbench::invalidate_on_change);
            events.listen(notifications::notifications_changed);
            events.listen(crate::relay::notifications::forward);
            events.listen(push::delivery::notification_raised);
            events.listen(bots::relay::notification_changed);
            events.listen(notifications::peer_message_bounced);
            events.listen(notifications::peer_refused);
            events.listen(notifications::activity::activity_changed);
            events.listen(auto_summaries::service::activity_changed);
            // After the notifications, which read a compaction's notice.
            events.listen(agents::compaction::activity_changed);
            events.listen(history::checkpoints::activity_changed);
            events.listen(agents::requests::pending_changed);
            events.listen(secrets::reap_on_change);
            events.listen(browser::reap_on_change);
            events.listen(notifications::listeners::secret_requested);
            events.listen(notifications::listeners::secret_settled);
            events.listen(notifications::listeners::secret_agent_message);
            events.listen(notifications::listeners::browser_help_requested);
            events.listen(notifications::listeners::browser_help_settled);
            events.listen(notifications::listeners::browser_agent_message);
            events.listen(notifications::listeners::update_available);
            events.listen(relay::workbench::announce_topics);
        })
        .with_middleware(|middleware, _| {
            // The API takes JSON as sent: no trimming, no "" -> null.
            middleware.remove::<TrimStrings>();
            middleware.remove::<ConvertEmptyStringsToNull>();
            // Patterm checks Host and Origin itself, first.
            middleware.remove::<TrustHosts>();
            middleware.remove::<HandleCors>();
            middleware.remove::<SpoofMethods>();
            middleware.prepend(http::guard);
            middleware.prepend(http::limit);
        })
        .with_routing(|routing, _| {
            routing.routes(http::routes);
            routing.api(http::api_routes);
        })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use tracing::Subscriber;
    use tracing_subscriber::filter::EnvFilter;
    use tracing_subscriber::layer::SubscriberExt as _;

    struct Capture(Arc<AtomicUsize>);

    impl<S: Subscriber> tracing_subscriber::Layer<S> for Capture {
        fn on_event(
            &self,
            _event: &tracing::Event<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn transport_payload_logs_stay_off_under_trace() {
        for chosen in ["trace", "trace,tungstenite::protocol::frame=trace"] {
            let filter = EnvFilter::try_new(log_filter_from(chosen)).expect("filter");
            assert!(log_filter_from(chosen).starts_with(chosen));
            let captured = Arc::new(AtomicUsize::new(0));
            let subscriber = tracing_subscriber::registry()
                .with(filter)
                .with(Capture(Arc::clone(&captured)));
            tracing::subscriber::with_default(subscriber, || {
                // Stand-ins for tungstenite's two payload log targets.
                tracing::event!(target: "tungstenite::protocol", tracing::Level::TRACE, "synthetic Identify token");
                tracing::event!(target: "tungstenite::protocol::frame", tracing::Level::TRACE, "synthetic Resume payload");
                tracing::event!(target: "patterm_test", tracing::Level::TRACE, "ordinary trace");
            });
            assert_eq!(
                captured.load(Ordering::SeqCst),
                1,
                "{chosen} keeps ordinary TRACE and drops both payload targets"
            );
        }
    }
}
