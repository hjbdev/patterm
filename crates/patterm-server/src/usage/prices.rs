//! Pay-as-you-go API prices in USD per million tokens, so subscription usage
//! can be shown as what it would have cost. Patterm keeps no prices of its
//! own: they come from LiteLLM's public price list, using its first-party
//! Anthropic, OpenAI and Gemini entries. Long-context and priority-tier
//! surcharges are not modelled, and neither are fast tiers, which use
//! subscription quota faster.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use jiff::Timestamp;
use patterm_protocol::changes::ChangeTopic;
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::error::AppResult;
use crate::outbound_http::OutboundHttp;
use crate::settings::{self, Setting};

/// LiteLLM's public list of model prices. Fetching it sends nothing about
/// the user: it is a plain GET of a public file.
pub const MODEL_PRICES_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const REFRESH: Duration = Duration::from_secs(24 * 60 * 60);
/// Hourly checks retry a failed fetch without waiting a day.
const CHECK: Duration = Duration::from_secs(60 * 60);
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// Five-minute cache writes; one-hour writes cost `cache_write_1h`.
    pub cache_write: f64,
    pub cache_write_1h: f64,
}

pub type ModelPriceTable = BTreeMap<String, ModelPrice>;

/// The prices last fetched, saved so they survive restarts and offline
/// starts. Until the first fetch succeeds no model has a price.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelPriceCatalog {
    pub source: Option<String>,
    pub refreshed_at: Option<String>,
    pub error: Option<String>,
    pub prices: ModelPriceTable,
}

impl Setting for ModelPriceCatalog {
    const KEY: &'static str = "model_prices.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

/// The tokens a price applies to.
#[derive(Clone, Copy, Debug, Default)]
pub struct PricedTokens {
    pub input: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub cache_write_1h: i64,
    pub output: i64,
}

struct Prices {
    table: ModelPriceTable,
    /// Changes with the prices, so figures computed from older ones can be
    /// told apart.
    version: String,
}

static PRICES: LazyLock<RwLock<Arc<Prices>>> = LazyLock::new(|| {
    RwLock::new(Arc::new(Prices {
        table: ModelPriceTable::new(),
        version: String::new(),
    }))
});

fn current() -> Arc<Prices> {
    PRICES.read().map_or_else(
        |poisoned| poisoned.into_inner().clone(),
        |prices| prices.clone(),
    )
}

/// Replaces the prices every lookup uses.
pub fn apply(catalog: &ModelPriceCatalog) {
    let prices = Arc::new(Prices {
        table: catalog.prices.clone(),
        version: catalog.refreshed_at.clone().unwrap_or_default(),
    });
    match PRICES.write() {
        Ok(mut slot) => *slot = prices,
        Err(poisoned) => *poisoned.into_inner() = prices,
    }
}

pub fn version() -> String {
    current().version.clone()
}

/// Codex's automatic approval reviews have not counted towards ChatGPT plan
/// limits since 6 October 2026, and have no API price.
const FREE_MODELS: &[&str] = &["codex-auto-review"];

/// Dated snapshots, such as claude-haiku-4-5-20251001, share their alias's
/// price, as do speed tiers (gpt-6.1-terra-fast) and Antigravity's effort
/// levels (gemini-4-neon-high).
pub fn model_price(model: Option<&str>) -> Option<ModelPrice> {
    let model = model.filter(|model| !model.is_empty())?;
    if is_free_model(Some(model)) {
        return Some(ModelPrice::default());
    }
    let prices = current();
    prices
        .table
        .get(model)
        .or_else(|| prices.table.get(&base_model(model)))
        .copied()
}

pub fn base_model(model: &str) -> String {
    let mut base = model;
    if let Some((stem, date)) = base.rsplit_once('-')
        && date.len() == 8
        && date.bytes().all(|byte| byte.is_ascii_digit())
    {
        base = stem;
    }
    for suffixes in [
        &["ultrafast", "fast"][..],
        &["minimal", "low", "medium", "high", "xhigh"][..],
    ] {
        if let Some((stem, suffix)) = base.rsplit_once('-')
            && suffixes.contains(&suffix)
        {
            base = stem;
        }
    }
    base.to_owned()
}

pub fn is_free_model(model: Option<&str>) -> bool {
    model.is_some_and(|model| FREE_MODELS.contains(&base_model(model).as_str()))
}

pub fn api_cost(price: &ModelPrice, tokens: &PricedTokens) -> f64 {
    let five_minute_writes = (tokens.cache_write - tokens.cache_write_1h).max(0);
    (tokens.input as f64 * price.input
        + tokens.output as f64 * price.output
        + tokens.cache_read as f64 * price.cache_read
        + five_minute_writes as f64 * price.cache_write
        + tokens.cache_write_1h as f64 * price.cache_write_1h)
        / 1_000_000.0
}

/// The first-party providers in LiteLLM's list. Their keys are bare model
/// IDs, except Gemini's, which carry a `gemini/` prefix.
const FIRST_PARTY: &[&str] = &["anthropic", "openai", "gemini"];
const CHAT_MODES: &[&str] = &["chat", "responses"];

#[derive(Deserialize)]
struct LiteLlmEntry {
    litellm_provider: String,
    mode: Option<String>,
    input_cost_per_token: Option<f64>,
    output_cost_per_token: Option<f64>,
    cache_read_input_token_cost: Option<f64>,
    cache_creation_input_token_cost: Option<f64>,
    cache_creation_input_token_cost_above_1hr: Option<f64>,
}

/// Reads LiteLLM's `model_prices_and_context_window.json` into per-million
/// prices. Where it lists no cache price, cache tokens cost the input price.
pub fn parse_litellm_prices(raw: &serde_json::Value) -> Result<ModelPriceTable, String> {
    let entries = raw
        .as_object()
        .ok_or_else(|| "The price list is not an object".to_owned())?;
    let mut table = ModelPriceTable::new();
    for (key, value) in entries {
        let Ok(entry) = LiteLlmEntry::deserialize(value) else {
            continue;
        };
        if !FIRST_PARTY.contains(&entry.litellm_provider.as_str())
            || entry
                .mode
                .as_deref()
                .is_some_and(|mode| !mode.is_empty() && !CHAT_MODES.contains(&mode))
        {
            continue;
        }
        let model = if entry.litellm_provider == "gemini" {
            key.strip_prefix("gemini/").unwrap_or(key)
        } else {
            key
        };
        // An entry with any price that is not a finite, non-negative number
        // is left out whole.
        let costs = [
            entry.input_cost_per_token,
            entry.output_cost_per_token,
            entry.cache_read_input_token_cost,
            entry.cache_creation_input_token_cost,
            entry.cache_creation_input_token_cost_above_1hr,
        ];
        if costs
            .iter()
            .flatten()
            .any(|cost| !cost.is_finite() || *cost < 0.0)
        {
            continue;
        }
        let (Some(input), Some(output)) = (entry.input_cost_per_token, entry.output_cost_per_token)
        else {
            continue;
        };
        if model.contains('/') {
            continue;
        }
        let cache_write = entry.cache_creation_input_token_cost.unwrap_or(input);
        table.insert(
            model.to_owned(),
            ModelPrice {
                input: per_million(input),
                output: per_million(output),
                cache_read: per_million(entry.cache_read_input_token_cost.unwrap_or(input)),
                cache_write: per_million(cache_write),
                cache_write_1h: per_million(
                    entry
                        .cache_creation_input_token_cost_above_1hr
                        .unwrap_or(cache_write),
                ),
            },
        );
    }
    Ok(table)
}

/// Rounded to a billionth of a dollar, which drops floating-point noise such
/// as 0.2e-6 becoming 0.19999999999999998.
fn per_million(per_token: f64) -> f64 {
    (per_token * 1e15).round() / 1e9
}

/// Loads the saved prices, then keeps them current from LiteLLM's list:
/// daily, with hourly retries after a failure. A failed fetch keeps the
/// previous prices and records the error.
pub async fn run(app: &App) {
    match settings::read::<ModelPriceCatalog>(&app.db).await {
        Ok(catalog) => apply(&catalog),
        Err(error) => tracing::warn!(%error, "saved model prices could not be read"),
    }
    loop {
        if let Err(error) = refresh_if_stale(app).await {
            tracing::warn!(%error, "model prices could not be saved");
        }
        tokio::time::sleep(CHECK).await;
    }
}

async fn refresh_if_stale(app: &App) -> AppResult<()> {
    let previous = settings::read::<ModelPriceCatalog>(&app.db).await?;
    let age = previous
        .refreshed_at
        .as_deref()
        .and_then(|at| at.parse::<Timestamp>().ok())
        .and_then(|at| Duration::try_from(Timestamp::now().duration_since(at)).ok());
    if age.is_some_and(|age| age < REFRESH) {
        return Ok(());
    }
    let catalog = match fetch(&app.http).await {
        Ok(prices) => {
            tracing::debug!(models = prices.len(), "model prices refreshed");
            ModelPriceCatalog {
                source: Some(MODEL_PRICES_URL.to_owned()),
                refreshed_at: Some(crate::time::now_iso()),
                error: None,
                prices,
            }
        }
        Err(message) => {
            tracing::debug!(%message, "model prices could not be fetched");
            ModelPriceCatalog {
                error: Some(message),
                ..previous
            }
        }
    };
    apply(&settings::update(app, catalog).await?);
    Ok(())
}

async fn fetch(http: &OutboundHttp) -> Result<ModelPriceTable, String> {
    let response = http
        .get(MODEL_PRICES_URL)
        .total_timeout(Duration::from_secs(60))
        .stream()
        .await
        .map_err(|error| error.to_string())?;
    if !response.successful() {
        return Err(format!(
            "The price list returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let too_large = || "The price list is too large".to_owned();
    if response
        .header("content-length")
        .and_then(|length| length.parse::<usize>().ok())
        .is_some_and(|length| length > MAX_BYTES)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    let mut chunks = response.chunks();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| error.to_string())?;
        if body.len() + chunk.len() > MAX_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    let raw: serde_json::Value =
        serde_json::from_slice(&body).map_err(|error| error.to_string())?;
    let prices = parse_litellm_prices(&raw)?;
    if prices.is_empty() {
        return Err("The price list has no Anthropic, OpenAI or Gemini models".to_owned());
    }
    Ok(prices)
}
