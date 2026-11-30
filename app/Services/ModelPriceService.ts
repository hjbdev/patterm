import { z } from 'zod';
import type { DebugLogService } from './DebugLogService';
import { modelPriceTableInput, parseLiteLlmPrices, setModelPrices } from './ModelPrices';
import type { SettingsService } from './SettingsService';

// LiteLLM's public list of model prices. Fetching it sends nothing about the
// user: it is a plain GET of a public file.
export const MODEL_PRICES_URL = 'https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json';
const REFRESH_MS = 24 * 60 * 60_000;
// Hourly checks retry a failed fetch without waiting a day.
const CHECK_MS = 60 * 60_000;
const TIMEOUT_MS = 60_000;
const MAX_BYTES = 32 * 1024 * 1024;

export const modelPriceCatalogInput = z.object({
  source: z.string().nullable().default(null),
  refreshedAt: z.string().nullable().default(null),
  error: z.string().nullable().default(null),
  prices: modelPriceTableInput.default({})
}).strict();
export type ModelPriceCatalog = z.infer<typeof modelPriceCatalogInput>;

interface Options {
  settings: Pick<SettingsService, 'modelPriceCatalog' | 'updateModelPriceCatalog'>;
  fetch?: typeof fetch;
  now?: () => number;
  debugLog?: Pick<DebugLogService, 'write'>;
}

// Keeps API prices current from LiteLLM's list, saved in settings so they
// survive restarts and offline starts. Until the first fetch succeeds no
// model has a price, and the Usage page shows costs as unknown.
export class ModelPriceService {
  private timer: ReturnType<typeof setInterval> | null = null;
  private pending: Promise<void> | null = null;
  private disposed = false;
  private readonly abort = new AbortController();
  private readonly now: () => number;

  constructor(private readonly options: Options) {
    this.now = options.now ?? Date.now;
    this.apply(options.settings.modelPriceCatalog());
  }

  start(): void {
    if (this.timer || this.disposed) return;
    void this.refreshIfStale();
    this.timer = setInterval(() => void this.refreshIfStale(), CHECK_MS);
    this.timer.unref?.();
  }

  dispose(): void {
    this.disposed = true;
    this.abort.abort();
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  refreshIfStale(): Promise<void> {
    const { refreshedAt } = this.options.settings.modelPriceCatalog();
    const age = refreshedAt ? this.now() - Date.parse(refreshedAt) : Number.POSITIVE_INFINITY;
    if (age >= 0 && age < REFRESH_MS) return Promise.resolve();
    return this.refresh();
  }

  refresh(): Promise<void> {
    this.pending ??= this.fetchPrices().finally(() => { this.pending = null; });
    return this.pending;
  }

  private async fetchPrices(): Promise<void> {
    const previous = this.options.settings.modelPriceCatalog();
    try {
      const response = await (this.options.fetch ?? fetch)(MODEL_PRICES_URL, { signal: AbortSignal.any([this.abort.signal, AbortSignal.timeout(TIMEOUT_MS)]) });
      if (!response.ok) throw new Error(`The price list returned HTTP ${response.status}`);
      if (Number(response.headers.get('content-length') ?? 0) > MAX_BYTES) throw new Error('The price list is too large');
      const text = await response.text();
      if (text.length > MAX_BYTES) throw new Error('The price list is too large');
      const prices = parseLiteLlmPrices(JSON.parse(text));
      if (!Object.keys(prices).length) throw new Error('The price list has no Anthropic, OpenAI or Gemini models');
      if (this.disposed) return;
      this.apply(this.options.settings.updateModelPriceCatalog({ source: MODEL_PRICES_URL, refreshedAt: new Date(this.now()).toISOString(), error: null, prices }));
      this.options.debugLog?.write('usage', 'model-prices.refreshed', { models: Object.keys(prices).length });
    } catch (error) {
      if (this.disposed) return;
      const message = error instanceof Error ? error.message : String(error);
      // The previous prices stay in use.
      this.options.settings.updateModelPriceCatalog({ ...previous, error: message });
      this.options.debugLog?.write('usage', 'model-prices.failed', { message });
    }
  }

  private apply(catalog: ModelPriceCatalog): void {
    setModelPrices(catalog.prices, catalog.refreshedAt ?? '');
  }
}
