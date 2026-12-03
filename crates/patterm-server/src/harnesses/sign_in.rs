//! Whether each harness is signed in, as its own CLI says. Only signed in,
//! signed out or unknown is kept; account details in the output are never
//! stored or returned. Onboarding (M5) shows the answer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use patterm_protocol::harnesses::{HarnessId, HarnessSignIn};
use tokio::sync::Mutex;

use super::providers::provider;
use super::run::{self, Run};

const TIMEOUT: Duration = Duration::from_secs(10);
const OUTPUT_LIMIT: usize = 64 * 1024;
/// A signed-in answer is reused this long. Other answers are checked again
/// each time, since the owner is likely signing in.
const SIGNED_IN_TTL: Duration = Duration::from_secs(5 * 60);

struct Answer {
    state: HarnessSignIn,
    at: Instant,
    executable: PathBuf,
}

/// The last answer per harness. Held as an application instance.
#[derive(Default)]
pub struct SignInChecks {
    answers: [Mutex<Option<Answer>>; 4],
}

impl SignInChecks {
    /// `None` when the harness has no check. Checks for the same harness
    /// run one at a time, and one that waited reuses the answer that
    /// finished meanwhile.
    pub async fn check(
        &self,
        harness: HarnessId,
        executable: &Path,
        environment: &HashMap<String, String>,
    ) -> Option<HarnessSignIn> {
        let check = provider(harness).sign_in.as_ref()?;
        let asked = Instant::now();
        let slot = HarnessId::ALL.iter().position(|id| *id == harness)?;
        let mut answer = self.answers[slot].lock().await;
        if let Some(previous) = answer.as_ref()
            && previous.executable == executable
            && (previous.at >= asked
                || (previous.state == HarnessSignIn::SignedIn
                    && previous.at.elapsed() < SIGNED_IN_TTL))
        {
            return Some(previous.state);
        }
        let output = run::capture(Run {
            executable,
            args: check.args,
            environment,
            cwd: None,
            timeout: TIMEOUT,
            limit: OUTPUT_LIMIT,
        })
        .await;
        // A signal, including the timeout's kill, leaves it unknown.
        let state = output
            .filter(|output| output.code.is_some())
            .map_or(HarnessSignIn::Unknown, |output| (check.parse)(&output));
        *answer = Some(Answer {
            state,
            at: Instant::now(),
            executable: executable.to_owned(),
        });
        Some(state)
    }
}
