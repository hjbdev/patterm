//! What each subscription's quota is worth at API prices, against what the
//! owner pays for it.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::usage::{
    PlanHarness, UnusedAtReset, UsageLimit, UsagePlanSettings, UsagePlanValue,
};

use super::attribution::quota_pool;
use crate::settings::Setting;

impl Setting for UsagePlanSettings {
    const KEY: &'static str = "usage_plans.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

const WEEK_MINUTES: i64 = 7 * 24 * 60;
const WEEKS_PER_MONTH: f64 = 52.0 / 12.0;

/// Antigravity's value comes from its Gemini pool, which is where its usage
/// goes.
fn weekly_window(limits: &[UsageLimit], harness: PlanHarness) -> Option<&UsageLimit> {
    limits.iter().find(|limit| {
        limit.harness == harness.as_str()
            && !limit.expired
            && limit
                .history
                .as_ref()
                .is_some_and(|history| history.length_minutes == WEEK_MINUTES)
            && quota_pool(&limit.harness, &limit.label).is_some()
            && (harness != PlanHarness::Agy || limit.label.starts_with("Gemini"))
    })
}

pub fn plan_values(limits: &[UsageLimit], settings: &UsagePlanSettings) -> Vec<UsagePlanValue> {
    PlanHarness::ALL
        .into_iter()
        .filter_map(|harness| {
            let monthly_price = settings.plans.get(harness);
            let window = weekly_window(limits, harness);
            if window.is_none() && monthly_price.is_none() {
                return None;
            }
            let history = window.and_then(|window| window.history.as_ref());
            let per_point = history.and_then(|history| history.value_per_point_usd);
            let weekly_capacity_usd = per_point.map(|per_point| per_point * 100.0);
            let monthly_capacity =
                weekly_capacity_usd.map(|weekly| weekly * WEEKS_PER_MONTH * settings.usd_rate);
            let unused = history
                .and_then(|history| history.previous_peak)
                .map(|peak| (100.0 - peak).max(0.0));
            Some(UsagePlanValue {
                harness,
                label: window.map(|window| window.label.clone()),
                currency: settings.currency.clone(),
                monthly_price,
                value_per_point_usd: per_point,
                weekly_capacity_usd,
                monthly_capacity,
                value_per_unit: match (monthly_capacity, monthly_price) {
                    (Some(capacity), Some(price)) if price != 0.0 => Some(capacity / price),
                    _ => None,
                },
                unused_at_last_reset: unused.map(|percent| UnusedAtReset {
                    percent,
                    value: per_point.map(|per_point| percent * per_point * settings.usd_rate),
                }),
            })
        })
        .collect()
}
