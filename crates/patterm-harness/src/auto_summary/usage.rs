//! Token accounting carried beside one summary result. Patterm keeps only
//! the numbers, never the provider's output or diagnostics.

use serde_json::Value;

use patterm_protocol::auto_summaries::SummaryProvider;

/// One provider model's reported usage for a summary call.
#[derive(Clone, Debug, PartialEq)]
pub struct SummaryUsage {
    pub model: String,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub cache_write_1h_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub reported_cost: Option<f64>,
}

pub(super) fn usage(provider: SummaryProvider, model: &str, output: &str) -> Vec<SummaryUsage> {
    match provider {
        SummaryProvider::Claude => claude(model, output),
        SummaryProvider::Codex => codex(model, output),
        SummaryProvider::Opencode => Vec::new(),
    }
}

fn claude(model: &str, output: &str) -> Vec<SummaryUsage> {
    let Ok(envelope) = serde_json::from_str::<Value>(output) else {
        return Vec::new();
    };
    let usage = envelope.get("usage");
    let mut rows = Vec::new();
    if let Some(models) = envelope.get("modelUsage").and_then(Value::as_object) {
        for (name, raw) in models {
            let cost = raw.get("costUSD").and_then(Value::as_f64);
            push(
                &mut rows,
                Some(name),
                count(raw.get("inputTokens")),
                count(raw.get("cacheReadInputTokens")),
                count(raw.get("cacheCreationInputTokens")),
                if models.len() == 1 {
                    count(usage.and_then(|usage| {
                        usage.pointer("/cache_creation/ephemeral_1h_input_tokens")
                    }))
                } else {
                    0
                },
                count(raw.get("outputTokens")),
                if models.len() == 1 {
                    count(
                        usage.and_then(|usage| {
                            usage.pointer("/output_tokens_details/thinking_tokens")
                        }),
                    )
                } else {
                    0
                },
                cost,
            );
        }
        return rows;
    }
    push(
        &mut rows,
        Some(model),
        count(usage.and_then(|usage| usage.get("input_tokens"))),
        count(usage.and_then(|usage| usage.get("cache_read_input_tokens"))),
        count(usage.and_then(|usage| usage.get("cache_creation_input_tokens"))),
        count(usage.and_then(|usage| usage.pointer("/cache_creation/ephemeral_1h_input_tokens"))),
        count(usage.and_then(|usage| usage.get("output_tokens"))),
        count(usage.and_then(|usage| usage.pointer("/output_tokens_details/thinking_tokens"))),
        envelope.get("total_cost_usd").and_then(Value::as_f64),
    );
    rows
}

fn codex(model: &str, output: &str) -> Vec<SummaryUsage> {
    let mut rows = Vec::new();
    for line in output.trim().split('\n') {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) != Some("turn.completed") {
            continue;
        }
        let usage = event.get("usage");
        let read = count(usage.and_then(|usage| usage.get("cached_input_tokens")));
        let write = count(usage.and_then(|usage| usage.get("cache_write_input_tokens")));
        let input =
            (count(usage.and_then(|usage| usage.get("input_tokens"))) - read - write).max(0);
        push(
            &mut rows,
            Some(model),
            input,
            read,
            write,
            0,
            count(usage.and_then(|usage| usage.get("output_tokens"))),
            count(usage.and_then(|usage| usage.get("reasoning_output_tokens"))),
            None,
        );
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn push(
    rows: &mut Vec<SummaryUsage>,
    model: Option<&str>,
    input: i64,
    read: i64,
    write: i64,
    hour: i64,
    output: i64,
    reasoning: i64,
    cost: Option<f64>,
) {
    if [input, read, write, hour, output, reasoning]
        .iter()
        .all(|count| *count <= 0)
    {
        return;
    }
    rows.push(SummaryUsage {
        model: model.unwrap_or_default().to_owned(),
        input_tokens: input,
        cache_read_tokens: read,
        cache_write_tokens: write,
        cache_write_1h_tokens: hour,
        output_tokens: output,
        reasoning_tokens: reasoning,
        reported_cost: cost.filter(|cost| cost.is_finite() && *cost >= 0.0),
    });
}

fn count(value: Option<&Value>) -> i64 {
    value
        .and_then(Value::as_u64)
        .and_then(|count| i64::try_from(count).ok())
        .unwrap_or(0)
}
