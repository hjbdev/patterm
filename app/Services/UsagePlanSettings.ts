import { z } from 'zod';

export const PLAN_HARNESSES = ['claude', 'codex', 'agy'] as const;
export type PlanHarness = typeof PLAN_HARNESSES[number];

const price = z.number().finite().min(0).max(100_000).nullable().default(null);

// What each subscription costs a month, in one currency, and how many units
// of it a US dollar buys, so API-price value can be compared with the price.
// The rate is entered by hand: Patterm fetches no exchange rates.
export const usagePlanSettingsInput = z.object({
  currency: z.string().trim().toUpperCase().regex(/^[A-Z]{3}$/).default('GBP'),
  // 0.764 GBP to the US dollar on 30 November 2026.
  usdRate: z.number().finite().positive().max(100_000).default(0.764),
  plans: z.object({ claude: price, codex: price, agy: price }).strict().default({ claude: null, codex: null, agy: null }),
  // Notify when one thread uses a weekly window unusually fast or for hours.
  runawayAlerts: z.boolean().default(true)
}).strict();

export type UsagePlanSettings = z.infer<typeof usagePlanSettingsInput>;
