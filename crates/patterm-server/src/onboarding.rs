//! The Get started checklist, worked out from what is already true: an
//! agent installed and signed in, a project folder added, an agent started.
//! Once it has been hidden or finished it reads nothing and runs no checks.
//! A port of `OnboardingActions.ts`.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{HarnessId, HarnessSignIn, HarnessStatus};
use patterm_protocol::onboarding::{
    OnboardingHarness, OnboardingSettings, OnboardingStatus, OnboardingSteps, OnboardingUpdated,
};

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::events::{self, DataChanged};
use crate::harnesses::providers::provider;
use crate::settings::{self, Setting};

impl Setting for OnboardingSettings {
    const KEY: &'static str = "onboarding.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

/// The checklist. `refresh` reads the shell's environment again and scans
/// for agent CLIs first, since an installer may have just added to PATH; a
/// newly found agent also appears in the launch menus.
pub async fn status(app: &App, refresh: bool) -> AppResult<OnboardingStatus> {
    let saved: OnboardingSettings = settings::read(&app.db).await?;
    if saved.dismissed || saved.completed {
        return Ok(OnboardingStatus {
            show: false,
            dismissed: saved.dismissed,
            completed: saved.completed,
            steps: OnboardingSteps {
                install: true,
                sign_in: true,
                project: true,
                start: true,
            },
            harnesses: Vec::new(),
        });
    }

    let environment = if refresh {
        let environment = crate::shell_environment::fresh().await;
        // Discovery tells clients itself when it changed the workbench.
        crate::harnesses::discover(app, &environment).await?;
        environment
    } else {
        crate::shell_environment::resolved().await
    };
    let harnesses = harnesses(app, &environment).await?;
    let installed: Vec<&OnboardingHarness> = harnesses
        .iter()
        .filter(|harness| harness.installed)
        .collect();
    let steps = OnboardingSteps {
        install: !installed.is_empty(),
        // An agent without a check counts as signed in.
        sign_in: installed.iter().any(|harness| {
            matches!(harness.sign_in, Some(HarnessSignIn::SignedIn) | None)
                || harness.sign_in_optional
        }),
        project: has_project_folder(&app.db).await?,
        start: has_started_agent(&app.db).await?,
    };
    let completed = steps.install && steps.sign_in && steps.project && steps.start;
    if completed {
        // Reading the checklist changes nothing clients show.
        merge(&app.db, |saved| saved.completed = true).await?;
    }
    Ok(OnboardingStatus {
        show: !completed,
        dismissed: false,
        completed,
        steps,
        harnesses,
    })
}

/// Hides or restores the checklist.
pub async fn update(app: &App, dismissed: bool) -> AppResult<OnboardingUpdated> {
    let saved = merge(&app.db, |saved| saved.dismissed = dismissed).await?;
    events::dispatch(
        app,
        DataChanged {
            topics: OnboardingSettings::CHANGES.to_vec(),
        },
    )
    .await;
    Ok(OnboardingUpdated {
        dismissed: saved.dismissed,
    })
}

/// Changes one flag and keeps the other as stored now. Completion and
/// hiding can land together, such as a poll while the owner presses Hide,
/// so each reads and writes in one transaction on the single writer rather
/// than saving what an earlier read saw. A stored value that no longer reads
/// counts as the defaults, as [`settings::read`] has it.
async fn merge(
    db: &Database,
    change: impl FnOnce(&mut OnboardingSettings),
) -> AppResult<OnboardingSettings> {
    let mut tx = db.begin().await?;
    let stored = settings::read_raw_in(&mut tx, OnboardingSettings::KEY).await?;
    let mut saved: OnboardingSettings = stored
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    change(&mut saved);
    settings::write_raw_in(
        &mut tx,
        OnboardingSettings::KEY,
        &serde_json::to_string(&saved)?,
    )
    .await?;
    tx.commit().await?;
    Ok(saved)
}

/// Every harness in the providers' order, with its sign-in checked when
/// it is installed. The checks run together.
async fn harnesses(
    app: &App,
    environment: &std::collections::HashMap<String, String>,
) -> AppResult<Vec<OnboardingHarness>> {
    let recorded = crate::harnesses::list(&app.db).await?;
    let checks = &app.sign_in_checks;
    let rows = HarnessId::ALL.iter().map(|&id| {
        let found = recorded.iter().find(|row| row.harness == id).filter(|row| {
            row.status == HarnessStatus::Available && !row.executable_path.is_empty()
        });
        async move {
            let provider = provider(id);
            let sign_in = match found {
                Some(row) => {
                    checks
                        .check(id, row.executable_path.as_ref(), environment)
                        .await
                }
                None => None,
            };
            OnboardingHarness {
                harness: id,
                name: provider.display_name.to_owned(),
                installed: found.is_some(),
                version: found.and_then(|row| row.version.clone()),
                sign_in,
                sign_in_optional: provider
                    .sign_in
                    .as_ref()
                    .is_some_and(|check| check.optional),
                sign_in_command: Some(provider.sign_in_command.to_owned()),
                install_url: Some(provider.install_url.to_owned()),
            }
        }
    });
    Ok(futures_util::future::join_all(rows).await)
}

/// A repository folder: the built-in Personal project doesn't count.
async fn has_project_folder(db: &Database) -> AppResult<bool> {
    let found: Option<i64> =
        sqlx::query_scalar("select 1 from projects where kind = 'workspace' limit 1")
            .fetch_optional(db.read())
            .await?;
    Ok(found.is_some())
}

/// An agent the owner started, not a bot, the assistant or a routine.
async fn has_started_agent(db: &Database) -> AppResult<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "select 1 from sessions
         join projects on projects.id = sessions.project_id
         where projects.kind in ('workspace', 'personal')
           and sessions.session_role not in ('assistant', 'bot', 'routine')
           and sessions.bot_id is null
           and sessions.id not in (select session_id from routine_runs where session_id is not null)
         limit 1",
    )
    .fetch_optional(db.read())
    .await?;
    Ok(found.is_some())
}
