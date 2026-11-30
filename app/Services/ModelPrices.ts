// Pay-as-you-go API prices in USD per million tokens, so subscription usage
// can be shown as what it would have cost. Claude prices are Anthropic's
// first-party rates; OpenAI and Gemini prices come from LiteLLM's direct
// OpenAI and Gemini API entries (model_prices_and_context_window.json), last
// read on 2026-11-30. Long-context and priority-tier surcharges are not
// modelled, and neither are fast tiers, which use subscription quota faster.
export interface ModelPrice {
  input: number;
  output: number;
  cacheRead: number;
  // Five-minute cache writes; one-hour writes cost cacheWrite1h.
  cacheWrite: number;
  cacheWrite1h: number;
}

const claude = (input: number, output: number, cacheRead: number): ModelPrice => ({ input, output, cacheRead, cacheWrite: input * 1.25, cacheWrite1h: input * 2 });
// Where no cache-write price is listed, writes cost the input price.
const openai = (input: number, output: number, cacheRead: number, cacheWrite = input): ModelPrice => ({ input, output, cacheRead, cacheWrite, cacheWrite1h: cacheWrite });

// Gemini lists no cache-write price.
const gemini = (input: number, output: number, cacheRead: number): ModelPrice => ({ input, output, cacheRead, cacheWrite: input, cacheWrite1h: input });
const FREE: ModelPrice = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cacheWrite1h: 0 };

const PRICES: Record<string, ModelPrice> = {
  'claude-fable-5-2': claude(8, 40, 0.2),
  'claude-fable-5-1': claude(10, 50, 0.25),
  'claude-fable-5': claude(10, 50, 1),
  'claude-opus-5-5': claude(4, 20, 0.2),
  'claude-opus-5': claude(5, 25, 0.5),
  'claude-opus-4-8': claude(5, 25, 0.5),
  'claude-opus-4-7': claude(5, 25, 0.5),
  'claude-opus-4-6': claude(5, 25, 0.5),
  'claude-sonnet-5-5': claude(2, 10, 0.1),
  'claude-sonnet-5': claude(2, 10, 0.2),
  'claude-sonnet-4-6': claude(3, 15, 0.3),
  'claude-haiku-5-5': claude(0.1, 0.5, 0.01),
  'claude-haiku-4-5': claude(1, 5, 0.1),
  'gpt-6.2-astra': openai(8, 40, 0.4, 10),
  'gpt-6.2-sol': openai(2, 10, 0.1, 2.5),
  'gpt-6.1-terra': openai(1, 5, 0.05, 1.25),
  'gpt-6.1-sol': openai(2, 10, 0.1, 2.5),
  'gpt-6-astra': openai(10, 50, 1, 12.5),
  'gpt-6-sol': openai(2, 10, 0.2, 2.5),
  'gpt-6-luna': openai(0.1, 0.5, 0.01, 0.125),
  'gpt-5.6-sol': openai(4, 20, 0.4, 5),
  'gpt-5.6-terra': openai(2, 12, 0.2, 2.5),
  'gpt-5.6-luna': openai(0.2, 1.2, 0.02, 0.25),
  'gpt-5.5': openai(5, 30, 0.5),
  'gpt-5.4': openai(2.5, 15, 0.25),
  'gpt-5.3-codex': openai(1.75, 14, 0.175),
  'gpt-5.2-codex': openai(1.75, 14, 0.175),
  'gpt-5.1-codex': openai(1.25, 10, 0.125),
  'gpt-5-codex': openai(1.25, 10, 0.125),
  'gpt-5': openai(1.25, 10, 0.125),
  'gemini-4-neon': gemini(3, 15, 0.15),
  // Google's list prices from 1 December 2026, after an introductory half price.
  'gemini-4-argon': gemini(4, 20, 0.2),
  'gemini-4-carbon': gemini(4, 20, 0.2),
  'gemini-4-hydrogen': gemini(1.5, 7.5, 0.075),
  // Codex's automatic approval reviews have not counted towards ChatGPT plan
  // limits since 6 October 2026, and have no API price.
  'codex-auto-review': FREE
};

// Dated snapshots, such as claude-haiku-4-5-20251001, share their alias's
// price, as do speed tiers (gpt-6.1-terra-fast) and Antigravity's effort
// levels (gemini-4-neon-high).
export function modelPrice(model: string | null): ModelPrice | null {
  if (!model) return null;
  return PRICES[model] ?? PRICES[baseModel(model)] ?? null;
}

export function baseModel(model: string): string {
  return model.replace(/-\d{8}$/, '').replace(/-(?:ultrafast|fast)$/, '').replace(/-(?:minimal|low|medium|high|xhigh)$/, '');
}

export function isFreeModel(model: string | null): boolean {
  return modelPrice(model) === FREE;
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
