//! The Get started checklist, worked out from what is already true: an
//! agent installed and signed in, a project folder added, an agent started.
//! Once it has been hidden or finished it reads nothing and runs no checks.
//! A port of `OnboardingActions.ts`.

use laravel::db;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{HarnessId, HarnessSignIn, HarnessStatus};
use patterm_protocol::onboarding::{
    OnboardingHarness, OnboardingSettings, OnboardingStatus, OnboardingSteps, OnboardingUpdated,
};

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::harnesses::providers::provider;
use crate::harnesses::sign_in::SignInChecks;
use crate::settings::{self, Setting};

impl Setting for OnboardingSettings {
    const KEY: &'static str = "onboarding.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

/// The checklist. `refresh` reads the shell's environment again and scans
/// for agent CLIs first, since an installer may have just added to PATH; a
/// newly found agent also appears in the launch menus.
pub async fn status(refresh: bool) -> laravel::Result<OnboardingStatus> {
    let saved: OnboardingSettings = settings::read().await?;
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
        crate::harnesses::discover(&environment).await?;
        environment
    } else {
        crate::shell_environment::resolved().await
    };
    let harnesses = harnesses(&environment).await?;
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
        project: has_project_folder().await?,
        start: has_started_agent().await?,
    };
    let completed = steps.install && steps.sign_in && steps.project && steps.start;
    if completed {
        // Reading the checklist changes nothing clients show.
        merge(|saved| saved.completed = true).await?;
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
pub async fn update(dismissed: bool) -> laravel::Result<OnboardingUpdated> {
    let saved = merge(|saved| saved.dismissed = dismissed).await?;
    DataChanged {
        topics: OnboardingSettings::CHANGES.to_vec(),
    }
    .dispatch()
    .await?;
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
    change: impl FnOnce(&mut OnboardingSettings),
) -> laravel::Result<OnboardingSettings> {
    db::connection(APP)?
        .transaction(async |tx| {
            let stored: Option<String> = tx
                .query("select value from settings where key = ?")
                .bind(OnboardingSettings::KEY)
                .scalar()
                .await?;
            let mut saved: OnboardingSettings = stored
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default();
            change(&mut saved);
            tx.query(
                "insert into settings (key, value, updated_at) values (?, ?, ?)
                 on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(OnboardingSettings::KEY)
            .bind(serde_json::to_string(&saved)?)
            .bind(crate::time::now_iso())
            .statement()
            .await?;
            Ok(saved)
        })
        .await
}

/// Every harness in the providers' order, with its sign-in checked when
/// it is installed. The checks run together.
async fn harnesses(
    environment: &std::collections::HashMap<String, String>,
) -> laravel::Result<Vec<OnboardingHarness>> {
    let recorded = crate::harnesses::list().await?;
    let checks = laravel::resolve::<SignInChecks>().await?;
    let rows = HarnessId::ALL.iter().map(|&id| {
        let found = recorded.iter().find(|row| row.harness == id).filter(|row| {
            row.status == HarnessStatus::Available && !row.executable_path.is_empty()
        });
        let checks = &checks;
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
async fn has_project_folder() -> laravel::Result<bool> {
    let found: Option<i64> = db::connection(APP_READ)?
        .query("select 1 from projects where kind = 'workspace' limit 1")
        .scalar()
        .await?;
    Ok(found.is_some())
}

/// An agent the owner started, not a bot, the assistant or a routine.
async fn has_started_agent() -> laravel::Result<bool> {
    let found: Option<i64> = db::connection(APP_READ)?
        .query(
            "select 1 from sessions
             join projects on projects.id = sessions.project_id
             where projects.kind in ('workspace', 'personal')
               and sessions.session_role not in ('assistant', 'bot', 'routine')
               and sessions.bot_id is null
               and sessions.id not in (select session_id from routine_runs where session_id is not null)
             limit 1",
        )
        .scalar()
        .await?;
    Ok(found.is_some())
}
