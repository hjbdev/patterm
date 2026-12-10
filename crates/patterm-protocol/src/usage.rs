//! Token usage and quota windows: the Usage page's summary, and the owner's
//! subscription prices it compares them with.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

/// `GET /api/usage`: the days the summary covers, ending today.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "usage.ts")]
pub struct UsageQuery {
    /// 1, 7, 30 or 90; 30 when unset.
    #[ts(optional)]
    pub days: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsageTokens {
    #[ts(type = "number")]
    pub input_tokens: i64,
    #[ts(type = "number")]
    pub cache_read_tokens: i64,
    #[ts(type = "number")]
    pub cache_write_tokens: i64,
    #[ts(type = "number")]
    pub output_tokens: i64,
    #[ts(type = "number")]
    pub reasoning_tokens: i64,
    #[ts(type = "number")]
    pub responses: i64,
    /// What the tokens would cost at API list prices, or OpenCode's own
    /// figure for models without one.
    pub cost_usd: f64,
    /// Processed tokens from models without a known price, left out of
    /// `costUsd`.
    #[ts(type = "number")]
    pub unpriced_tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsageDay {
    pub day: String,
    pub provider: String,
    #[serde(flatten)]
    pub tokens: UsageTokens,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsageModel {
    pub provider: String,
    pub model: Option<String>,
    #[serde(flatten)]
    pub tokens: UsageTokens,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsageProject {
    pub project_id: Option<String>,
    pub name: Option<String>,
    #[serde(flatten)]
    pub tokens: UsageTokens,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct QuotaPoint {
    pub at: String,
    pub used_percent: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "usage.ts")]
pub enum QuotaThreadKind {
    Routine,
    Bot,
    Assistant,
}

/// The conversation at the root of a thread: subagents and Codex's automatic
/// reviews count with the conversation that started them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct QuotaThread {
    pub conversation_id: String,
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub provider: String,
    pub kind: Option<QuotaThreadKind>,
    /// The routine's or bot's name.
    pub kind_name: Option<String>,
    /// Estimated points of the window this thread used.
    pub percent: f64,
    /// What its usage in the window would cost at API prices.
    pub cost_usd: f64,
    #[ts(type = "number")]
    pub responses: i64,
    /// Codex automatic review checks, which ChatGPT plans do not count.
    #[ts(type = "number")]
    pub free_responses: i64,
    /// Points shared to its usage in the last hour.
    pub last_hour_percent: f64,
    pub first_used_at: Option<String>,
    pub last_used_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct QuotaAttribution {
    /// The usage this window counts, such as "Codex, and GPT models in
    /// OpenCode".
    pub pool: String,
    pub threads: Vec<QuotaThread>,
    /// Points shared by threads below the top ones.
    pub other_percent: f64,
    #[ts(type = "number")]
    pub other_threads: i64,
    /// Points with no usage in Patterm's history, such as from a provider's
    /// own apps.
    pub unseen_percent: f64,
    /// Every rise in the window, shared out.
    pub attributed_percent: f64,
    /// API-price value of the usage up to the latest rise, and the points
    /// priced usage accounts for.
    pub value_usd: f64,
    pub value_points: f64,
    /// Cumulative points per top thread at each point of the window, then
    /// other threads, then unseen usage. Left out for agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cumulative: Option<Vec<Vec<f64>>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct PreviousWindow {
    pub start: String,
    pub end: String,
    pub points: Vec<QuotaPoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct QuotaWindowHistory {
    pub start: String,
    #[ts(type = "number")]
    pub length_minutes: i64,
    /// The running highest reading in the window, at each rise.
    pub points: Vec<QuotaPoint>,
    pub previous: Option<PreviousWindow>,
    /// The highest reading in the previous window.
    pub previous_peak: Option<f64>,
    pub attribution: Option<QuotaAttribution>,
    /// API-price value per point over this window and the previous one.
    pub value_per_point_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsageLimit {
    pub harness: String,
    pub label: String,
    pub used_percent: f64,
    pub resets_at: Option<String>,
    pub observed_at: String,
    /// The window ended after this observation, so its figure no longer
    /// applies.
    pub expired: bool,
    /// Where the window ends at the recent pace, when there is enough to tell.
    pub projected_percent: Option<f64>,
    /// When the window runs out at that pace, if before it resets.
    pub exhausts_at: Option<String>,
    pub history: Option<QuotaWindowHistory>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UnusedAtReset {
    pub percent: f64,
    pub value: Option<f64>,
}

/// What a subscription's quota is worth at API prices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsagePlanValue {
    pub harness: PlanHarness,
    /// The weekly window the value comes from.
    pub label: Option<String>,
    pub currency: String,
    pub monthly_price: Option<f64>,
    /// What a point of the weekly window bought at API prices, in US dollars.
    pub value_per_point_usd: Option<f64>,
    /// A whole weekly window at that rate, in US dollars.
    pub weekly_capacity_usd: Option<f64>,
    /// A month of weekly windows at that rate, in the plan's currency.
    pub monthly_capacity: Option<f64>,
    /// Monthly capacity per unit of the plan's price, such as per £1.
    pub value_per_unit: Option<f64>,
    /// What the previous weekly window left unused when it reset.
    pub unused_at_last_reset: Option<UnusedAtReset>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsageSkill {
    pub name: String,
    #[ts(type = "number")]
    pub agent_uses: i64,
    #[ts(type = "number")]
    pub user_uses: i64,
    pub providers: Vec<String>,
    pub last_used_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsageSummary {
    pub since: String,
    pub days: u32,
    /// Every day in the range on the server's calendar, as YYYY-MM-DD.
    pub day_keys: Vec<String>,
    pub history_available: bool,
    pub totals: UsageTokens,
    pub auto_summaries: UsageTokens,
    pub daily: Vec<UsageDay>,
    pub models: Vec<UsageModel>,
    pub projects: Vec<UsageProject>,
    pub limits: Vec<UsageLimit>,
    pub plans: Vec<UsagePlanValue>,
    pub skills: Vec<UsageSkill>,
}

/// A harness with a subscription whose value the Usage page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "usage.ts")]
pub enum PlanHarness {
    Claude,
    Codex,
    Agy,
}

impl PlanHarness {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agy];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }
}

/// Monthly prices in the plans' currency; unset when unknown.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default, deny_unknown_fields)]
#[ts(export_to = "usage.ts")]
pub struct PlanPrices {
    pub claude: Option<f64>,
    pub codex: Option<f64>,
    pub agy: Option<f64>,
}

impl PlanPrices {
    pub fn get(&self, harness: PlanHarness) -> Option<f64> {
        match harness {
            PlanHarness::Claude => self.claude,
            PlanHarness::Codex => self.codex,
            PlanHarness::Agy => self.agy,
        }
    }
}

/// `GET` and `PUT /api/settings/usage-plans`: what each subscription costs a
/// month, in one currency, and how many units of it a US dollar buys. The
/// rate is entered by hand: Patterm fetches no exchange rates.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "usage.ts")]
pub struct UsagePlanSettings {
    /// An ISO 4217 code, such as GBP.
    pub currency: String,
    pub usd_rate: f64,
    pub plans: PlanPrices,
    /// Notify when one thread uses a weekly window unusually fast or for
    /// hours.
    pub runaway_alerts: bool,
}

impl Default for UsagePlanSettings {
    fn default() -> Self {
        Self {
            currency: "GBP".into(),
            // 0.764 GBP to the US dollar on 30 November 2026.
            usd_rate: 0.764,
            plans: PlanPrices::default(),
            runaway_alerts: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct UncheckedPlans {
    currency: String,
    usd_rate: f64,
    plans: PlanPrices,
    runaway_alerts: bool,
}

impl Default for UncheckedPlans {
    fn default() -> Self {
        let defaults = UsagePlanSettings::default();
        Self {
            currency: defaults.currency,
            usd_rate: defaults.usd_rate,
            plans: defaults.plans,
            runaway_alerts: defaults.runaway_alerts,
        }
    }
}

const MAX_AMOUNT: f64 = 100_000.0;

impl<'de> Deserialize<'de> for UsagePlanSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_from(UncheckedPlans::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl TryFrom<UncheckedPlans> for UsagePlanSettings {
    type Error = String;

    fn try_from(raw: UncheckedPlans) -> Result<Self, Self::Error> {
        let currency = raw.currency.trim().to_uppercase();
        if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err("currency must be a three-letter code".into());
        }
        if !raw.usd_rate.is_finite() || raw.usd_rate <= 0.0 || raw.usd_rate > MAX_AMOUNT {
            return Err(format!("usdRate must be above 0 and at most {MAX_AMOUNT}"));
        }
        for price in [raw.plans.claude, raw.plans.codex, raw.plans.agy]
            .into_iter()
            .flatten()
        {
            if !price.is_finite() || !(0.0..=MAX_AMOUNT).contains(&price) {
                return Err(format!("plan prices must be from 0 to {MAX_AMOUNT}"));
            }
        }
        Ok(Self {
            currency,
            usd_rate: raw.usd_rate,
            plans: raw.plans,
            runaway_alerts: raw.runaway_alerts,
        })
    }
}
