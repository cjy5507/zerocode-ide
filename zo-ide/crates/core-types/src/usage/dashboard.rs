//! What a model's token counters cost, by the public price table.

use model_prices::RequestTokens;

use super::{TokenUsage, UsageCostEstimate};

/// Estimate one request, including any hour-long cache writes it reported.
#[must_use]
pub fn estimate_request_cost(model: &str, usage: TokenUsage, cache_write_1h: u64) -> Option<UsageCostEstimate> {
    let tokens = RequestTokens {
        input: u64::from(usage.input_tokens),
        output: u64::from(usage.output_tokens),
        cache_read: u64::from(usage.cache_read_input_tokens),
        cache_write: u64::from(usage.cache_creation_input_tokens),
        cache_write_1h,
    };
    model_prices::request_cost(model, model_prices::today(), tokens)
}
