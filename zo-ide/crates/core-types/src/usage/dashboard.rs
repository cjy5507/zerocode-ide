//! What a model's token counters cost, by the public price table.

use model_prices::RequestTokens;

use super::{TokenUsage, UsageCostEstimate};

fn request_tokens(usage: TokenUsage) -> RequestTokens {
    RequestTokens {
        input: u64::from(usage.input_tokens),
        output: u64::from(usage.output_tokens),
        cache_read: u64::from(usage.cache_read_input_tokens),
        cache_write: u64::from(usage.cache_creation_input_tokens),
        ..RequestTokens::default()
    }
}

/// Estimate cumulative usage when the counters identify a single rate.
#[must_use]
pub fn estimate_usage_cost(model: &str, usage: TokenUsage) -> Option<UsageCostEstimate> {
    model_prices::aggregate_cost(model, model_prices::today(), request_tokens(usage))
}

/// Estimate one request, including any hour-long cache writes it reported.
#[must_use]
pub fn estimate_request_cost(model: &str, usage: TokenUsage, cache_write_1h: u64) -> Option<UsageCostEstimate> {
    let tokens = RequestTokens {
        cache_write_1h,
        ..request_tokens(usage)
    };
    model_prices::request_cost(model, model_prices::today(), tokens)
}
