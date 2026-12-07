//! Tauri commands and warm window lifecycle for ZeroCode Bots.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use zerocode_core::bots::{
    BotAppearance, BotMood, BotProvider, BotRegistry, BotRuntimeBinding, BotSpec, ChannelMessage,
    ChannelMessageKind, MAX_MEMORY_BYTES, MemoryDocument, RelayDecision, RoleDocument,
    RoutineRecord, RoutineSpec, TurnHand, compile_turn_context,
};
use zerocode_core::provider_profile::short_profile_id;

use crate::bots_runtime::{BotApproval, RuntimeBudgetSnapshot, binding_mode_summary};
use crate::bots_store::{
    BotDocsPayload, ChannelPage, append_channel_message, ensure_bot_docs, load_registry,
    read_bot_docs, read_channel_page, remove_bot_dir, save_bot_docs, save_cursor, save_registry,
};
use crate::computer_use::self_surface::{Hand, PERSON_HAND};
use crate::*;

pub(crate) const BOTS_WINDOW_LABEL: &str = "bots";
pub(crate) const BOTS_DEFAULT_SIZE: (f64, f64) = (1_160.0, 760.0);
pub(crate) const BOTS_MIN_SIZE: (f64, f64) = (360.0, 480.0);
const BOTS_BOUNDS_FILE: &str = "bots-window-bounds.json";
const DEFAULT_CHANNEL_ID: &str = "ch-main";
const BOTS_DELTA_EVENT: &str = "bots:delta";

static NEXT_MSG_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_message_seq(now_ms: i64) -> u64 {
    let seq = NEXT_MSG_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts_part = u64::try_from(now_ms.max(0)).unwrap_or(0);
    ts_part.saturating_mul(1_000).saturating_add(seq % 1_000)
}

fn turn_hand_of(hand: Hand<'_>) -> TurnHand {
    if hand.0 == Some(PERSON_HAND) {
        TurnHand::Person
    } else {
        TurnHand::Bot
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BotAccountOption {
    pub(crate) provider: BotProvider,
    pub(crate) id: String,
    pub(crate) short_id: String,
    pub(crate) label: String,
    pub(crate) signed_in: bool,
    pub(crate) active: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BotLineupModel {
    pub(crate) provider: String,
    pub(crate) id: String,
    pub(crate) efforts: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BotsBootstrapPayload {
    pub(crate) registry: BotRegistry,
    pub(crate) accounts: Vec<BotAccountOption>,
    pub(crate) lineup: HashMap<String, Vec<BotLineupModel>>,
    pub(crate) active_channel_id: String,
    pub(crate) recent_page: ChannelPage,
    pub(crate) moods: HashMap<String, BotMood>,
    pub(crate) approvals: Vec<BotApproval>,
    pub(crate) routines: Vec<RoutineRecord>,
    pub(crate) runtime_budget: RuntimeBudgetSnapshot,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BotDeltaEvent {
    pub(crate) kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) mood: Option<BotMood>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<ChannelMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) approval: Option<BotApproval>,
    pub(crate) runtime_budget: RuntimeBudgetSnapshot,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct BotDraftInput {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) summary: String,
    pub(crate) appearance: BotAppearance,
    pub(crate) binding: BotRuntimeBinding,
    #[serde(default)]
    pub(crate) workspace_path: Option<String>,
    #[serde(default)]
    pub(crate) role_md: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SendTurnOutcome {
    pub(crate) human_message: ChannelMessage,
    pub(crate) bot_message: ChannelMessage,
    pub(crate) binding_mode: &'static str,
    pub(crate) reanchored: bool,
    pub(crate) dynamic_memory_sent: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PeerReplyOutcome {
    pub(crate) allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reply_index: Option<u8>,
    pub(crate) is_winding_down: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<ChannelMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) deny_reason: Option<String>,
}

fn emit_bots_delta(app: &AppHandle, state: &AppState, delta: BotDeltaEvent, force: bool) {
    let now_ms = epoch_ms_now();
    if !state.bots().should_emit_live_delta(now_ms, force) {
        return;
    }
    let _ = app.emit_to(BOTS_WINDOW_LABEL, BOTS_DELTA_EVENT, delta);
}

fn collect_accounts(state: &AppState) -> Vec<BotAccountOption> {
    let mut out = Vec::new();
    let config = state.config_root();
    let local = state.local_data_root();

    let claude = crate::usage_runtime::accounts_report(config, local);
    let claude_ids: Vec<&str> = claude.accounts.iter().map(|a| a.id.as_str()).collect();
    for acc in &claude.accounts {
        let label = if acc.label.trim().is_empty() {
            short_profile_id(&acc.id, &claude_ids)
        } else {
            acc.label.clone()
        };
        out.push(BotAccountOption {
            provider: BotProvider::Claude,
            id: acc.id.clone(),
            short_id: short_profile_id(&acc.id, &claude_ids),
            label,
            signed_in: acc.signed_in && !acc.login_expired,
            active: claude.active.as_deref() == Some(acc.id.as_str()),
        });
    }

    let codex = crate::usage_runtime::codex_accounts_report(config);
    let codex_ids: Vec<&str> = codex.accounts.iter().map(|a| a.id.as_str()).collect();
    for acc in &codex.accounts {
        let label = if acc.label.trim().is_empty() {
            short_profile_id(&acc.id, &codex_ids)
        } else {
            acc.label.clone()
        };
        out.push(BotAccountOption {
            provider: BotProvider::Codex,
            id: acc.id.clone(),
            short_id: short_profile_id(&acc.id, &codex_ids),
            label,
            signed_in: acc.signed_in && !acc.login_expired,
            active: codex.active.as_deref() == Some(acc.id.as_str()),
        });
    }

    let settings = load_settings_resilient(state.settings()).document;
    let agy = crate::antigravity_accounts::report(
        config,
        agent_program("antigravity").is_some(),
        settings.antigravity_usage_enabled,
        settings.antigravity_autoswitch_mode.word(),
    );
    let agy_ids: Vec<&str> = agy.accounts.iter().map(|a| a.id.as_str()).collect();
    for acc in &agy.accounts {
        let short = short_profile_id(&acc.id, &agy_ids);
        let label = acc
            .label
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map_or_else(|| short.clone(), str::to_string);
        out.push(BotAccountOption {
            provider: BotProvider::Antigravity,
            id: acc.id.clone(),
            short_id: short,
            label,
            signed_in: acc.signed_in,
            active: acc.active,
        });
    }

    out
}

fn collect_lineup() -> HashMap<String, Vec<BotLineupModel>> {
    let snap = crate::summon_lineup::snapshot();
    snap.lineups
        .into_iter()
        .map(|(agent_id, lineup)| {
            let models = lineup
                .models
                .into_iter()
                .filter(|m| !m.folded())
                .map(|m| BotLineupModel {
                    provider: m.provider,
                    id: m.id,
                    efforts: m.efforts.unwrap_or_default(),
                })
                .collect();
            (agent_id, models)
        })
        .collect()
}

/// Opens or focuses the warm `"bots"` secondary window (`< 16ms` switch when warm).
#[tauri::command(async)]
pub(crate) fn open_bots_window(
    app: AppHandle,
    state: State<'_, AppState>,
    title: String,
) -> Result<(), String> {
    if let Some(open) = app.get_webview_window(BOTS_WINDOW_LABEL) {
        let _ = open.unminimize();
        let _ = open.show();
        let _ = open.set_title(&title);
        return open.set_focus().map_err(|error| error.to_string());
    }
    let bounds_file = state.local_data_root().join(BOTS_BOUNDS_FILE);
    let restored = restorable_bounds(
        stored_window_bounds(&bounds_file),
        &monitor_rects(&app),
        BOTS_MIN_SIZE,
    );
    let (default_width, default_height) = BOTS_DEFAULT_SIZE;
    let (min_width, min_height) = BOTS_MIN_SIZE;
    let mut builder = tauri::WebviewWindowBuilder::new(
        &app,
        BOTS_WINDOW_LABEL,
        tauri::WebviewUrl::App("bots/index.html".into()),
    )
    .devtools(false)
    .title(title)
    .inner_size(
        restored.map_or(default_width, |bounds| bounds.width),
        restored.map_or(default_height, |bounds| bounds.height),
    )
    .min_inner_size(min_width, min_height);
    if let Some(bounds) = restored {
        builder = builder.position(bounds.x, bounds.y);
    }
    let window = builder.build().map_err(|error| error.to_string())?;
    let hide_target = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = hide_target.hide();
        }
    });
    watch_window_bounds(&window, bounds_file, BOTS_MIN_SIZE);
    keep_main_webview_fitted(&app, BOTS_WINDOW_LABEL);
    Ok(())
}

/// Brings the primary IDE `"main"` window to the foreground in `< 16ms`.
#[tauri::command(async)]
pub(crate) fn focus_ide_window(app: AppHandle) -> Result<(), String> {
    let Some(main) = app.get_webview_window("main") else {
        return Err("main IDE window is not open".to_string());
    };
    let _ = main.unminimize();
    let _ = main.show();
    main.set_focus().map_err(|error| error.to_string())
}

/// Single-IPC bootstrap returning registry, accounts, live models, recent transcript,
/// moods, approvals, routines, and worker process budget without waterfall requests.
#[tauri::command(async)]
pub(crate) fn bots_bootstrap(state: State<'_, AppState>) -> Result<BotsBootstrapPayload, String> {
    let registry = load_registry(state.config_root())?;
    let moods = state.bots().moods_snapshot(&registry.bots);
    let recent_page = read_channel_page(state.config_root(), DEFAULT_CHANNEL_ID, None, 60)?;
    Ok(BotsBootstrapPayload {
        registry,
        accounts: collect_accounts(&state),
        lineup: collect_lineup(),
        active_channel_id: DEFAULT_CHANNEL_ID.to_string(),
        recent_page,
        moods,
        approvals: state.bots().approvals_snapshot(),
        routines: state.bots().routines_snapshot(),
        runtime_budget: state.bots().budget_snapshot(),
    })
}

#[tauri::command(async)]
pub(crate) fn bots_create(
    app: AppHandle,
    state: State<'_, AppState>,
    draft: BotDraftInput,
) -> Result<BotSpec, String> {
    let now_ms = epoch_ms_now();
    let spec = BotSpec {
        id: draft.id,
        name: draft.name,
        summary: draft.summary,
        appearance: draft.appearance,
        binding: draft.binding,
        workspace_path: draft.workspace_path,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let mut registry = load_registry(state.config_root())?;
    registry.add_bot(spec.clone()).map_err(|e| e.to_string())?;
    save_registry(state.config_root(), &registry)?;
    ensure_bot_docs(state.config_root(), &spec, draft.role_md.as_deref())?;
    emit_bots_delta(
        &app,
        &state,
        BotDeltaEvent {
            kind: "bot_created",
            bot_id: Some(spec.id.clone()),
            channel_id: None,
            mood: Some(spec.appearance.mood),
            message: None,
            approval: None,
            runtime_budget: state.bots().budget_snapshot(),
        },
        true,
    );
    Ok(spec)
}

#[tauri::command(async)]
pub(crate) fn bots_update(
    app: AppHandle,
    state: State<'_, AppState>,
    draft: BotDraftInput,
) -> Result<BotSpec, String> {
    let now_ms = epoch_ms_now();
    let mut registry = load_registry(state.config_root())?;
    let created_at_ms = registry
        .get(&draft.id)
        .map_or(now_ms, |existing| existing.created_at_ms);
    let spec = BotSpec {
        id: draft.id,
        name: draft.name,
        summary: draft.summary,
        appearance: draft.appearance,
        binding: draft.binding,
        workspace_path: draft.workspace_path,
        created_at_ms,
        updated_at_ms: now_ms,
    };
    registry
        .update_bot(spec.clone())
        .map_err(|e| e.to_string())?;
    save_registry(state.config_root(), &registry)?;
    emit_bots_delta(
        &app,
        &state,
        BotDeltaEvent {
            kind: "bot_updated",
            bot_id: Some(spec.id.clone()),
            channel_id: None,
            mood: Some(spec.appearance.mood),
            message: None,
            approval: None,
            runtime_budget: state.bots().budget_snapshot(),
        },
        true,
    );
    Ok(spec)
}

#[tauri::command(async)]
pub(crate) fn bots_delete(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    bot_id: String,
) -> Result<(), String> {
    if turn_hand_of(hand) != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    let mut registry = load_registry(state.config_root())?;
    registry.remove_bot(&bot_id).map_err(|e| e.to_string())?;
    save_registry(state.config_root(), &registry)?;
    remove_bot_dir(state.config_root(), &bot_id)?;
    state.bots().finish_turn(&bot_id, BotMood::Idle);
    emit_bots_delta(
        &app,
        &state,
        BotDeltaEvent {
            kind: "bot_deleted",
            bot_id: Some(bot_id),
            channel_id: None,
            mood: None,
            message: None,
            approval: None,
            runtime_budget: state.bots().budget_snapshot(),
        },
        true,
    );
    Ok(())
}

#[tauri::command(async)]
pub(crate) fn bots_read_docs(
    state: State<'_, AppState>,
    bot_id: String,
) -> Result<BotDocsPayload, String> {
    read_bot_docs(state.config_root(), &bot_id)
}

#[tauri::command(async)]
pub(crate) fn bots_save_docs(
    state: State<'_, AppState>,
    bot_id: String,
    role_md: String,
    memory_md: String,
) -> Result<BotDocsPayload, String> {
    save_bot_docs(state.config_root(), &bot_id, &role_md, &memory_md)
}

#[tauri::command(async)]
pub(crate) fn bots_channel_page(
    state: State<'_, AppState>,
    channel_id: String,
    before_offset: Option<u64>,
    limit: usize,
) -> Result<ChannelPage, String> {
    read_channel_page(
        state.config_root(),
        &channel_id,
        before_offset,
        limit.min(200),
    )
}

#[tauri::command(async)]
pub(crate) fn bots_send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    channel_id: String,
    bot_id: String,
    text: String,
    force_reanchor: Option<bool>,
) -> Result<SendTurnOutcome, String> {
    let verified_hand = turn_hand_of(hand);
    if verified_hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("message text cannot be empty".to_string());
    }

    let registry = load_registry(state.config_root())?;
    let bot = registry
        .get(&bot_id)
        .cloned()
        .ok_or_else(|| format!("bot `{bot_id}` not found"))?;
    let now_ms = epoch_ms_now();
    state
        .bots()
        .begin_human_turn(verified_hand, &channel_id, &bot, now_ms)?;

    let _slot_guard = if bot.binding.provider.requires_slot_serialization() {
        Some(
            state
                .bots()
                .antigravity_slot()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    } else {
        None
    };

    let human_msg = ChannelMessage {
        seq: next_message_seq(now_ms),
        channel_id: channel_id.clone(),
        sender_id: "person".to_string(),
        kind: ChannelMessageKind::Human,
        text: trimmed.to_string(),
        reply_to_seq: None,
        created_at_ms: now_ms,
    };
    append_channel_message(state.config_root(), &human_msg)?;

    let docs = read_bot_docs(state.config_root(), &bot_id)?;
    let role_doc = RoleDocument::parse(&docs.role_md).map_err(|e| e.to_string())?;
    let mut mem_doc = MemoryDocument::parse(&docs.memory_md);
    mem_doc.compact_to_budget(MAX_MEMORY_BYTES);
    let mut cursor = docs.cursor;
    let compiled = compile_turn_context(
        &role_doc,
        &mem_doc,
        &mut cursor,
        force_reanchor.unwrap_or(false),
    );
    save_cursor(state.config_root(), &bot_id, &cursor)?;

    let binding_mode = binding_mode_summary(&bot.binding);
    let reply_now = epoch_ms_now();
    let bot_msg = ChannelMessage {
        seq: next_message_seq(reply_now),
        channel_id: channel_id.clone(),
        sender_id: bot.id.clone(),
        kind: ChannelMessageKind::Bot,
        text: format!(
            "[{} · {} · {}] {}",
            bot.binding.model,
            binding_mode,
            if compiled.dynamic_memory_delta.is_some() {
                "re-anchored"
            } else {
                "cache-warm"
            },
            trimmed
        ),
        reply_to_seq: Some(human_msg.seq),
        created_at_ms: reply_now,
    };
    append_channel_message(state.config_root(), &bot_msg)?;
    state.bots().finish_turn(&bot_id, BotMood::Responded);

    emit_bots_delta(
        &app,
        &state,
        BotDeltaEvent {
            kind: "turn_completed",
            bot_id: Some(bot_id),
            channel_id: Some(channel_id),
            mood: Some(BotMood::Responded),
            message: Some(bot_msg.clone()),
            approval: None,
            runtime_budget: state.bots().budget_snapshot(),
        },
        true,
    );

    Ok(SendTurnOutcome {
        human_message: human_msg,
        bot_message: bot_msg,
        binding_mode,
        reanchored: compiled.reanchored,
        dynamic_memory_sent: compiled.dynamic_memory_delta.is_some(),
    })
}

#[tauri::command(async)]
pub(crate) fn bots_peer_reply(
    app: AppHandle,
    state: State<'_, AppState>,
    channel_id: String,
    speaker_bot_id: String,
    text: String,
) -> Result<PeerReplyOutcome, String> {
    let now_ms = epoch_ms_now();
    match state
        .bots()
        .request_peer_reply(&channel_id, &speaker_bot_id, &text, now_ms)
    {
        RelayDecision::Allow {
            reply_index,
            is_winding_down,
            ..
        } => {
            let msg = ChannelMessage {
                seq: next_message_seq(now_ms),
                channel_id: channel_id.clone(),
                sender_id: speaker_bot_id.clone(),
                kind: ChannelMessageKind::PeerRelay,
                text,
                reply_to_seq: None,
                created_at_ms: now_ms,
            };
            append_channel_message(state.config_root(), &msg)?;
            emit_bots_delta(
                &app,
                &state,
                BotDeltaEvent {
                    kind: "peer_reply",
                    bot_id: Some(speaker_bot_id),
                    channel_id: Some(channel_id),
                    mood: Some(BotMood::Responded),
                    message: Some(msg.clone()),
                    approval: None,
                    runtime_budget: state.bots().budget_snapshot(),
                },
                true,
            );
            Ok(PeerReplyOutcome {
                allowed: true,
                reply_index: Some(reply_index),
                is_winding_down,
                message: Some(msg),
                deny_reason: None,
            })
        }
        RelayDecision::Deny(reason) => Ok(PeerReplyOutcome {
            allowed: false,
            reply_index: None,
            is_winding_down: false,
            message: None,
            deny_reason: Some(format!("{reason:?}")),
        }),
    }
}

#[tauri::command(async)]
pub(crate) fn bots_request_approval(
    app: AppHandle,
    state: State<'_, AppState>,
    bot_id: String,
    channel_id: String,
    tool: String,
    summary: String,
) -> BotApproval {
    let now_ms = epoch_ms_now();
    let approval = BotApproval {
        id: format!("appr-{}", next_message_seq(now_ms)),
        bot_id: bot_id.clone(),
        channel_id: channel_id.clone(),
        tool,
        summary,
        created_at_ms: now_ms,
        status: "pending".to_string(),
    };
    state.bots().enqueue_approval(approval.clone());
    emit_bots_delta(
        &app,
        &state,
        BotDeltaEvent {
            kind: "approval_requested",
            bot_id: Some(bot_id),
            channel_id: Some(channel_id),
            mood: Some(BotMood::Waiting),
            message: None,
            approval: Some(approval.clone()),
            runtime_budget: state.bots().budget_snapshot(),
        },
        true,
    );
    approval
}

#[tauri::command(async)]
pub(crate) fn bots_resolve_approval(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    approval_id: String,
    decision: String,
) -> Result<BotApproval, String> {
    let resolved = state
        .bots()
        .resolve_approval(turn_hand_of(hand), &approval_id, &decision)?;
    emit_bots_delta(
        &app,
        &state,
        BotDeltaEvent {
            kind: "approval_resolved",
            bot_id: Some(resolved.bot_id.clone()),
            channel_id: Some(resolved.channel_id.clone()),
            mood: None,
            message: None,
            approval: Some(resolved.clone()),
            runtime_budget: state.bots().budget_snapshot(),
        },
        true,
    );
    Ok(resolved)
}

#[tauri::command(async)]
pub(crate) fn bots_take_control(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    bot_id: String,
    active: bool,
) -> Result<BotMood, String> {
    let mood = state
        .bots()
        .set_human_takeover(turn_hand_of(hand), &bot_id, active)
        .map_err(|err| err.to_string())?;
    emit_bots_delta(
        &app,
        &state,
        BotDeltaEvent {
            kind: "take_control",
            bot_id: Some(bot_id),
            channel_id: None,
            mood: Some(mood),
            message: None,
            approval: None,
            runtime_budget: state.bots().budget_snapshot(),
        },
        true,
    );
    Ok(mood)
}

#[tauri::command(async)]
pub(crate) fn bots_routine_save(
    state: State<'_, AppState>,
    spec: RoutineSpec,
) -> Result<Vec<RoutineRecord>, String> {
    state
        .bots()
        .register_routine(spec, epoch_ms_now())
        .map_err(|err| err.to_string())
}

#[tauri::command(async)]
pub(crate) fn bots_routine_resume(
    state: State<'_, AppState>,
    hand: Hand<'_>,
    routine_id: String,
) -> Result<Vec<RoutineRecord>, String> {
    state
        .bots()
        .resume_routine_from_fatigue(&routine_id, turn_hand_of(hand), epoch_ms_now())
        .map_err(|err| err.to_string())
}

#[tauri::command(async)]
pub(crate) fn bots_routine_sweep(
    state: State<'_, AppState>,
) -> Vec<zerocode_core::bots::RoutineTickAction> {
    state.bots().sweep_routines(epoch_ms_now())
}
