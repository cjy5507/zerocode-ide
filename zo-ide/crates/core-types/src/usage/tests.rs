use super::{RateLimitSnapshot, RateLimitWindow, TokenUsage, UsageTracker};

#[test]
fn rate_limit_window_used_percent_rounds_and_clamps() {
    assert_eq!(
        RateLimitWindow {
            utilization: 0.684,
            resets_at_unix: None,
        }
        .used_percent(),
        68
    );
    assert_eq!(
        RateLimitWindow {
            utilization: 1.5,
            resets_at_unix: None,
        }
        .used_percent(),
        100
    );
    assert_eq!(
        RateLimitWindow {
            utilization: -0.1,
            resets_at_unix: None,
        }
        .used_percent(),
        0
    );
}

#[test]
fn rate_limit_snapshot_has_data() {
    assert!(!RateLimitSnapshot::default().has_data());
    let snap = RateLimitSnapshot {
        five_hour: Some(RateLimitWindow {
            utilization: 0.1,
            resets_at_unix: None,
        }),
        ..Default::default()
    };
    assert!(snap.has_data());
}
use crate::session::{ContentBlock, ConversationMessage, MessageRole, Session};

#[test]
fn tracks_true_cumulative_usage() {
    let mut tracker = UsageTracker::new();
    tracker.record(TokenUsage {
        input_tokens: 10,
        output_tokens: 4,
        cache_creation_input_tokens: 2,
        cache_read_input_tokens: 1,
        output_tokens_details: None,
    });
    tracker.record(TokenUsage {
        input_tokens: 20,
        output_tokens: 6,
        cache_creation_input_tokens: 3,
        cache_read_input_tokens: 2,
        output_tokens_details: None,
    });

    assert_eq!(tracker.turns(), 2);
    assert_eq!(tracker.current_turn_usage().input_tokens, 20);
    assert_eq!(tracker.current_turn_usage().output_tokens, 6);
    assert_eq!(tracker.cumulative_usage().output_tokens, 10);
    assert_eq!(tracker.cumulative_usage().input_tokens, 30);
    assert_eq!(tracker.cumulative_usage().total_tokens(), 48);
}

#[test]
fn cumulative_usage_saturates_instead_of_overflowing() {
    // Regression: a long/imported session can push a `u32` cumulative counter
    // past its max. Plain `+=` panics in debug and wraps in release, corrupting
    // `/cost`. Recording near-max usage twice must clamp at `u32::MAX`, not wrap
    // or panic. Every accumulated field is exercised, including
    // `cache_read_input_tokens` (guards against it regressing to plain `+=`).
    let mut tracker = UsageTracker::new();
    let near_max = TokenUsage {
        input_tokens: u32::MAX - 1,
        output_tokens: u32::MAX - 1,
        cache_creation_input_tokens: u32::MAX - 1,
        cache_read_input_tokens: u32::MAX - 1,
        output_tokens_details: None,
    };
    tracker.record(near_max);
    tracker.record(near_max);

    let cumulative = tracker.cumulative_usage();
    assert_eq!(cumulative.input_tokens, u32::MAX);
    assert_eq!(cumulative.output_tokens, u32::MAX);
    assert_eq!(cumulative.cache_creation_input_tokens, u32::MAX);
    assert_eq!(cumulative.cache_read_input_tokens, u32::MAX);
    // new-input accumulator (input minus cache-read) also saturates; here
    // input == cache_read so each turn contributes 0, and the running total
    // stays 0 without underflowing.
    assert_eq!(tracker.cumulative_new_input_tokens(), 0);
    assert_eq!(tracker.turns(), 2);
}

#[test]
fn total_tokens_saturates_and_u64_preserves_large_totals() {
    let usage = TokenUsage {
        input_tokens: u32::MAX,
        output_tokens: 1,
        cache_creation_input_tokens: 2,
        cache_read_input_tokens: 3,
        output_tokens_details: None,
    };
    assert_eq!(usage.total_tokens(), u32::MAX);
    assert_eq!(usage.total_tokens_u64(), u64::from(u32::MAX) + 6);
}

#[test]
fn context_tokens_are_the_requests_side_without_the_output() {
    let usage = TokenUsage {
        input_tokens: 20,
        output_tokens: 8,
        cache_creation_input_tokens: 3,
        cache_read_input_tokens: 1,
        output_tokens_details: None,
    };
    assert_eq!(usage.context_tokens(), 24);
    assert_eq!(usage.total_tokens(), 32);
}

// ---- cumulative_new_input_tokens (Task 2) --------------------------------

#[test]
fn tracks_new_input_tokens_excluding_cache_reads() {
    let mut tracker = UsageTracker::new();
    // Turn 1: 100 input, 10 from cache — new = 90
    tracker.record(TokenUsage {
        input_tokens: 100,
        output_tokens: 5,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 10,
        output_tokens_details: None,
    });
    // Turn 2: 200 input, 50 from cache — new = 150
    tracker.record(TokenUsage {
        input_tokens: 200,
        output_tokens: 8,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 50,
        output_tokens_details: None,
    });

    assert_eq!(tracker.cumulative_new_input_tokens(), 240);
}

#[test]
fn new_input_tokens_saturates_when_cache_exceeds_input() {
    let mut tracker = UsageTracker::new();
    // Pathological: cache_read > input_tokens — result must not underflow.
    tracker.record(TokenUsage {
        input_tokens: 5,
        output_tokens: 1,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 100,
        output_tokens_details: None,
    });
    assert_eq!(tracker.cumulative_new_input_tokens(), 0);
}

#[test]
fn new_input_summary_line_format() {
    let mut tracker = UsageTracker::new();
    tracker.record(TokenUsage {
        input_tokens: 50,
        output_tokens: 10,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 0,
        output_tokens_details: None,
    });
    let line = tracker.new_input_summary_line();
    assert!(
        line.contains("new_input_tokens_cumulative=50"),
        "unexpected line: {line}"
    );
}

#[test]
fn reconstructs_usage_from_session_messages() {
    let mut session = Session::new();
    session.messages = std::sync::Arc::new(vec![ConversationMessage {
        role: MessageRole::Assistant,
        blocks: vec![ContentBlock::Text {
            text: "done".to_string(),
        }],
        usage: Some(TokenUsage {
            input_tokens: 5,
            output_tokens: 2,
            cache_creation_input_tokens: 1,
            cache_read_input_tokens: 0,
            output_tokens_details: None,
        }),
        thought_signature: None,
        reasoning_replay: None,
            model: None,
            updated_at_ms: None,
            decline: None,
            origin: None,
    }]);

    let tracker = UsageTracker::from_session(&session);
    assert_eq!(tracker.turns(), 1);
    assert_eq!(tracker.cumulative_usage().total_tokens(), 8);
}
