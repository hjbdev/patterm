import { z } from 'zod';

// Pay-as-you-go API prices in USD per million tokens, so subscription usage
// can be shown as what it would have cost. Patterm keeps no prices of its own:
// ModelPriceService reads them from LiteLLM's public price list, using its
// first-party Anthropic, OpenAI and Gemini entries. Long-context and
// priority-tier surcharges are not modelled, and neither are fast tiers,
// which use subscription quota faster.
export interface ModelPrice {
  input: number;
  output: number;
  cacheRead: number;
  // Five-minute cache writes; one-hour writes cost cacheWrite1h.
  cacheWrite: number;
  cacheWrite1h: number;
}

const price = z.number().finite().min(0);
export const modelPriceTableInput = z.record(z.string(), z.object({ input: price, output: price, cacheRead: price, cacheWrite: price, cacheWrite1h: price }).strict());
export type ModelPriceTable = z.infer<typeof modelPriceTableInput>;

// The first-party providers in LiteLLM's list. Their keys are bare model IDs,
// except Gemini's, which carry a `gemini/` prefix.
const FIRST_PARTY = new Set(['anthropic', 'openai', 'gemini']);
const CHAT_MODES = new Set(['chat', 'responses']);
const perToken = z.number().finite().min(0).nullish();
const liteLlmEntry = z.object({
  litellm_provider: z.string(),
  mode: z.string().optional(),
  input_cost_per_token: perToken,
  output_cost_per_token: perToken,
  cache_read_input_token_cost: perToken,
  cache_creation_input_token_cost: perToken,
  cache_creation_input_token_cost_above_1hr: perToken
}).passthrough();

// Reads LiteLLM's model_prices_and_context_window.json into per-million
// prices. Where it lists no cache price, cache tokens cost the input price.
export function parseLiteLlmPrices(raw: unknown): ModelPriceTable {
  if (!raw || typeof raw !== 'object') throw new Error('The price list is not an object');
  const table: ModelPriceTable = {};
  for (const [key, value] of Object.entries(raw as Record<string, unknown>)) {
    const entry = liteLlmEntry.safeParse(value);
    if (!entry.success || !FIRST_PARTY.has(entry.data.litellm_provider) || (entry.data.mode && !CHAT_MODES.has(entry.data.mode))) continue;
    const model = entry.data.litellm_provider === 'gemini' ? key.replace(/^gemini\//, '') : key;
    const { input_cost_per_token: input, output_cost_per_token: output } = entry.data;
    if (model.includes('/') || input == null || output == null) continue;
    const cacheWrite = entry.data.cache_creation_input_token_cost ?? input;
    table[model] = {
      input: perMillion(input),
      output: perMillion(output),
      cacheRead: perMillion(entry.data.cache_read_input_token_cost ?? input),
      cacheWrite: perMillion(cacheWrite),
      cacheWrite1h: perMillion(entry.data.cache_creation_input_token_cost_above_1hr ?? cacheWrite)
    };
  }
  return table;
}

// Rounded to a billionth of a dollar, which drops floating-point noise such
// as 0.2e-6 becoming 0.19999999999999998.
function perMillion(perToken: number): number {
  return Math.round(perToken * 1e15) / 1e9;
}

let prices: ModelPriceTable = {};
let version = '';

// Replaces the prices every lookup uses. The version changes with them, so
// cached figures computed from older prices can be told apart.
export function setModelPrices(table: ModelPriceTable, tableVersion: string): void {
  prices = table;
  version = tableVersion;
}

export function modelPricesVersion(): string {
  return version;
}

// Codex's automatic approval reviews have not counted towards ChatGPT plan
// limits since 6 October 2026, and have no API price.
const FREE_MODELS = new Set(['codex-auto-review']);
const FREE: ModelPrice = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cacheWrite1h: 0 };

// Dated snapshots, such as claude-haiku-4-5-20251001, share their alias's
// price, as do speed tiers (gpt-6.1-terra-fast) and Antigravity's effort
// levels (gemini-4-neon-high).
export function modelPrice(model: string | null): ModelPrice | null {
  if (!model) return null;
  if (isFreeModel(model)) return FREE;
  return prices[model] ?? prices[baseModel(model)] ?? null;
}

export function baseModel(model: string): string {
  return model.replace(/-\d{8}$/, '').replace(/-(?:ultrafast|fast)$/, '').replace(/-(?:minimal|low|medium|high|xhigh)$/, '');
}

export function isFreeModel(model: string | null): boolean {
  return Boolean(model && FREE_MODELS.has(baseModel(model)));
}

export interface PricedTokens {
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  cacheWrite1hTokens: number;
  outputTokens: number;
}

export function apiCost(price: ModelPrice, tokens: PricedTokens): number {
  const fiveMinuteWrites = Math.max(0, tokens.cacheWriteTokens - tokens.cacheWrite1hTokens);
  return (tokens.inputTokens * price.input
    + tokens.outputTokens * price.output
    + tokens.cacheReadTokens * price.cacheRead
    + fiveMinuteWrites * price.cacheWrite
    + tokens.cacheWrite1hTokens * price.cacheWrite1h) / 1_000_000;
}
