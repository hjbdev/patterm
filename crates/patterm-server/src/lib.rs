//! Patterm's server on plain Axum and SQLx: HTTP, sign-in, app data, and the
//! startup that guards them.

pub mod access;
pub mod agent_messages;
pub mod agents;
pub mod app;
pub mod auto_permissions;
pub mod auto_summaries;
pub mod automations;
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
pub mod error;
pub mod events;
pub mod feed;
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
pub mod mentions;
pub mod notifications;
pub mod onboarding;
pub mod outbound_http;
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
pub mod util;
pub mod workbench;
pub mod worktrees;

pub use app::{App, AppOverrides, AppState, init_logging};
pub use error::{AppError, AppResult};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tracing::Subscriber;
    use tracing_subscriber::filter::EnvFilter;
    use tracing_subscriber::layer::SubscriberExt as _;

    use crate::app::log_filter_from;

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
                tracing::event!(
                    target: "tungstenite::protocol",
                    tracing::Level::TRACE,
                    "synthetic Identify token"
                );
                tracing::event!(
                    target: "tungstenite::protocol::frame",
                    tracing::Level::TRACE,
                    "synthetic Resume payload"
                );
                tracing::event!(
                    target: "patterm_test",
                    tracing::Level::TRACE,
                    "ordinary trace"
                );
            });
            assert_eq!(
                captured.load(Ordering::SeqCst),
                1,
                "{chosen} keeps ordinary TRACE and drops both payload targets"
            );
        }
    }
}
