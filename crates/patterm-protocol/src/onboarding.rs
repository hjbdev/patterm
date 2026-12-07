//! The Get started checklist in the sidebar: an agent installed and signed
//! in, a project folder added, an agent started. Field names keep the
//! TypeScript server's camelCase.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::harnesses::{HarnessId, HarnessSignIn};

/// The `onboarding.v1` setting. Once hidden or finished, the checklist
/// never shows again unless the owner restores it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OnboardingSettings {
    pub dismissed: bool,
    pub completed: bool,
}

/// One harness as the checklist shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "onboarding.ts")]
pub struct OnboardingHarness {
    pub harness: HarnessId,
    pub name: String,
    pub installed: bool,
    pub version: Option<String>,
    /// Null when it isn't installed or has no check.
    pub sign_in: Option<HarnessSignIn>,
    /// It also works without a sign-in, so signed out is only a hint.
    pub sign_in_optional: bool,
    pub sign_in_command: Option<String>,
    pub install_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "onboarding.ts")]
pub struct OnboardingSteps {
    pub install: bool,
    pub sign_in: bool,
    pub project: bool,
    pub start: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "onboarding.ts")]
pub struct OnboardingStatus {
    pub show: bool,
    /// Hidden by the owner, who can bring it back.
    pub dismissed: bool,
    /// True once every step has been done, now or before.
    pub completed: bool,
    pub steps: OnboardingSteps,
    pub harnesses: Vec<OnboardingHarness>,
}

/// `GET /api/settings/onboarding`'s query.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, deny_unknown_fields)]
#[ts(export_to = "onboarding.ts")]
pub struct OnboardingQuery {
    /// Read the shell's environment again and scan for agent CLIs first.
    pub refresh: bool,
}

/// Hides or restores the checklist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "onboarding.ts")]
pub struct UpdateOnboarding {
    pub dismissed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "onboarding.ts")]
pub struct OnboardingUpdated {
    pub dismissed: bool,
}
