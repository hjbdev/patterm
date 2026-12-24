//! The agent CLIs installed on this host, and what the owner chose for
//! them: discovery, sign-in checks, model presets and the model catalogue.
//!
//! `crate::harness` runs agent sessions on the harness hosts; this module
//! is what launching one needs to know first.

pub mod models;
pub mod presets;
pub mod providers;
pub mod run;
pub mod sign_in;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{
    AgentCapabilities, DiscoveredHarness, Discovery, HarnessId, HarnessInstallation, HarnessStatus,
};
use serde_json::json;

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::events::{self, DataChanged};
use crate::timeline::{Actor, ActorKind, TimelineEvent};
use models::ModelCatalog;
use providers::{PROVIDERS, Provider};
use run::Run;

const VERSION_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a failed first discovery waits before it tries again.
const DISCOVERY_RETRY: Duration = Duration::from_secs(30);
const VERSION_OUTPUT_LIMIT: usize = 1024 * 1024;

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    harness: String,
    executable_path: String,
    version: Option<String>,
    status: String,
    discovered_at: String,
    last_checked_at: String,
}

#[derive(sqlx::FromRow)]
struct Recorded {
    harness: String,
    status: String,
    version: Option<String>,
    executable_path: String,
}

/// Start-up: scans for harnesses in the background, then refreshes stale
/// model lists, which need the executables the scan found, and keeps them
/// fresh. `discovered` runs once a scan has recorded what it found; a
/// failed first scan is retried until one does. Failures are logged and
/// never hold up start-up.
pub fn start(app: &App, discovered: impl FnOnce() + Send + 'static) {
    let app = std::sync::Arc::clone(app);
    tokio::spawn(async move {
        let environment = crate::shell_environment::resolved().await;
        let mut first = true;
        loop {
            let started = std::time::Instant::now();
            let found = match discover(&app, &environment).await {
                Ok(discovery) => {
                    tracing::info!(
                        elapsed_ms = started.elapsed().as_millis(),
                        available = ?discovery
                            .harnesses
                            .iter()
                            .filter(|row| row.status == HarnessStatus::Available)
                            .map(|row| row.harness.as_str())
                            .collect::<Vec<_>>(),
                        "discovered harnesses"
                    );
                    true
                }
                Err(error) => {
                    tracing::warn!(%error, "harness discovery failed");
                    false
                }
            };
            if first {
                first = false;
                ModelCatalog::start(&app);
            }
            if found {
                discovered();
                return;
            }
            tokio::time::sleep(DISCOVERY_RETRY).await;
        }
    });
}

/// Every known harness as the last discovery recorded it, by name.
pub async fn list(db: &Database) -> AppResult<Vec<HarnessInstallation>> {
    let rows = sqlx::query_as::<_, Row>(
        "select id, harness, executable_path, version, status, discovered_at, last_checked_at
         from harness_installations order by harness asc",
    )
    .fetch_all(db.read())
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let harness = HarnessId::parse(&row.harness)?;
            Some(HarnessInstallation {
                harness,
                status: HarnessStatus::parse(&row.status)?,
                id: row.id,
                executable_path: row.executable_path,
                version: row.version,
                discovered_at: row.discovered_at,
                last_checked_at: row.last_checked_at,
                capabilities: Some(AgentCapabilities::of(harness)),
            })
        })
        .collect())
}

/// The executable the last discovery found for `harness`, if it ran.
pub async fn executable(db: &Database, harness: HarnessId) -> AppResult<Option<PathBuf>> {
    executable_on(db.read(), harness).await
}

/// [`executable`] read on `executor` (for example `&mut *tx` inside a
/// transaction or `db.read()` outside one).
pub async fn executable_on<'e, E>(executor: E, harness: HarnessId) -> AppResult<Option<PathBuf>>
where
    E: sqlx::SqliteExecutor<'e>,
{
    let path: Option<String> = sqlx::query_scalar(
        "select executable_path from harness_installations
         where harness = ? and status = 'available'
         order by last_checked_at desc limit 1",
    )
    .bind(harness.as_str())
    .fetch_optional(executor)
    .await?;
    Ok(path
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from))
}

/// Scans PATH for every harness and probes each one's version. Changes
/// nothing; [`discover`] records the result.
pub async fn scan(environment: &HashMap<String, String>) -> Vec<DiscoveredHarness> {
    let mut scans = Vec::new();
    for provider in &PROVIDERS {
        let environment = environment.clone();
        scans.push(tokio::spawn(async move {
            scan_one(provider, &environment).await
        }));
    }
    let mut found = Vec::new();
    for (provider, scan) in PROVIDERS.iter().zip(scans) {
        found.push(scan.await.unwrap_or_else(|error| {
            tracing::warn!(harness = %provider.id, %error, "a harness scan failed");
            DiscoveredHarness {
                harness: provider.id,
                executable_path: None,
                version: None,
                status: HarnessStatus::Broken,
            }
        }));
    }
    found
}

async fn scan_one(
    provider: &'static Provider,
    environment: &HashMap<String, String>,
) -> DiscoveredHarness {
    let missing = DiscoveredHarness {
        harness: provider.id,
        executable_path: None,
        version: None,
        status: HarnessStatus::Missing,
    };
    let Some(executable) = provider
        .executable_candidates
        .iter()
        .find_map(|name| run::find_executable(name, environment))
    else {
        return missing;
    };
    let executable_path = Some(executable.to_string_lossy().into_owned());
    let Some(args) = provider.version_args else {
        return DiscoveredHarness {
            executable_path,
            status: HarnessStatus::Available,
            ..missing
        };
    };
    let output = run::capture(Run {
        executable: &executable,
        args,
        environment,
        cwd: None,
        timeout: VERSION_TIMEOUT,
        limit: VERSION_OUTPUT_LIMIT,
    })
    .await;
    // Some CLIs exit non-zero yet still print a usable version banner, so
    // any run that printed something counts.
    match output {
        Some(output) if output.code == Some(0) || !output.combined().trim().is_empty() => {
            DiscoveredHarness {
                executable_path,
                version: providers::first_semver(&output.combined()),
                status: HarnessStatus::Available,
                ..missing
            }
        }
        _ => DiscoveredHarness {
            executable_path,
            status: HarnessStatus::Broken,
            ..missing
        },
    }
}

/// [`discover`] with PATH read again, so a CLI installed, moved or removed
/// since start-up is noticed.
pub async fn rediscover(app: &App) -> AppResult<Discovery> {
    let environment = crate::shell_environment::fresh().await;
    discover(app, &environment).await
}

/// Scans for harnesses and records what it found, one row per harness,
/// keeping when each was first found. The timeline records a scan only
/// when it changed something, since onboarding scans again while open.
pub async fn discover(app: &App, environment: &HashMap<String, String>) -> AppResult<Discovery> {
    let found = scan(environment).await;
    let now = crate::time::now_iso();
    let mut tx = app.db.begin().await?;
    let before = sqlx::query_as::<_, Recorded>(
        "select harness, status, version, executable_path from harness_installations",
    )
    .fetch_all(&mut *tx)
    .await?;
    let fingerprint = |status: &str, version: Option<&str>, path: &str| {
        format!("{status}|{}|{path}", version.unwrap_or_default())
    };
    let before: HashMap<String, String> = before
        .into_iter()
        .map(|row| {
            let print = fingerprint(&row.status, row.version.as_deref(), &row.executable_path);
            (row.harness, print)
        })
        .collect();
    let changed = found.iter().any(|row| {
        before.get(row.harness.as_str())
            != Some(&fingerprint(
                row.status.as_str(),
                row.version.as_deref(),
                row.executable_path.as_deref().unwrap_or_default(),
            ))
    });
    for row in &found {
        sqlx::query(
            "insert into harness_installations
               (id, harness, executable_path, version, status, discovered_at, last_checked_at)
             values (?, ?, ?, ?, ?, ?, ?)
             on conflict(harness) do update set
               executable_path = excluded.executable_path, version = excluded.version,
               status = excluded.status, last_checked_at = excluded.last_checked_at",
        )
        .bind(format!("harness_{}", uuid::Uuid::new_v4()))
        .bind(row.harness.as_str())
        .bind(row.executable_path.as_deref().unwrap_or_default())
        .bind(row.version.as_deref())
        .bind(row.status.as_str())
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }
    if changed {
        TimelineEvent {
            event_type: "harness.discovered",
            project_id: None,
            session_id: None,
            process_id: None,
            actor: &Actor {
                kind: ActorKind::System,
                id: None,
            },
            metadata: json!({
                "count": found.len(),
                "available": found
                    .iter()
                    .filter(|row| row.status == HarnessStatus::Available)
                    .map(|row| row.harness)
                    .collect::<Vec<_>>(),
            }),
        }
        .append_in(&mut tx)
        .await?;
    }
    tx.commit().await?;
    if changed {
        // A newly found agent appears in the launch menus.
        events::dispatch(
            app,
            DataChanged {
                topics: vec![ChangeTopic::Workbench],
            },
        )
        .await;
    }
    Ok(Discovery {
        harnesses: found,
        changed,
    })
}
