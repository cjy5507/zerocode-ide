//! The cost estimate type and dollar formatting for the usage ledger.

pub use model_prices::Cost as UsageCostEstimate;

#[must_use]
/// Formats a dollar-denominated value for CLI display.
pub fn format_usd(amount: f64) -> String {
    format!("${amount:.4}")
}
