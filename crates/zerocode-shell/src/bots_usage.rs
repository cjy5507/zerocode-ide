//! Offline token and estimated USD cost rollup per Bot and room.
//!
//! Reads `bots/channels/<channel_id>.jsonl`, normalizes provider-specific cached
//! input token counts with `uncached_input_tokens`, and prices known models via
//! `model_prices::request_cost`. Never fakes `$0.00` for unpriced turns: when
//! `priced_turns == 0`, `estimated_cost_usd` remains `None`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::UNIX_EPOCH;

use zerocode_core::bots::model::validate_bot_id;
use zerocode_core::bots::{
    BotProvider, BotUsageRollupRow, ChannelMessage, ChannelMessageKind, ChannelUsageRollup,
    uncached_input_tokens,
};

use crate::bots_runtime::BotsRuntime;
use crate::bots_store::{channel_path, load_registry};

pub(crate) fn compute_channel_usage_rollup(
    config_root: &Path,
    runtime: &BotsRuntime,
    channel_id: &str,
) -> Result<ChannelUsageRollup, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let path = channel_path(config_root, channel_id)?;
    let meta = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ChannelUsageRollup {
                channel_id: channel_id.to_string(),
                ..ChannelUsageRollup::default()
            });
        }
        Err(err) => return Err(format!("failed inspecting {}: {err}", path.display())),
    };
    let file_len = meta.len();
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |dur| dur.as_nanos());
    let cache_key = (channel_id.to_string(), file_len, modified_ns);
    if let Some(cached) = runtime.cached_usage_rollup(&cache_key) {
        return Ok(cached);
    }

    let providers_by_bot: HashMap<String, BotProvider> = load_registry(config_root)
        .unwrap_or_default()
        .bots
        .into_iter()
        .map(|bot| (bot.id, bot.binding.provider))
        .collect();
    let rollup = rollup_channel_jsonl(&path, channel_id, &providers_by_bot)?;
    runtime.cache_usage_rollup(cache_key, rollup.clone());
    Ok(rollup)
}

fn rollup_channel_jsonl(
    path: &Path,
    channel_id: &str,
    providers_by_bot: &HashMap<String, BotProvider>,
) -> Result<ChannelUsageRollup, String> {
    let file =
        File::open(path).map_err(|err| format!("failed opening {}: {err}", path.display()))?;
    let reader = BufReader::new(file);

    let mut rows: HashMap<String, BotUsageRollupRow> = HashMap::new();
    let mut total_input_tokens = 0_u64;
    let mut total_output_tokens = 0_u64;
    let mut total_cached_tokens = 0_u64;
    let mut total_turns = 0_usize;
    let mut warm_turns = 0_usize;
    let mut priced_turns = 0_usize;
    let mut unpriced_turns = 0_usize;
    let mut total_cost_usd: Option<f64> = None;

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<ChannelMessage>(trimmed) else {
            continue;
        };
        // A turn with no answer reported no tokens: its line keeps what it did,
        // which is no usage.
        let answered = !matches!(
            msg.kind,
            ChannelMessageKind::TurnFailed | ChannelMessageKind::TurnStopped
        );
        let Some(metrics) = msg.metrics.filter(|_| answered) else {
            continue;
        };

        let raw_in = metrics.input_tokens.unwrap_or(0);
        let out = metrics.output_tokens.unwrap_or(0);
        let cached = metrics.cached_tokens.unwrap_or(0);
        let has_usage = metrics.input_tokens.is_some()
            || metrics.output_tokens.is_some()
            || metrics.cached_tokens.is_some();

        let provider = providers_by_bot.get(&msg.sender_id).copied();
        let uncached_in = uncached_input_tokens(provider, &metrics.model, raw_in, cached);
        let day = if msg.created_at_ms > 0 {
            model_prices::day_at_millis(msg.created_at_ms)
        } else {
            model_prices::today()
        };
        let turn_cost = if has_usage && !metrics.model.trim().is_empty() {
            model_prices::request_cost(
                &metrics.model,
                day,
                model_prices::RequestTokens {
                    input: uncached_in,
                    output: out,
                    cache_read: cached,
                    cache_write: 0,
                    cache_write_1h: 0,
                },
            )
            .map(model_prices::Cost::total_cost_usd)
        } else {
            None
        };

        let row = rows
            .entry(msg.sender_id.clone())
            .or_insert_with(|| BotUsageRollupRow {
                bot_id: msg.sender_id,
                ..BotUsageRollupRow::default()
            });
        row.input_tokens = row.input_tokens.saturating_add(raw_in);
        row.output_tokens = row.output_tokens.saturating_add(out);
        row.cached_tokens = row.cached_tokens.saturating_add(cached);
        row.turns = row.turns.saturating_add(1);
        if metrics.warm {
            row.warm_turns = row.warm_turns.saturating_add(1);
            warm_turns = warm_turns.saturating_add(1);
        }

        total_input_tokens = total_input_tokens.saturating_add(raw_in);
        total_output_tokens = total_output_tokens.saturating_add(out);
        total_cached_tokens = total_cached_tokens.saturating_add(cached);
        total_turns = total_turns.saturating_add(1);

        match turn_cost {
            Some(usd) => {
                row.priced_turns = row.priced_turns.saturating_add(1);
                row.estimated_cost_usd = Some(row.estimated_cost_usd.unwrap_or(0.0) + usd);
                priced_turns = priced_turns.saturating_add(1);
                total_cost_usd = Some(total_cost_usd.unwrap_or(0.0) + usd);
            }
            None => {
                row.unpriced_turns = row.unpriced_turns.saturating_add(1);
                unpriced_turns = unpriced_turns.saturating_add(1);
            }
        }
    }

    let mut by_bot: Vec<BotUsageRollupRow> = rows.into_values().collect();
    by_bot.sort_by(|a, b| a.bot_id.cmp(&b.bot_id));

    Ok(ChannelUsageRollup {
        channel_id: channel_id.to_string(),
        total_input_tokens,
        total_output_tokens,
        total_cached_tokens,
        total_turns,
        warm_turns,
        priced_turns,
        unpriced_turns,
        estimated_cost_usd: total_cost_usd,
        by_bot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots_store::{append_channel_message, save_registry};
    use zerocode_core::bots::{
        BotAppearance, BotCustomEndpoint, BotMood, BotRegistry, BotRuntimeBinding, BotSpec,
        BotTurnMetrics, BotTurnWork,
    };

    fn test_bot(id: &str, provider: BotProvider, model: &str) -> BotSpec {
        let custom_endpoint = (provider == BotProvider::ZoEndpoint).then(|| BotCustomEndpoint {
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            model_id: model.to_string(),
        });
        BotSpec {
            id: id.to_string(),
            name: id.to_string(),
            summary: "Usage rollup test bot".to_string(),
            appearance: BotAppearance {
                shape: "bloub".to_string(),
                palette: "emerald".to_string(),
                mood: BotMood::Idle,
            },
            binding: BotRuntimeBinding {
                provider,
                account_id: None,
                model: model.to_string(),
                effort: None,
                acp_agent_id: None,
                backup_account_ids: Vec::new(),
                yolo: false,
            },
            workspace_path: None,
            custom_endpoint,
            created_at_ms: 1_795_392_000_000,
            updated_at_ms: 1_795_392_000_000,
        }
    }

    #[test]
    fn missing_channel_returns_empty_unpriced_rollup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = BotsRuntime::default();
        let rollup = compute_channel_usage_rollup(dir.path(), &runtime, "ch-main")
            .expect("missing channel returns empty");
        assert_eq!(rollup.channel_id, "ch-main");
        assert_eq!(rollup.total_turns, 0);
        assert_eq!(rollup.estimated_cost_usd, None);
        assert!(rollup.by_bot.is_empty());
    }

    #[test]
    fn unpriced_custom_endpoint_keeps_estimated_cost_none_never_zero() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = BotsRuntime::default();
        let mut reg = BotRegistry::default();
        reg.add_bot(test_bot(
            "bot-local",
            BotProvider::ZoEndpoint,
            "local-custom-qwen",
        ))
        .expect("add endpoint bot");
        save_registry(dir.path(), &reg).expect("save registry");

        append_channel_message(
            dir.path(),
            &ChannelMessage {
                seq: 1,
                channel_id: "ch-main".to_string(),
                sender_id: "bot-local".to_string(),
                kind: ChannelMessageKind::Bot,
                text: "done".to_string(),
                reply_to_seq: None,
                created_at_ms: 1_795_392_000_000,
                metrics: Some(BotTurnMetrics {
                    duration_ms: 250,
                    model: "local-custom-qwen".to_string(),
                    warm: false,
                    input_tokens: Some(4_000),
                    output_tokens: Some(500),
                    cached_tokens: Some(1_000),
                    work: None,
                }),
                attachments: None,
            },
        )
        .expect("append message");

        let rollup =
            compute_channel_usage_rollup(dir.path(), &runtime, "ch-main").expect("compute rollup");
        assert_eq!(rollup.total_turns, 1);
        assert_eq!(rollup.priced_turns, 0);
        assert_eq!(rollup.unpriced_turns, 1);
        assert_eq!(
            rollup.estimated_cost_usd, None,
            "unpriced models must stay None, never fake $0.00"
        );
        assert_eq!(rollup.by_bot.len(), 1);
        assert_eq!(rollup.by_bot[0].estimated_cost_usd, None);
        assert_eq!(rollup.by_bot[0].unpriced_turns, 1);

        // A turn that failed keeps what it did beside its reason: no usage.
        append_channel_message(
            dir.path(),
            &ChannelMessage {
                seq: 2,
                channel_id: "ch-main".to_string(),
                sender_id: "bot-local".to_string(),
                kind: ChannelMessageKind::TurnFailed,
                text: "run".to_string(),
                reply_to_seq: Some(1),
                created_at_ms: 1_795_392_000_001,
                metrics: Some(BotTurnMetrics {
                    work: Some(BotTurnWork::default()),
                    ..BotTurnMetrics::default()
                }),
                attachments: None,
            },
        )
        .expect("append the failure");
        let after = compute_channel_usage_rollup(dir.path(), &runtime, "ch-main")
            .expect("compute rollup again");
        assert_eq!((after.total_turns, after.unpriced_turns), (1, 1));
    }

    #[test]
    fn normalizes_claude_vs_codex_cached_tokens_and_caches_by_file_stat() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = BotsRuntime::default();
        let mut reg = BotRegistry::default();
        reg.add_bot(test_bot(
            "bot-claude",
            BotProvider::Claude,
            "claude-sonnet-4-6",
        ))
        .expect("claude");
        reg.add_bot(test_bot("bot-codex", BotProvider::Codex, "gpt-5.4"))
            .expect("codex");
        save_registry(dir.path(), &reg).expect("save registry");

        let created_ms = 1_795_392_000_000_i64; // 2026-11-23 UTC
        append_channel_message(
            dir.path(),
            &ChannelMessage {
                seq: 1,
                channel_id: "ch-main".to_string(),
                sender_id: "bot-claude".to_string(),
                kind: ChannelMessageKind::Bot,
                text: "claude reply".to_string(),
                reply_to_seq: None,
                created_at_ms: created_ms,
                metrics: Some(BotTurnMetrics {
                    duration_ms: 400,
                    model: "claude-sonnet-4-6".to_string(),
                    warm: false,
                    input_tokens: Some(1_000),
                    output_tokens: Some(200),
                    cached_tokens: Some(800),
                    work: None,
                }),
                attachments: None,
            },
        )
        .expect("append claude");

        append_channel_message(
            dir.path(),
            &ChannelMessage {
                seq: 2,
                channel_id: "ch-main".to_string(),
                sender_id: "bot-codex".to_string(),
                kind: ChannelMessageKind::Bot,
                text: "codex reply".to_string(),
                reply_to_seq: None,
                created_at_ms: created_ms,
                metrics: Some(BotTurnMetrics {
                    duration_ms: 150,
                    model: "gpt-5.4".to_string(),
                    warm: true,
                    input_tokens: Some(1_000),
                    output_tokens: Some(200),
                    cached_tokens: Some(800),
                    work: None,
                }),
                attachments: None,
            },
        )
        .expect("append codex");

        let rollup =
            compute_channel_usage_rollup(dir.path(), &runtime, "ch-main").expect("compute rollup");
        assert_eq!(rollup.total_turns, 2);
        assert_eq!(rollup.warm_turns, 1);
        assert_eq!(rollup.priced_turns, 2);
        assert_eq!(rollup.unpriced_turns, 0);
        assert_eq!(rollup.total_input_tokens, 2_000);
        assert_eq!(rollup.total_output_tokens, 400);
        assert_eq!(rollup.total_cached_tokens, 1_600);

        let day = model_prices::day_at_millis(created_ms);
        let expected_claude = model_prices::request_cost(
            "claude-sonnet-4-6",
            day,
            model_prices::RequestTokens {
                input: 1_000,
                output: 200,
                cache_read: 800,
                cache_write: 0,
                cache_write_1h: 0,
            },
        )
        .expect("claude price")
        .total_cost_usd();
        let expected_codex = model_prices::request_cost(
            "gpt-5.4",
            day,
            model_prices::RequestTokens {
                input: 200,
                output: 200,
                cache_read: 800,
                cache_write: 0,
                cache_write_1h: 0,
            },
        )
        .expect("codex price")
        .total_cost_usd();

        let claude_row = rollup
            .by_bot
            .iter()
            .find(|r| r.bot_id == "bot-claude")
            .expect("claude row");
        let codex_row = rollup
            .by_bot
            .iter()
            .find(|r| r.bot_id == "bot-codex")
            .expect("codex row");
        assert!(
            (claude_row.estimated_cost_usd.expect("claude usd") - expected_claude).abs() < 1e-12
        );
        assert!((codex_row.estimated_cost_usd.expect("codex usd") - expected_codex).abs() < 1e-12);
        assert!(
            (rollup.estimated_cost_usd.expect("total usd") - (expected_claude + expected_codex))
                .abs()
                < 1e-12
        );

        // Second read hits cache; clearing channel runtime invalidates it cleanly.
        let cached =
            compute_channel_usage_rollup(dir.path(), &runtime, "ch-main").expect("cached rollup");
        assert_eq!(cached, rollup);
        runtime.clear_channel_runtime("ch-main");
        let recomputed = compute_channel_usage_rollup(dir.path(), &runtime, "ch-main")
            .expect("recomputed rollup");
        assert_eq!(recomputed, rollup);
    }
}
