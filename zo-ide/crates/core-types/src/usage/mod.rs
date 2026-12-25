//! Token-usage accounting for the runtime and CLI ledger.
//!
//! [`TokenUsage`] is the central value object (the provider's token counters
//! of one request or a running total). Focused siblings own the rest:
//! `dashboard` (what a request cost), `pricing` (the [`UsageCostEstimate`] type
//! and dollar formatting), `rate_limit` (the unified 5h/7d windows), and `tracker`
//! (session-level aggregation). Re-exports keep `core_types::usage::*` and the
//! `core_types::*` re-exports unchanged.

mod dashboard;
mod pricing;
mod rate_limit;
mod tracker;

pub use dashboard::estimate_request_cost;
pub use pricing::{UsageCostEstimate, format_usd};
pub use rate_limit::{RateLimitSnapshot, RateLimitWindow, RateLimitWindowKind};
pub use tracker::UsageTracker;

/// Anthropic's verbatim `usage.output_tokens_details` breakdown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OutputTokensDetails {
    pub thinking_tokens: u32,
}

/// Token counters accumulated for a conversation turn or session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_creation_input_tokens: u32,
    pub cache_read_input_tokens: u32,
    pub output_tokens_details: Option<OutputTokensDetails>,
}

impl TokenUsage {
    #[must_use]
    pub fn total_tokens(self) -> u32 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_creation_input_tokens)
            .saturating_add(self.cache_read_input_tokens)
    }

    #[must_use]
    pub fn total_tokens_u64(self) -> u64 {
        u64::from(self.input_tokens)
            .saturating_add(u64::from(self.output_tokens))
            .saturating_add(u64::from(self.cache_creation_input_tokens))
            .saturating_add(u64::from(self.cache_read_input_tokens))
    }

    /// Tokens that actually occupied the model's context window on the
    /// request side of a turn: the prompt the model read (`input`) plus
    /// everything served from or written to the prompt cache. Output
    /// tokens are deliberately excluded — they are the model's *response*,
    /// not context the next request must carry.
    ///
    /// This is the honest "ctx used" figure for the live ledger: unlike
    /// `total_tokens` it never double-counts generation, and unlike a
    /// chars/4 transcript estimate it is the provider's own count.
    #[must_use]
    pub fn context_tokens(self) -> u32 {
        self.input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens)
    }
}

#[cfg(test)]
mod tests;
