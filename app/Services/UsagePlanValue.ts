import { quotaPool } from './QuotaAttribution';
import type { UsageLimit } from './UsageService';
import { PLAN_HARNESSES, type PlanHarness, type UsagePlanSettings } from './UsagePlanSettings';

export interface UsagePlanValue {
  harness: PlanHarness;
  // The weekly window the value comes from.
  label: string | null;
  currency: string;
  monthlyPrice: number | null;
  // What a point of the weekly window bought at API prices, in US dollars.
  valuePerPointUsd: number | null;
  // A whole weekly window at that rate, in US dollars.
  weeklyCapacityUsd: number | null;
  // A month of weekly windows at that rate, in the plan's currency.
  monthlyCapacity: number | null;
  // Monthly capacity per unit of the plan's price, such as per £1.
  valuePerUnit: number | null;
  // What the previous weekly window left unused when it reset.
  unusedAtLastReset: { percent: number; value: number | null } | null;
}

const WEEK_MINUTES = 7 * 24 * 60;
const WEEKS_PER_MONTH = 52 / 12;

// Antigravity's value comes from its Gemini pool, which is where its usage goes.
function weeklyWindow(limits: UsageLimit[], harness: PlanHarness): UsageLimit | null {
  return limits.find((limit) => limit.harness === harness && !limit.expired && limit.history?.lengthMinutes === WEEK_MINUTES
    && Boolean(quotaPool(limit.harness, limit.label)) && (harness !== 'agy' || limit.label.startsWith('Gemini'))) ?? null;
}

export function planValues(limits: UsageLimit[], settings: UsagePlanSettings): UsagePlanValue[] {
  return PLAN_HARNESSES.flatMap((harness) => {
    const monthlyPrice = settings.plans[harness];
    const window = weeklyWindow(limits, harness);
    if (!window && monthlyPrice === null) return [];
    const perPoint = window?.history?.valuePerPointUsd ?? null;
    const weeklyCapacityUsd = perPoint === null ? null : perPoint * 100;
    const monthlyCapacity = weeklyCapacityUsd === null ? null : weeklyCapacityUsd * WEEKS_PER_MONTH * settings.usdRate;
    const peak = window?.history?.previousPeak ?? null;
    const unused = peak === null ? null : Math.max(0, 100 - peak);
    return [{
      harness,
      label: window?.label ?? null,
      currency: settings.currency,
      monthlyPrice,
      valuePerPointUsd: perPoint,
      weeklyCapacityUsd,
      monthlyCapacity,
      valuePerUnit: monthlyCapacity !== null && monthlyPrice ? monthlyCapacity / monthlyPrice : null,
      unusedAtLastReset: unused === null ? null : { percent: unused, value: perPoint === null ? null : unused * perPoint * settings.usdRate }
    }];
  });
}
