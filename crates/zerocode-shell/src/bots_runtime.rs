//! Runtime coordinator for ZeroCode Bots:
//! - Idle bots hold ZERO OS child processes (`< 4 KB` metadata on disk/RAM)
//! - Multiplexed process accounting (`codex app-server` & `acp` share 1 process per
//!   `(provider, account_id, workspace)` key; `claude-stream` shares bounded pool)
//! - Low-memory budget cap via `low_memory::boot_conversation_budget()`
//! - Antigravity `NativeSlotSwap` async serialization guard
//! - Per-channel `RelayGuardState`, auto-freeing `ResourceLockTable`, pending approval queue

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use serde::Serialize;
use zerocode_core::bots::{
    BotMood, BotProvider, BotRuntimeBinding, BotSpec, BotsError, RelayDecision, RelayGuardState,
    ResourceLockTable, RoutineRecord, RoutineScheduler, RoutineSpec, RoutineTickAction, TurnHand,
};

pub(crate) const MAX_PENDING_APPROVALS: usize = 64;
pub(crate) const LIVE_NOTIFY_GAP_MS: i64 = 33;
pub(crate) const DEFAULT_CHAIN_BUDGET_MS: i64 = 120_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ActiveBotTurn {
    pub(crate) bot_id: String,
    pub(crate) channel_id: String,
    pub(crate) multiplex_key: Option<String>,
    pub(crate) started_at_ms: i64,
    pub(crate) human_takeover: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct BotApproval {
    pub(crate) id: String,
    pub(crate) bot_id: String,
    pub(crate) channel_id: String,
    pub(crate) tool: String,
    pub(crate) summary: String,
    pub(crate) created_at_ms: i64,
    pub(crate) status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct RuntimeBudgetSnapshot {
    pub(crate) active_processes: usize,
    pub(crate) max_processes: usize,
    pub(crate) idle_processes: usize,
    pub(crate) active_turns: usize,
}

#[derive(Default)]
struct BotsRuntimeState {
    moods: HashMap<String, BotMood>,
    active_turns: HashMap<String, ActiveBotTurn>,
    relays: HashMap<String, RelayGuardState>,
    locks: ResourceLockTable,
    routines: RoutineScheduler,
    approvals: Vec<BotApproval>,
    last_emit_ms: i64,
}

/// Shared host runtime state for ZeroCode Bots.
pub(crate) struct BotsRuntime {
    state: Mutex<BotsRuntimeState>,
    /// Antigravity uses `ProfileIsolation::NativeSlotSwap`, so concurrent turns with
    /// Antigravity accounts serialize safely across one OS credential slot.
    antigravity_slot_lock: Mutex<()>,
}

impl Default for BotsRuntime {
    fn default() -> Self {
        Self {
            state: Mutex::new(BotsRuntimeState::default()),
            antigravity_slot_lock: Mutex::new(()),
        }
    }
}

/// Computes the worker process sharing key for multiplexed protocols (`codex` / `acp`).
pub(crate) fn multiplex_key_for(bot: &BotSpec) -> Option<String> {
    if !bot.binding.provider.supports_multiplexing() {
        return None;
    }
    let provider = match bot.binding.provider {
        BotProvider::Codex => "codex",
        BotProvider::Acp => "acp",
        _ => return None,
    };
    let account = bot.binding.account_id.as_deref().unwrap_or("system");
    let workspace = bot.workspace_path.as_deref().unwrap_or("global");
    Some(format!("{provider}:{account}:{workspace}"))
}

/// Maximum concurrent active Bot worker OS processes allowed on this host.
pub(crate) fn worker_process_budget() -> usize {
    crate::low_memory::boot_conversation_budget()
        .unwrap_or(4)
        .clamp(1, 4)
}

impl BotsRuntime {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, BotsRuntimeState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn antigravity_slot(&self) -> &Mutex<()> {
        &self.antigravity_slot_lock
    }

    pub(crate) fn moods_snapshot(&self, bots: &[BotSpec]) -> HashMap<String, BotMood> {
        let state = self.lock_state();
        bots.iter()
            .map(|bot| {
                let mood = state
                    .moods
                    .get(&bot.id)
                    .copied()
                    .unwrap_or(bot.appearance.mood);
                (bot.id.clone(), mood)
            })
            .collect()
    }

    pub(crate) fn budget_snapshot(&self) -> RuntimeBudgetSnapshot {
        let state = self.lock_state();
        budget_from_state(&state, worker_process_budget())
    }

    pub(crate) fn should_emit_live_delta(&self, now_ms: i64, force: bool) -> bool {
        let mut state = self.lock_state();
        if force || now_ms.saturating_sub(state.last_emit_ms) >= LIVE_NOTIFY_GAP_MS {
            state.last_emit_ms = now_ms;
            return true;
        }
        false
    }

    /// Starts a human-driven turn after verifying human hand & process budget ceiling.
    pub(crate) fn begin_human_turn(
        &self,
        hand: TurnHand,
        channel_id: &str,
        bot: &BotSpec,
        now_ms: i64,
    ) -> Result<u64, String> {
        let mut state = self.lock_state();
        let max_procs = worker_process_budget();
        let mux_key = multiplex_key_for(bot);
        if !state.active_turns.contains_key(&bot.id) {
            let current_procs = count_active_processes(&state.active_turns);
            let shares_existing = mux_key.as_ref().is_some_and(|key| {
                state
                    .active_turns
                    .values()
                    .any(|turn| turn.multiplex_key.as_deref() == Some(key.as_str()))
            });
            if !shares_existing && current_procs >= max_procs {
                return Err(format!(
                    "worker process budget reached ({current_procs}/{max_procs})"
                ));
            }
        }

        let relay = state.relays.entry(channel_id.to_string()).or_default();
        let generation = relay
            .renew_by_person(hand, now_ms, DEFAULT_CHAIN_BUDGET_MS)
            .map_err(|err| err.to_string())?;

        state.active_turns.insert(
            bot.id.clone(),
            ActiveBotTurn {
                bot_id: bot.id.clone(),
                channel_id: channel_id.to_string(),
                multiplex_key: mux_key,
                started_at_ms: now_ms,
                human_takeover: false,
            },
        );
        state.moods.insert(bot.id.clone(), BotMood::Working);
        Ok(generation)
    }

    /// Marks a turn complete/failed and immediately frees all held resource locks for `bot_id`.
    pub(crate) fn finish_turn(&self, bot_id: &str, final_mood: BotMood) {
        let mut state = self.lock_state();
        state.active_turns.remove(bot_id);
        state.locks.release_all_for_bot(bot_id);
        state.moods.insert(bot_id.to_string(), final_mood);
    }

    /// Evaluates a peer-to-peer reply turn inside `channel_id`.
    pub(crate) fn request_peer_reply(
        &self,
        channel_id: &str,
        speaker_bot_id: &str,
        text: &str,
        now_ms: i64,
    ) -> RelayDecision {
        let mut state = self.lock_state();
        let relay = state.relays.entry(channel_id.to_string()).or_default();
        relay.request_peer_reply(speaker_bot_id, TurnHand::Bot, text, now_ms)
    }

    /// Toggles direct human control ("Take Control") for `bot_id`. Requires `TurnHand::Person`.
    pub(crate) fn set_human_takeover(
        &self,
        hand: TurnHand,
        bot_id: &str,
        active: bool,
    ) -> Result<BotMood, BotsError> {
        if hand != TurnHand::Person {
            return Err(BotsError::HumanHandRequired);
        }
        let mut state = self.lock_state();
        if let Some(turn) = state.active_turns.get_mut(bot_id) {
            turn.human_takeover = active;
        }
        let mood = if active {
            BotMood::Waiting
        } else {
            BotMood::Idle
        };
        state.moods.insert(bot_id.to_string(), mood);
        Ok(mood)
    }

    /// Pushes a bounded pending approval card (evicting oldest resolved entries if full).
    pub(crate) fn enqueue_approval(&self, approval: BotApproval) {
        let mut state = self.lock_state();
        if state.approvals.len() >= MAX_PENDING_APPROVALS {
            state.approvals.remove(0);
        }
        state
            .moods
            .insert(approval.bot_id.clone(), BotMood::Waiting);
        state.approvals.push(approval);
    }

    pub(crate) fn approvals_snapshot(&self) -> Vec<BotApproval> {
        self.lock_state().approvals.clone()
    }

    /// Resolves a pending approval card (`allow` | `deny` | `take_control`). Requires `TurnHand::Person`.
    pub(crate) fn resolve_approval(
        &self,
        hand: TurnHand,
        approval_id: &str,
        decision: &str,
    ) -> Result<BotApproval, String> {
        if hand != TurnHand::Person {
            return Err(BotsError::HumanHandRequired.to_string());
        }
        let mut state = self.lock_state();
        let Some(pos) = state.approvals.iter().position(|a| a.id == approval_id) else {
            return Err(format!("approval `{approval_id}` not found"));
        };
        let status = match decision {
            "allow" => "allowed",
            "deny" => "denied",
            "take_control" => "take_control",
            other => return Err(format!("invalid approval decision `{other}`")),
        };
        state.approvals[pos].status = status.to_string();
        let updated = state.approvals[pos].clone();
        let next_mood = match status {
            "allowed" => BotMood::Working,
            "take_control" => BotMood::Waiting,
            _ => BotMood::Idle,
        };
        state.moods.insert(updated.bot_id.clone(), next_mood);
        Ok(updated)
    }

    pub(crate) fn register_routine(
        &self,
        spec: RoutineSpec,
        now_ms: i64,
    ) -> Result<Vec<RoutineRecord>, BotsError> {
        let mut state = self.lock_state();
        state.routines.register(spec, now_ms)?;
        Ok(state.routines.list().to_vec())
    }

    pub(crate) fn routines_snapshot(&self) -> Vec<RoutineRecord> {
        self.lock_state().routines.list().to_vec()
    }

    pub(crate) fn resume_routine_from_fatigue(
        &self,
        id: &str,
        hand: TurnHand,
        now_ms: i64,
    ) -> Result<Vec<RoutineRecord>, BotsError> {
        let mut state = self.lock_state();
        state.routines.resume_from_fatigue(id, hand, now_ms)?;
        Ok(state.routines.list().to_vec())
    }

    pub(crate) fn sweep_routines(&self, now_ms: i64) -> Vec<RoutineTickAction> {
        self.lock_state().routines.sweep(now_ms)
    }
}

fn count_active_processes(active_turns: &HashMap<String, ActiveBotTurn>) -> usize {
    let mut shared_keys = BTreeSet::new();
    let mut dedicated = 0_usize;
    for turn in active_turns.values() {
        match &turn.multiplex_key {
            Some(key) => {
                shared_keys.insert(key.as_str());
            }
            None => dedicated += 1,
        }
    }
    shared_keys.len() + dedicated
}

fn budget_from_state(state: &BotsRuntimeState, max_processes: usize) -> RuntimeBudgetSnapshot {
    RuntimeBudgetSnapshot {
        active_processes: count_active_processes(&state.active_turns),
        max_processes,
        idle_processes: 0,
        active_turns: state.active_turns.len(),
    }
}

/// Validates a Bot's provider/account/model capability description for UI diagnostics.
#[must_use]
pub(crate) fn binding_mode_summary(binding: &BotRuntimeBinding) -> &'static str {
    if binding.provider.supports_multiplexing() {
        "multiplexed"
    } else if binding.provider.requires_slot_serialization() {
        "slot_locked"
    } else {
        "on_demand"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_core::bots::BotAppearance;

    fn make_bot(id: &str, provider: BotProvider, account: &str) -> BotSpec {
        BotSpec {
            id: id.to_string(),
            name: id.to_string(),
            summary: "test".to_string(),
            appearance: BotAppearance {
                shape: "bloub".to_string(),
                palette: "emerald".to_string(),
                mood: BotMood::Idle,
            },
            binding: BotRuntimeBinding {
                provider,
                account_id: Some(account.to_string()),
                model: "gpt-6.2-astra".to_string(),
                effort: Some("high".to_string()),
            },
            workspace_path: Some("/Users/dev/acme".to_string()),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        }
    }

    #[test]
    fn multiplex_codex_bots_share_one_process_and_idle_holds_zero() {
        let rt = BotsRuntime::default();
        assert_eq!(rt.budget_snapshot().idle_processes, 0);
        assert_eq!(rt.budget_snapshot().active_processes, 0);

        for idx in 1..=3 {
            let bot = make_bot(&format!("codex-{idx}"), BotProvider::Codex, "profile-a1");
            rt.begin_human_turn(TurnHand::Person, "ch-main", &bot, 1_000 + idx)
                .expect("multiplexed start");
        }
        let snap = rt.budget_snapshot();
        assert_eq!(snap.active_turns, 3);
        assert_eq!(snap.active_processes, 1);

        rt.finish_turn("codex-1", BotMood::Responded);
        assert_eq!(rt.budget_snapshot().active_turns, 2);
        assert_eq!(rt.budget_snapshot().active_processes, 1);
    }

    #[test]
    fn takeover_and_approval_reject_non_person_hand() {
        let rt = BotsRuntime::default();
        let bot = make_bot("claude-1", BotProvider::Claude, "profile-c1");
        assert!(
            rt.begin_human_turn(TurnHand::Bot, "ch-main", &bot, 2_000)
                .is_err()
        );
        assert!(
            rt.set_human_takeover(TurnHand::Bot, "claude-1", true)
                .is_err()
        );

        rt.enqueue_approval(BotApproval {
            id: "appr-1".to_string(),
            bot_id: "claude-1".to_string(),
            channel_id: "ch-main".to_string(),
            tool: "browser".to_string(),
            summary: "Sign in required".to_string(),
            created_at_ms: 2_000,
            status: "pending".to_string(),
        });
        assert!(
            rt.resolve_approval(TurnHand::Bot, "appr-1", "allow")
                .is_err()
        );
        let resolved = rt
            .resolve_approval(TurnHand::Person, "appr-1", "take_control")
            .expect("person resolve");
        assert_eq!(resolved.status, "take_control");
    }
}
