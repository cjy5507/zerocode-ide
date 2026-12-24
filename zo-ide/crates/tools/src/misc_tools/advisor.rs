//! `Advisor` — the third role (v2 PR 4; `reports/zo-advisor-1129/v2/PLAN.md`
//! 1-2 ~ 1-5).
//!
//! A tool with no input. The agent that calls it has its own whole request —
//! its system prompt, its tool definitions, its conversation and tool results
//! so far — sent once to the advisor model the person chose (`advisorModel`),
//! with one line that asks for advice, and the advice comes back as the tool
//! result. Nothing is summarised by the caller, and every provider can serve
//! it: the request goes the way a sub-agent's client is built, on the login the
//! session is on.
//!
//! The advisor's request carries the tool definitions, so it can read the
//! calls in the conversation, with tool calls off and without `Advisor`
//! itself: an advisor does not call an advisor.

use std::collections::BTreeSet;
use std::sync::Arc;

use core_types::session::{ContentBlock, ConversationMessage, MessageRole, Session};
use core_types::tool_names::{is_advisor_call, ADVISOR};
use serde_json::json;

use crate::context::ToolContext;
use crate::ToolError;

/// The `advisorModel` word that has the session's provider pick its own top
/// model ([`auto_advisor`]).
const AUTO: &str = core_types::tool_names::ADVISOR_AUTO;

/// What a call meets when the person has set no advisor model.
pub(crate) const ADVICE_OFF: &str =
    "Advice is off: no advisor model is set (`advisorModel`). Go on without it.";

/// What a call meets past the person's `advisorMaxCallsPerTurn`.
pub(crate) const CAP_REACHED: &str =
    "This turn has reached its advice limit (`advisorMaxCallsPerTurn`). Go on without advice.";

/// The one line the advisor's request carries beyond the caller's own, as the
/// person's message after the caller's calls are answered.
const ASK: &str = "You are now the advisor, reading another agent's whole \
conversation, which asked you for advice with this call. Answer that agent in a few short, \
concrete paragraphs (no full-file rewrites): (1) whether its approach holds and what hidden \
state machines, conflicting flags, or regressions it missed; (2) the smallest non-breaking \
decision that improves UX (user), DX (developer), and AX (agent) together—preferring proven \
codebase or open-source patterns over inventing from scratch; and (3) the single next step \
you would take. You cannot call tools.";

/// The answer, in the advisor's request, to the caller's own advisor call: the
/// ask follows it. An ask left as this answer was taken by a model as the
/// caller's own work to finish, or answered with no text at all (measured on
/// an OpenAI-compatible endpoint: text 2 of 4 times, both a report to the
/// person; as the person's message, advice 4 of 4).
const ASKED: &str = "Advice was asked for; the ask follows.";

/// The answer, in the advisor's request, to a call of the caller's batch that
/// was still running when it asked.
const STILL_RUNNING: &str = "Still running when advice was asked; no result yet.";

/// How long a call waits for the advisor's whole answer. The shared client
/// bounds the connection only, and a call holds the turn that made it.
/// Measured: 2.4 s to 12.7 s over 13 advisor requests of 10k to 17k input
/// tokens at `max` (`reports/helper-advisor-1203/v2-rest/real-run`); 300 s
/// is the bound Gemini Code Assist's own generation request keeps.
const ADVICE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// Dynamic reasoning-effort band when advisor effort is `auto` (`None`):
/// 0 difficulty signals -> `Low`, 1 signal -> `Medium`, 2+ signals -> `High`.
const ADVISOR_AUTO_FLOOR: api::EffortLevel = api::EffortLevel::Low;
const ADVISOR_AUTO_CEILING: api::EffortLevel = api::EffortLevel::High;
/// Conversation + tool-result trace threshold matching `band_difficulty_for_messages`.
const ADVISOR_LARGE_TRACE_CHARS: usize = 24_000;

/// Prose output allowance requested on top of any thinking budget.
const ADVISOR_PROSE_TOKENS: u32 = 4_096;

/// Upper bound on non-streaming `max_tokens` for Anthropic advisor calls so
/// `send_message` (`stream: false`) is not rejected as a >10m operation.
const ADVISOR_NON_STREAM_MAX_TOKENS: u32 = 16_384;

/// Minimum output tokens left for prose above legacy thinking `budget_tokens`.
const ADVISOR_MIN_PROSE_HEADROOM: u32 = 1_024;

fn conversation_before_advisor_ask(messages: &[api::InputMessage]) -> &[api::InputMessage] {
    let has_ask_tail = messages.last().is_some_and(|message| {
        message.role == "user"
            && matches!(
                message.content.as_slice(),
                [api::InputContentBlock::Text { text, .. }] if text == ASK
            )
    });
    if has_ask_tail {
        &messages[..messages.len() - 1]
    } else {
        messages
    }
}

fn advisor_difficulty(messages: &[api::InputMessage]) -> api::BandDifficulty {
    let conversation = conversation_before_advisor_ask(messages);
    let mut difficulty = api::band_difficulty_for_messages(conversation);
    if !difficulty.large_context {
        let trace_chars: usize = conversation
            .iter()
            .flat_map(|message| &message.content)
            .map(|block| match block {
                api::InputContentBlock::Text { text, .. } => text.len(),
                api::InputContentBlock::ToolResult { content, .. } => content
                    .iter()
                    .map(|part| match part {
                        api::ToolResultContentBlock::Text { text } => text.len(),
                        _ => 0,
                    })
                    .sum(),
                _ => 0,
            })
            .sum();
        difficulty.large_context = trace_chars > ADVISOR_LARGE_TRACE_CHARS;
    }
    difficulty
}

fn resolve_advisor_effort(
    raw: Option<&str>,
    model: &str,
    difficulty: api::BandDifficulty,
) -> Option<api::EffortLevel> {
    let trimmed = raw.map(str::trim).filter(|word| !word.is_empty());
    match trimmed {
        Some(word) if word.eq_ignore_ascii_case("off") || word.eq_ignore_ascii_case("none") => {
            None
        }
        Some(word) => match api::parse_effort_level(word) {
            Some(level) => Some(api::effective_effort_for_model(level, model)),
            None => Some(api::effective_effort_for_model(
                api::resolve_effort_band(ADVISOR_AUTO_FLOOR, ADVISOR_AUTO_CEILING, model, difficulty),
                model,
            )),
        },
        None => Some(api::effective_effort_for_model(
            api::resolve_effort_band(ADVISOR_AUTO_FLOOR, ADVISOR_AUTO_CEILING, model, difficulty),
            model,
        )),
    }
}

fn advisor_thinking_and_max_tokens(
    model: &str,
    effort: Option<api::EffortLevel>,
) -> (Option<api::ThinkingConfig>, u32) {
    let model_cap = api::max_tokens_for_model(model).max(ADVISOR_MIN_PROSE_HEADROOM);
    if api::detect_provider_kind(model) == api::ProviderKind::Anthropic {
        let max_tokens = model_cap.min(ADVISOR_NON_STREAM_MAX_TOKENS);
        let thinking = if api::uses_adaptive_thinking(model) {
            None
        } else {
            effort.and_then(|level| {
                let headroom = max_tokens.saturating_sub(ADVISOR_MIN_PROSE_HEADROOM);
                (headroom >= 1_024).then(|| {
                    let budget = level.preset_budget_tokens().min(headroom).max(1_024);
                    api::ThinkingConfig::enabled(budget)
                })
            })
        };
        (thinking, max_tokens)
    } else {
        let budget = effort.map_or(0, api::EffortLevel::preset_budget_tokens);
        let max_tokens = budget
            .saturating_add(ADVISOR_PROSE_TOKENS)
            .min(model_cap)
            .max(ADVISOR_MIN_PROSE_HEADROOM);
        (None, max_tokens)
    }
}

/// Run one `Advisor` call for the agent `ctx` belongs to.
///
/// # Errors
/// Declined: advice off, the turn's limit reached, an advisor model below the
/// caller's. Failed: no advisor model that resolves, no conversation to read,
/// the request failing. Each a result the caller reads and goes on from.
pub(crate) fn run_advisor(ctx: &ToolContext) -> Result<String, ToolError> {
    let choice = ctx.advisor_model().ok_or_else(|| ToolError::Declined(ADVICE_OFF.to_string()))?;
    // The turn's limit first: it reads the conversation alone, and a call
    // past it costs nothing more.
    let source = ctx.fork_source().ok_or_else(|| {
        "Advice reads the calling conversation, and this call has none published.".to_string()
    })?;
    let session = Session::load_from_path(&source.transcript)
        .map_err(|error| format!("Cannot read the conversation to advise on: {error}"))?;
    let mut messages: Vec<ConversationMessage> = session.messages.iter().cloned().collect();
    if let Some(cap) = ctx.advisor_max_calls_per_turn() {
        // The calls of one batch read the same conversation, every one of
        // them still unanswered in it: each counts those before it.
        let unanswered = unanswered_calls(&messages);
        let this_one = ctx.next_advisor_call_on(messages.len());
        if calls_this_turn(&messages).saturating_sub(unanswered) + this_one > cap as usize {
            return Err(ToolError::Declined(CAP_REACHED.to_string()));
        }
    }
    let caller = ctx
        .active_model()
        .ok_or_else(|| "Advice needs the calling agent's model, and none is known.".to_string())?;
    let model = advisor_now(&choice, &caller)?;
    answer_pending_calls(&mut messages);
    let tools: Vec<api::ToolDefinition> =
        source.tools.into_iter().filter(|tool| tool.name != ADVISOR).collect();
    let messages = carried_calls(messages, &tools, &model);
    let mut wire_messages =
        runtime::convert_messages_for(&messages, runtime::WireTarget::for_model(&model));
    runtime::mark_conversation_cache_breakpoints_short_lived(&mut wire_messages);
    let difficulty = advisor_difficulty(&wire_messages);
    let resolved_effort = resolve_advisor_effort(choice.effort.as_deref(), &model, difficulty);
    let (thinking, max_tokens) = advisor_thinking_and_max_tokens(&model, resolved_effort);
    let request = api::MessageRequest {
        model: api::wire_model_id(&model),
        max_tokens,
        messages: wire_messages,
        system: Some(runtime::split_system_with_identity(&source.system_prompt.join("\n\n"))),
        tools: (!tools.is_empty()).then_some(tools),
        tool_choice: Some(api::ToolChoice::None),
        stream: false,
        thinking,
        output_config: None,
        effort: resolved_effort,
        effort_band_ceiling: None,
    };
    let cancel_watch = ctx
        .tool_cancel_signal()
        .map(|signal| signal.watch());
    // The sub-agent client, on the login the session is on where the advisor
    // runs at the session's provider (named for the fast model, its first
    // caller; nothing in it is about speed).
    let mut client = super::build_provider_client_for_the_sessions_fast_model(&model, &caller)?;
    let answer = answer_on_a_live_login(&mut client, &request, super::claude_login_read_again);
    let response = within(ADVICE_DEADLINE, cancel_watch, answer).map_err(|error| {
        kept_from_the_advisor(&format!(
            "The advisor `{model}` could not answer, so go on without advice: {error}"
        ))
    })?;
    let usage = response.usage.token_usage();
    let advice = kept_from_the_advisor(
        &response
            .content
            .into_iter()
            .filter_map(|block| match block {
                api::OutputContentBlock::Text { text } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    );
    if advice.trim().is_empty() {
        return Err(ToolError::Execution(format!(
            "The advisor `{model}` returned no advice text. Go on without it."
        )));
    }
    let mut result = json!({
        "advisor": {
            "model": &model,
            "effort": resolved_effort.map(api::EffortLevel::key),
        },
        "inputTokens": usage.input_tokens + usage.cache_creation_input_tokens + usage.cache_read_input_tokens,
        "outputTokens": usage.output_tokens,
        "advice": advice,
    });
    if let Some(cost) = core_types::usage::estimate_request_cost(&model, usage, 0) {
        result["estimatedCostUsd"] = json!(cost.total_cost_usd());
    }
    Ok(serde_json::to_string_pretty(&result).map_err(|error| error.to_string())?)
}

/// The advisor's answer to `request`, asked once more when the first try was
/// refused with a lapsed Claude login and `renewed` finds a live one, as a
/// turn's request and a helper's are. In a conversation at another provider
/// nothing else renews that login: every later call was refused until zo was
/// started again.
async fn answer_on_a_live_login<F>(
    client: &mut api::ProviderClient,
    request: &api::MessageRequest,
    renewed: impl FnOnce(Option<String>) -> F,
) -> Result<api::MessageResponse, api::ApiError>
where
    F: std::future::Future<Output = Option<api::AuthSource>>,
{
    let refused = match client.send_message(request).await {
        Err(error) if error.is_unauthorized() => error,
        answer => return answer,
    };
    if super::renew_claude_login(client, renewed).await {
        client.send_message(request).await
    } else {
        Err(refused)
    }
}

/// What is kept of the advisor's answer or error: the text with credential
/// values masked the way a report is (named values and provider key shapes —
/// not `sk-` inside `task-list`, not `tokens: 1234`), the prose whole — a value the conversation carried, or one
/// a provider's error echoes, would otherwise reach the transcript, the
/// screen and the headless stream (review t-147804, 9).
fn kept_from_the_advisor(text: &str) -> String {
    zerocode_core::private_data::mask(text).text
}

/// `answer`, waited for at most `deadline` or until `cancel` fires. Past either
/// the future is dropped, closing its connection, and the call returns why.
fn within<T, E: std::fmt::Display>(
    deadline: std::time::Duration,
    cancel: Option<runtime::ToolCancelWatch>,
    answer: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, String> {
    api::sync_bridge::run_blocking(async move {
        match cancel {
            Some(mut watch) => {
                tokio::select! {
                    biased;
                    () = watch.cancelled() => Err("Advice cancelled.".to_string()),
                    res = tokio::time::timeout(deadline, answer) => res
                        .map_err(|_| format!("no answer within {}s", deadline.as_secs()))?
                        .map_err(|error| error.to_string()),
                }
            }
            None => tokio::time::timeout(deadline, answer)
                .await
                .map_err(|_| format!("no answer within {}s", deadline.as_secs()))?
                .map_err(|error| error.to_string()),
        }
    })
}

/// Whether `advisor` can advise an agent on `caller` now — asked before a
/// session is told to call it. One that ranks below the caller, or is no
/// longer connected, refuses every call the same way: sessions told of such
/// an advisor called it 386 times in nine days, once 216 times in a row.
#[must_use]
pub fn advisor_answers(advisor: Option<&crate::HelperModel>, caller: &str) -> bool {
    advisor.is_some_and(|choice| advisor_now(choice, caller).is_ok())
}

/// [`advisor_for`] over the models connected now.
fn advisor_now(choice: &crate::HelperModel, caller: &str) -> Result<String, ToolError> {
    advisor_for(
        &choice.model,
        caller,
        &runtime::connected_model_inventory(caller),
        &|model: &str| super::goes_the_sessions_way(model, caller),
    )
}

/// The model advice runs on for an agent on `caller`: the person's choice,
/// `auto` resolved ([`auto_advisor`]) — refused when no connected provider
/// lists it, or when it ranks below the caller, by the classifier's band.
fn advisor_for(
    chosen: &str,
    caller: &str,
    inventory: &runtime::ModelInventory,
    on_the_callers_road: &dyn Fn(&str) -> bool,
) -> Result<String, ToolError> {
    let model = if chosen.trim().eq_ignore_ascii_case(AUTO) {
        auto_advisor(caller, inventory, on_the_callers_road).ok_or_else(|| {
            format!(
                "No advisor model resolves for `{caller}`: its provider has no top model connected on \
                 the login it runs on."
            )
        })?
    } else {
        api::resolve_model_alias(chosen.trim())
    };
    // Only a model listed now: a `<provider>/<model>` name whose provider is
    // gone would be sent wherever its bare name lands, on whichever login
    // the machine holds — as a reopen refuses for the session's own model.
    let advisor = connected(inventory, &model).ok_or_else(|| {
        ToolError::Declined(format!(
            "The advisor model `{model}` is not among the models connected now (its provider may be \
             gone from your settings): choose another in /model. Go on without advice."
        ))
    })?;
    if let Some(own) = connected(inventory, caller) {
        if advisor.band() > own.band() {
            return Err(ToolError::Declined(format!(
                "The advisor model `{model}` ranks below `{caller}`, the model asking: an advisor \
                 ranks at or above it. Go on without advice."
            )));
        }
    }
    Ok(model)
}

/// The connected model `model` names: a listed id, or `<provider>/<id>` — the
/// name the picker gives a model of a provider of the person's — while that
/// provider lists it.
fn connected<'a>(inventory: &'a runtime::ModelInventory, model: &str) -> Option<&'a runtime::ModelDescriptor> {
    inventory.find(model).or_else(|| {
        let (provider, id) = model.split_once('/')?;
        inventory.models().iter().find(|listed| listed.provider() == provider && listed.id() == id)
    })
}

/// `auto`: the first model of the connected top tier that runs at the
/// caller's provider — computed from the catalog every call, so no model is
/// named here — or, where that provider has no top model, the strongest of
/// its models the facts place above the caller (a stronger class, a higher
/// list price), else the caller itself: never a model a tie put first
/// (t-165465). `auto` never crosses to another provider, nor to
/// another login or endpoint of the caller's: `on_the_callers_road` says
/// which models a client would send where the caller's goes, on its login.
fn auto_advisor(
    caller: &str,
    inventory: &runtime::ModelInventory,
    on_the_callers_road: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let caller_desc = inventory.find(caller)?;
    let provider = caller_desc.provider();
    let scoped_models: Vec<_> = inventory
        .models()
        .iter()
        .filter(|model| model.provider() == provider && on_the_callers_road(model.id()))
        .cloned()
        .collect();
    let scoped_inventory = runtime::ModelInventory::new(caller, scoped_models);
    runtime::dynamic_deep_tier_models(&scoped_inventory)
        .into_iter()
        // ModelInventory can add a descriptor for a missing caller.
        .find(|id| on_the_callers_road(id))
        .or_else(|| {
            // Never silently step down when this provider already has a Top model
            // on another login/road — only fall back when the provider has no Top
            // model at all (e.g., an undeclared flagship codename or solo endpoint).
            let provider_has_top = inventory
                .models()
                .iter()
                .any(|model| model.provider() == provider && model.band() == runtime::ModelBand::Top);
            if provider_has_top {
                return None;
            }
            let lineup: Vec<&runtime::ModelDescriptor> = scoped_inventory
                .models()
                .iter()
                .filter(|model| {
                    model.provider() == provider
                        && on_the_callers_road(model.id())
                        && model.band() != runtime::ModelBand::Superseded
                })
                .collect();
            let stronger = lineup
                .iter()
                .filter(|model| runtime::stronger_by_class_or_price(&lineup, model, caller_desc))
                .min_by_key(|model| model.band());
            Some(stronger.map_or(caller_desc.id(), |model| model.id()).to_string())
        })
}

/// Index where the current turn begins: right after the person's last prompt
/// (or `0` when the conversation holds none).
fn current_turn_start(messages: &[ConversationMessage]) -> usize {
    messages
        .iter()
        .rposition(ConversationMessage::is_user_prompt)
        .map_or(0, |index| index + 1)
}

/// Index where the active (still-running) assistant batch begins inside the
/// current turn.
///
/// Messages before this index — earlier turns and any earlier batch in the
/// current turn separated by a non-assistant message — are completed or
/// interrupted history whose orphan `tool_use` blocks are sealed in place.
/// Contiguous trailing `Assistant` messages with no intervening message stay
/// together as the active batch.
pub(super) fn active_batch_start(messages: &[ConversationMessage]) -> usize {
    let turn_start = current_turn_start(messages);
    let Some(rel_last_assistant) = messages[turn_start..]
        .iter()
        .rposition(|message| message.role == MessageRole::Assistant)
    else {
        return messages.len();
    };
    let mut start = turn_start + rel_last_assistant;
    while start > turn_start && messages[start - 1].role == MessageRole::Assistant {
        start -= 1;
    }
    start
}

/// How many `Advisor` calls the turn now running has made, this one counted:
/// those since the person's last message.
fn calls_this_turn(messages: &[ConversationMessage]) -> usize {
    messages[current_turn_start(messages)..]
        .iter()
        .flat_map(|message| &message.blocks)
        .filter(|block| matches!(block, ContentBlock::ToolUse { name, input, .. } if is_advisor_call(name, input)))
        .count()
}

/// The `Advisor` calls the active batch has not answered yet: this one and
/// any sibling of the same batch.
fn unanswered_calls(messages: &[ConversationMessage]) -> usize {
    let active = &messages[active_batch_start(messages)..];
    let asks = advisor_call_ids(active);
    super::agent_tools::pending_tool_uses(active)
        .into_iter()
        .filter(|(id, _)| asks.contains(id))
        .count()
}

/// The ids of `Advisor` calls in `messages`, by name or carried.
fn advisor_call_ids(messages: &[ConversationMessage]) -> BTreeSet<String> {
    messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, name, input } if is_advisor_call(name, input) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

/// Seal any interrupted historical `tool_use` blocks in place, answer the
/// active batch's pending calls — the caller's own advisor call with [`ASKED`],
/// any other with [`STILL_RUNNING`] — and then ask.
fn answer_pending_calls(messages: &mut Vec<ConversationMessage>) {
    let mut active_start = active_batch_start(messages);
    if let Some(sealed) = core_types::session::seal_orphan_tool_uses(&messages[..active_start]) {
        let sealed_len = sealed.len();
        messages.splice(..active_start, sealed);
        active_start = sealed_len;
    }
    let active = &messages[active_start..];
    let asks = advisor_call_ids(active);
    let pending = super::agent_tools::pending_tool_uses(active);
    for (id, name) in pending {
        let answer = if asks.contains(&id) { ASKED } else { STILL_RUNNING };
        messages.push(ConversationMessage::tool_result(id, name, answer, false));
    }
    messages.push(ConversationMessage::user_text(ASK));
}

/// The conversation with each call the advisor's provider cannot take back
/// written as prose: an Anthropic model takes a call of any tool, a strict
/// provider only of the tools the request defines — the rule the session's
/// own requests keep (`runtime::session::reconcile_tool_history`).
fn carried_calls(
    messages: Vec<ConversationMessage>,
    tools: &[api::ToolDefinition],
    model: &str,
) -> Vec<ConversationMessage> {
    let defined: BTreeSet<String> = tools.iter().map(|tool| tool.name.clone()).collect();
    let called: BTreeSet<String> = messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            ContentBlock::ToolUse { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    let known = if api::detect_provider_kind(model) == api::ProviderKind::Anthropic {
        defined.union(&called).cloned().collect()
    } else {
        defined.clone()
    };
    let resolvable: BTreeSet<String> = defined.union(&called).cloned().collect();
    let reconciled =
        core_types::session::reconcile_tool_history(&Arc::new(messages), &known, &resolvable);
    Arc::unwrap_or_clone(reconciled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str) -> ConversationMessage {
        ConversationMessage::assistant(vec![ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input: "{}".to_string(),
        }])
    }

    #[test]
    fn advice_is_off_until_the_person_sets_an_advisor_model() {
        let ctx = ToolContext::new();
        ctx.set_active_model("sample/main");
        assert!(matches!(run_advisor(&ctx), Err(ToolError::Declined(text)) if text == ADVICE_OFF));
    }

    /// Two providers, each with a declared top model and one below it, and a
    /// person's own endpoint with one model. `beta-top` is the newest, so it
    /// leads the connected top tier.
    fn inventory(main: &str) -> runtime::ModelInventory {
        use runtime::model_router::TiersProvenance;
        use runtime::{ModelDescriptor, ModelInventory, ModelTier};
        let model = |id: &str, provider: &str, tiers: [ModelTier; 2], rank: u32| {
            ModelDescriptor::new(id, provider, "family")
                .tiers(tiers)
                .tiers_provenance(TiersProvenance::ProviderDeclared)
                .release_rank(rank)
        };
        let (deep, balanced) = ([ModelTier::Deep, ModelTier::Strong], [ModelTier::Balanced, ModelTier::Fast]);
        ModelInventory::new(
            main,
            vec![
                model("alpha-top", "alpha", deep, 10),
                model("alpha-mid", "alpha", balanced, 9),
                model("beta-top", "beta", deep, 20),
                model("beta-mid", "beta", balanced, 19),
                model("solo-own", "solo", balanced, 1),
            ],
        )
    }

    #[test]
    fn auto_is_the_top_model_of_the_callers_own_provider() {
        assert_eq!(advisor_for(AUTO, "alpha-mid", &inventory("alpha-mid"), &|_: &str| true).ok().as_deref(), Some("alpha-top"),
            "never the other provider's, though it leads the top tier");
        assert_eq!(advisor_for(AUTO, "alpha-top", &inventory("alpha-top"), &|_: &str| true).ok().as_deref(), Some("alpha-top"),
            "a caller already on the top model is advised by itself");
        assert_eq!(advisor_for(AUTO, "solo-own", &inventory("solo-own"), &|_: &str| true).ok().as_deref(), Some("solo-own"),
            "a provider with one model: that model");
    }

    #[test]
    fn auto_falls_back_to_highest_same_provider_model_when_provider_has_no_top_band() {
        use runtime::{ModelDescriptor, ModelInventory, ModelTier};
        let inv = ModelInventory::new(
            "google-new-codename",
            vec![
                ModelDescriptor::new("google-new-codename", "google", "family")
                    .tiers([ModelTier::Balanced, ModelTier::Strong])
                    .release_rank(40),
                ModelDescriptor::new("google-small", "google", "family")
                    .tiers([ModelTier::Fast, ModelTier::Balanced])
                    .release_rank(36),
            ],
        );
        assert_eq!(
            advisor_for(AUTO, "google-new-codename", &inv, &|_| true).ok().as_deref(),
            Some("google-new-codename"),
        );
        assert_eq!(
            advisor_for(AUTO, "google-small", &inv, &|_| true).ok().as_deref(),
            Some("google-new-codename"),
        );
    }

    /// The shape the person's Google models took on 12-08 (t-165465): no top
    /// band, one second, two rest, the caller among the rest. The three are
    /// one class with one context window and one release, and no row of the
    /// price table names them, so the order the provider listed them put the
    /// second band on its cheapest model — and `auto` stepped there, below
    /// the caller. Only a stronger class or a higher list price is a step up;
    /// where no price row names a provider's models, the caller advises
    /// itself.
    #[test]
    fn auto_without_a_top_band_steps_only_to_a_model_the_facts_place_above_the_caller() {
        use runtime::{EffortCeiling, ModelBand, ModelDescriptor, ModelInventory, ModelTier};
        let model = |id: &str, ceiling: EffortCeiling| {
            ModelDescriptor::new(id, "google", "family")
                .tiers([ModelTier::Balanced, ModelTier::Strong])
                .release_rank(40)
                .context_window(1_048_576)
                .effort_ceiling(ceiling)
        };
        let ids = ["google-listed-first", "google-caller", "google-capped"];
        let unpriced = ModelInventory::new(
            "google-caller",
            vec![
                model(ids[0], EffortCeiling::Xhigh),
                model(ids[1], EffortCeiling::Xhigh),
                model(ids[2], EffortCeiling::High),
            ],
        );
        let bands: Vec<ModelBand> = ids.iter().filter_map(|id| unpriced.find(id)).map(ModelDescriptor::band).collect();
        assert_eq!(bands, [ModelBand::Second, ModelBand::Rest, ModelBand::Rest], "the person's shape");
        assert_eq!(
            advisor_for(AUTO, "google-caller", &unpriced, &|_| true).ok().as_deref(),
            Some("google-caller"),
            "a second band the listing order gave is no step up"
        );
        let priced = ModelInventory::new(
            "google-caller",
            vec![
                model(ids[0], EffortCeiling::Xhigh).list_price_micro_usd(1_500_000, 7_500_000),
                model(ids[1], EffortCeiling::Xhigh).list_price_micro_usd(3_000_000, 15_000_000),
                model(ids[2], EffortCeiling::High).list_price_micro_usd(4_000_000, 20_000_000),
            ],
        );
        assert_eq!(
            advisor_for(AUTO, "google-caller", &priced, &|_| true).ok().as_deref(),
            Some("google-capped"),
            "a higher list price is a step up"
        );
    }

    /// A model its provider's list no longer names is retired, and automatic
    /// choice passes it over: `auto` from the provider's strongest listed
    /// model stays on that model, beside a retired one its name made deep
    /// (t-165465: Google's withdrawn `gemini-3.1-pro-preview` was picked for
    /// Carbon and refused as ranking below it, and Carbon went unadvised).
    #[test]
    fn auto_never_steps_up_to_a_model_its_provider_no_longer_lists() {
        use runtime::{ModelDescriptor, ModelInventory, ModelStatus, ModelTier};
        let listed = |id: &str, input: u64, output: u64| {
            ModelDescriptor::new(id, "google", "family")
                .tiers([ModelTier::Balanced, ModelTier::Strong])
                .list_price_micro_usd(input, output)
        };
        let inventory = ModelInventory::new(
            "google-dearest",
            vec![
                listed("google-cheaper", 3_000_000, 15_000_000),
                listed("google-dearest", 4_000_000, 20_000_000),
                ModelDescriptor::new("google-withdrawn", "google", "family")
                    .tiers([ModelTier::Deep, ModelTier::Strong])
                    .status(ModelStatus::Retired),
            ],
        );
        assert_eq!(
            advisor_for(AUTO, "google-dearest", &inventory, &|_| true).ok().as_deref(),
            Some("google-dearest"),
            "a model the provider no longer lists is no step up"
        );
    }

    /// A caller the list has put down — a folded twin, a deprecated model —
    /// with no list price of its own asks the strongest priced model of its
    /// class that stands, not itself: decided, not `None` sorting below
    /// `Some` (t-166598).
    #[test]
    fn auto_from_an_unpriced_caller_the_list_put_down_asks_the_strongest_of_its_class() {
        use runtime::{ModelBand, ModelDescriptor, ModelInventory, ModelStatus, ModelTier};
        let model = |id: &str| {
            ModelDescriptor::new(id, "acme", "family").tiers([ModelTier::Balanced, ModelTier::Strong]).release_rank(40)
        };
        let lineup = |caller: &str, put_down: ModelDescriptor| {
            ModelInventory::new(
                caller,
                vec![
                    model("acme-house[blue]").list_price_micro_usd(1_500_000, 7_500_000),
                    put_down,
                    model("acme-north").list_price_micro_usd(4_000_000, 20_000_000),
                    model("acme-south").list_price_micro_usd(3_000_000, 15_000_000),
                ],
            )
        };
        let folded = lineup("acme-house[green]", model("acme-house[green]"));
        assert_eq!(
            folded.find("acme-house[green]").map(ModelDescriptor::band),
            Some(ModelBand::Superseded),
            "the unpriced twin folds"
        );
        assert_eq!(
            advisor_for(AUTO, "acme-house[green]", &folded, &|_| true).ok().as_deref(),
            Some("acme-north"),
            "a folded twin"
        );
        let deprecated = lineup("acme-older", model("acme-older").status(ModelStatus::Deprecated));
        assert_eq!(
            advisor_for(AUTO, "acme-older", &deprecated, &|_| true).ok().as_deref(),
            Some("acme-north"),
            "a deprecated model"
        );
    }

    #[test]
    fn auto_picks_callers_provider_inferred_top_even_when_other_provider_has_declared_top() {
        use runtime::model_router::TiersProvenance;
        use runtime::{ModelDescriptor, ModelInventory, ModelTier};

        let inv = ModelInventory::new(
            "gamma-mid",
            vec![
                ModelDescriptor::new("beta-top", "beta", "family")
                    .tiers([ModelTier::Deep, ModelTier::Strong])
                    .tiers_provenance(TiersProvenance::ProviderDeclared),
                ModelDescriptor::new("gamma-top", "gamma", "family")
                    .tiers([ModelTier::Deep, ModelTier::Strong])
                    .tiers_provenance(TiersProvenance::Fallback),
                ModelDescriptor::new("gamma-mid", "gamma", "family")
                    .tiers([ModelTier::Balanced, ModelTier::Fast])
                    .tiers_provenance(TiersProvenance::Fallback),
            ],
        );

        assert_eq!(advisor_for(AUTO, "gamma-top", &inv, &|_| true).unwrap(), "gamma-top");
        assert_eq!(advisor_for(AUTO, "gamma-mid", &inv, &|_| true).unwrap(), "gamma-top");
        assert!(advisor_for(AUTO, "gamma-mid", &inv, &|id| id != "gamma-top").is_err());
    }

    #[test]
    fn an_advisor_below_the_caller_is_refused_and_another_providers_is_allowed() {
        assert!(matches!(
            advisor_for("alpha-mid", "alpha-top", &inventory("alpha-top"), &|_: &str| true),
            Err(ToolError::Declined(text)) if text.contains("ranks below")
        ));
        assert_eq!(
            advisor_for("beta-top", "alpha-mid", &inventory("alpha-mid"), &|_: &str| true).ok().as_deref(),
            Some("beta-top"),
            "a model the person names at another provider is theirs to choose"
        );
    }

    /// A session is told of its advisor only where a call would be answered:
    /// not of one below its own model, of one no list has, or of none.
    #[test]
    fn an_advisor_that_would_refuse_every_call_is_not_offered() {
        let answers = |chosen: &str| {
            super::advisor_answers(Some(&crate::HelperModel { model: chosen.into(), effort: None }), "claude-opus-5-6")
        };
        assert!(answers("claude-opus-5-6"), "a model may advise itself");
        assert!(!answers("claude-haiku-5-5"), "below the caller");
        assert!(!answers("sample/none"), "listed nowhere");
        assert!(!super::advisor_answers(None, "claude-opus-5-6"), "none set");
    }

    /// `auto` takes only a model whose client goes where the caller's goes,
    /// on its login: the caller's provider on another key or endpoint is
    /// another road, and the person did not choose it (review t-147804, 5).
    #[test]
    fn auto_takes_only_a_model_on_the_callers_own_road() {
        let not_the_top = |id: &str| id != "alpha-top";
        assert_eq!(
            advisor_for(AUTO, "alpha-mid", &inventory("alpha-mid"), &not_the_top).ok(),
            None,
            "the provider's top model on another login is not taken"
        );
        assert_eq!(
            advisor_for(AUTO, "alpha-mid", &inventory("alpha-mid"), &|_: &str| true).ok().as_deref(),
            Some("alpha-top")
        );
        assert_eq!(
            advisor_for("beta-top", "alpha-mid", &inventory("alpha-mid"), &not_the_top).ok().as_deref(),
            Some("beta-top"),
            "a model the person names is theirs, wherever it runs"
        );
    }

    /// Advice goes only to a model the connected models list now: one whose
    /// provider of the person's is gone — or that no list ever had — is
    /// refused, never sent wherever its bare name would land (review
    /// t-147804, 2).
    #[test]
    fn an_advisor_no_connected_provider_lists_is_refused() {
        let refused = |chosen: &str| {
            matches!(
                advisor_for(chosen, "alpha-mid", &inventory("alpha-mid"), &|_: &str| true),
                Err(ToolError::Declined(text)) if text.contains("not among the models connected")
            )
        };
        assert!(refused("gone/alpha-top"), "the provider it was chosen at is gone");
        assert!(refused("nowhere-model"), "no provider lists it");
        assert_eq!(
            advisor_for("solo/solo-own", "solo-own", &inventory("solo-own"), &|_: &str| true).ok().as_deref(),
            Some("solo/solo-own"),
            "a provider of the person's that lists it now serves it by its `<provider>/<model>` name"
        );
        assert!(
            matches!(
                advisor_for("alpha/alpha-mid", "alpha-top", &inventory("alpha-top"), &|_: &str| true),
                Err(ToolError::Declined(text)) if text.contains("ranks below")
            ),
            "the band is read for a `<provider>/<model>` name too"
        );
    }

    /// What the advisor's provider sends back — its advice, or its error —
    /// is kept with credential values masked: it lands in the conversation,
    /// on the screen and in the headless stream (review t-147804, 9).
    #[test]
    fn a_credential_in_the_advisors_answer_is_masked() {
        let secret = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
        let kept = kept_from_the_advisor(&format!(
            "Your approach holds.\nANTHROPIC_API_KEY={secret}\nNext: run the tests."
        ));
        assert!(!kept.contains(secret), "{kept}");
        assert!(
            kept.contains("Your approach holds.") && kept.contains("Next: run the tests."),
            "the advice itself stays: {kept}"
        );
    }

    /// Advice is prose: a command name that holds `sk-` (`task-list`) and a
    /// token count (`tokens: 1234`) stay, while a value the text names or a
    /// provider-shaped key is still masked (review t-146919 GPT, 4).
    #[test]
    fn plain_advice_keeps_command_names_and_token_counts() {
        let plain = "Run `zerocode-orc task-list`, then `disk-guard` and `ask-wait`.\nUsed tokens: 1234 so far.";
        assert_eq!(kept_from_the_advisor(plain), plain);
        // Built at run time, of a body the release table does not forgive (a fixture spelled
        // `abcdef…0123456789` is forgiven there, so the mask rightly leaves it).
        let secret = format!("sk-ant-api03-{}", "Q7".repeat(20));
        for said in [format!("Set ANTHROPIC_API_KEY={secret} now"), format!("The key {secret} leaked")] {
            let kept = kept_from_the_advisor(&said);
            assert!(!kept.contains(&secret), "{kept}");
        }
    }

    /// A provider on a local port that takes the bearer `live` alone, and the
    /// bearers it was asked with.
    fn provider_that_takes(live: &'static str) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
        let base_url = format!("http://{}", listener.local_addr().expect("its address"));
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(mut connection) = connection else {
                    continue;
                };
                // The request's head and body, read to their end.
                let mut reader = BufReader::new(&connection);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    let Ok(1..) = reader.read_line(&mut head) else { break };
                }
                let head = head.to_ascii_lowercase();
                let field = |name: &str| {
                    head.lines().find_map(|line| line.strip_prefix(name)).unwrap_or_default().trim().to_string()
                };
                let length = field("content-length:").parse().unwrap_or(0);
                let _ = std::io::copy(&mut reader.take(length), &mut std::io::sink());
                let bearer = field("authorization: bearer");
                let (status, body) = if bearer == live {
                    ("200 OK", json!({
                        "id": "msg_1", "type": "message", "role": "assistant",
                        "content": [{"type": "text", "text": "Sound."}],
                        "model": "claude-opus-5-5", "stop_reason": "end_turn", "stop_sequence": null,
                        "usage": {
                            "input_tokens": 1, "cache_creation_input_tokens": 0,
                            "cache_read_input_tokens": 0, "output_tokens": 1
                        }
                    }))
                } else {
                    ("401 Unauthorized", json!({
                        "type": "error",
                        "error": {"type": "authentication_error", "message": "OAuth token has expired"}
                    }))
                };
                seen.lock().expect("bearers").push(bearer);
                let body = body.to_string();
                let _ = write!(
                    connection,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base_url, asked)
    }

    /// The Claude login lapsed while the conversation ran at another
    /// provider: it is renewed once and the advisor asked again. A login
    /// nothing renews is refused once, and one renewed to no use twice.
    #[test]
    fn a_lapsed_claude_login_is_renewed_and_the_advisor_asked_once_more() {
        let _quota = crate::tests::isolated_quota();
        let (base_url, asked) = provider_that_takes("live");
        let ask = |found: Option<&'static str>| {
            let mut client = api::ProviderClient::Anthropic(
                api::AnthropicClient::from_auth(api::AuthSource::BearerToken("lapsed".to_string()))
                    .with_base_url(base_url.clone()),
            );
            let request = api::MessageRequest {
                model: "claude-opus-5-5".to_string(),
                max_tokens: 1_024,
                messages: vec![api::InputMessage::user_text(ASK)],
                system: None,
                tools: None,
                tool_choice: None,
                stream: false,
                thinking: None,
                output_config: None,
                effort: None,
                effort_band_ceiling: None,
            };
            let answer = api::sync_bridge::run_blocking(answer_on_a_live_login(
                &mut client,
                &request,
                |refused| async move {
                    assert_eq!(refused.as_deref(), Some("lapsed"));
                    found.map(|bearer| api::AuthSource::BearerToken(bearer.to_string()))
                },
            ));
            let asked = std::mem::take(&mut *asked.lock().expect("bearers")).join(" ");
            (answer.map(|_| "advice").map_err(|error| error.is_unauthorized()), asked)
        };

        assert_eq!(ask(Some("live")), (Ok("advice"), "lapsed live".to_string()));
        assert_eq!(ask(None), (Err(true), "lapsed".to_string()));
        assert_eq!(ask(Some("lapsed-too")), (Err(true), "lapsed lapsed-too".to_string()));
    }

    /// An advisor that holds the connection open with no answer does not
    /// hold the calling turn: past the deadline the call fails and the turn
    /// goes on (review t-147804, 4).
    #[test]
    fn an_advisor_that_never_answers_gives_up_at_the_deadline() {
        let started = std::time::Instant::now();
        let answer = within(
            std::time::Duration::from_millis(50),
            None,
            std::future::pending::<Result<(), String>>(),
        );
        assert!(matches!(&answer, Err(text) if text.contains("no answer within")), "{answer:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "it gave up near the deadline");
    }

    #[test]
    fn an_advisor_aborts_when_tool_cancel_signal_fires() {
        let signal = runtime::ToolCancelSignal::new();
        let watch = signal.watch();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            signal.cancel_running_tools();
        });
        let started = std::time::Instant::now();
        let answer = within(
            std::time::Duration::from_secs(30),
            Some(watch),
            std::future::pending::<Result<(), String>>(),
        );
        let _ = trigger.join();
        assert!(matches!(&answer, Err(text) if text.contains("cancelled")), "{answer:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn advisor_effort_scales_with_difficulty_and_caps_non_stream_tokens() {
        let low_diff = api::BandDifficulty::default();
        let one_signal = api::BandDifficulty { heavy_intent: true, ..Default::default() };
        let two_signals = api::BandDifficulty {
            heavy_intent: true,
            large_context: true,
            long_ask: false,
        };
        let model = "claude-opus-4-6";
        assert_eq!(resolve_advisor_effort(None, model, low_diff), Some(api::EffortLevel::Low));
        assert_eq!(resolve_advisor_effort(Some("  "), model, low_diff), Some(api::EffortLevel::Low));
        assert_eq!(resolve_advisor_effort(Some("auto"), model, low_diff), Some(api::EffortLevel::Low));
        assert_eq!(resolve_advisor_effort(None, model, one_signal), Some(api::EffortLevel::Medium));
        assert_eq!(resolve_advisor_effort(None, model, two_signals), Some(api::EffortLevel::High));
        assert_eq!(resolve_advisor_effort(Some("smart"), model, one_signal), Some(api::EffortLevel::Medium));
        assert_eq!(resolve_advisor_effort(Some("off"), model, two_signals), None);
        assert_eq!(resolve_advisor_effort(Some("none"), model, two_signals), None);
        assert_eq!(resolve_advisor_effort(Some("max"), model, low_diff), Some(api::EffortLevel::Max));
        assert_eq!(resolve_advisor_effort(Some("low"), model, two_signals), Some(api::EffortLevel::Low));

        let (adaptive_thinking, adaptive_max) =
            advisor_thinking_and_max_tokens("claude-opus-4-6", Some(api::EffortLevel::High));
        assert_eq!(adaptive_thinking, None);
        assert!(adaptive_max <= ADVISOR_NON_STREAM_MAX_TOKENS);

        let (legacy_low, low_max) =
            advisor_thinking_and_max_tokens("claude-opus-4-1", Some(api::EffortLevel::Low));
        let (legacy_med, med_max) =
            advisor_thinking_and_max_tokens("claude-opus-4-1", Some(api::EffortLevel::Medium));
        let (legacy_high, high_max) =
            advisor_thinking_and_max_tokens("claude-opus-4-1", Some(api::EffortLevel::High));
        let low_b = legacy_low.and_then(|t| t.budget_tokens).expect("low budget");
        let med_b = legacy_med.and_then(|t| t.budget_tokens).expect("med budget");
        let high_b = legacy_high.and_then(|t| t.budget_tokens).expect("high budget");
        assert!(low_b < med_b && med_b < high_b, "{low_b} < {med_b} < {high_b}");
        assert!(low_max > low_b && med_max > med_b && high_max > high_b);

        let (legacy_max_thinking, legacy_max) =
            advisor_thinking_and_max_tokens("claude-opus-4-1", Some(api::EffortLevel::Max));
        let budget = legacy_max_thinking.and_then(|t| t.budget_tokens).expect("legacy budget");
        assert!(legacy_max > budget, "max_tokens ({legacy_max}) must exceed budget_tokens ({budget})");
    }

    #[test]
    fn advisor_difficulty_strips_ask_tail_and_counts_tool_trace() {
        let user_msg = |text: &str| api::InputMessage {
            role: "user".to_string(),
            content: vec![api::InputContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            thought_signature: None,
            reasoning_replay: None,
        };
        let simple = vec![user_msg("hi"), user_msg(ASK)];
        assert_eq!(advisor_difficulty(&simple), api::BandDifficulty::default());

        let heavy = vec![user_msg("아키텍처 분석해줘"), user_msg(ASK)];
        assert_eq!(
            advisor_difficulty(&heavy),
            api::BandDifficulty { heavy_intent: true, ..Default::default() }
        );

        let long_ask = vec![user_msg(&"x".repeat(601)), user_msg(ASK)];
        assert_eq!(
            advisor_difficulty(&long_ask),
            api::BandDifficulty { long_ask: true, ..Default::default() }
        );

        let big_trace = vec![
            user_msg("아키텍처 분석해줘"),
            api::InputMessage {
                role: "user".to_string(),
                content: vec![api::InputContentBlock::ToolResult {
                    tool_use_id: "t1".to_string(),
                    content: vec![api::ToolResultContentBlock::Text {
                        text: "z".repeat(ADVISOR_LARGE_TRACE_CHARS + 1),
                    }],
                    is_error: false,
                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            },
            user_msg(ASK),
        ];
        let diff = advisor_difficulty(&big_trace);
        assert!(diff.heavy_intent && diff.large_context, "{diff:?}");
        assert_eq!(resolve_advisor_effort(None, "claude-opus-4-6", diff), Some(api::EffortLevel::High));

        let mut session_msgs = vec![ConversationMessage::user_text("아키텍처 분석해줘"), call("a1", ADVISOR)];
        answer_pending_calls(&mut session_msgs);
        let carried = carried_calls(session_msgs, &[], "claude-opus-4-6");
        let wire = runtime::convert_messages_for(&carried, runtime::WireTarget::for_model("claude-opus-4-6"));
        let wired_diff = advisor_difficulty(&wire);
        assert!(wired_diff.heavy_intent, "wire ToolResult(ASKED) must not mask real prompt: {wired_diff:?}");
    }

    #[test]
    fn a_turn_counts_its_own_advice_since_the_persons_last_message() {
        let messages = vec![
            ConversationMessage::user_text("first"),
            call("a1", ADVISOR),
            ConversationMessage::tool_result("a1", ADVISOR, "advice", false),
            ConversationMessage::user_text("second"),
            call("r1", "read_file"),
            ConversationMessage::tool_result("r1", "read_file", "text", false),
            call("a2", ADVISOR),
            ConversationMessage::tool_result("a2", ADVISOR, "advice", false),
            call("a3", ADVISOR),
        ];
        assert_eq!(calls_this_turn(&messages), 2, "the last turn's two, not the first turn's");
    }

    #[test]
    fn past_the_persons_limit_a_call_is_told_and_the_turn_goes_on() {
        let dir = std::env::temp_dir().join(format!("zo-advisor-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let transcript = dir.join("cap.session.jsonl");
        let mut session = Session::new();
        for message in [
            ConversationMessage::user_text("do it"),
            call("a1", ADVISOR),
            ConversationMessage::tool_result("a1", ADVISOR, "advice", false),
            call("a2", ADVISOR),
        ] {
            session.push_message(message).expect("push");
        }
        session.save_to_path(&transcript).expect("save");
        let ctx = ToolContext::new();
        ctx.set_active_model("sample/main");
        ctx.set_advisor_model(Some(crate::HelperModel { model: "sample/main".into(), effort: None }));
        ctx.set_advisor_max_calls_per_turn(Some(1));
        ctx.install_fork_source(crate::ForkSource {
            transcript,
            system_prompt: vec!["system".into()],
            tools: Vec::new(),
        });
        assert!(matches!(run_advisor(&ctx), Err(ToolError::Declined(text)) if text == CAP_REACHED));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two calls of one batch under a limit of one: both read the same
    /// conversation, and the first is asked while the second is told — each
    /// counts the calls before it, not its sibling (review t-147804, 7).
    #[test]
    fn two_calls_of_one_batch_count_in_the_order_they_run() {
        let dir = std::env::temp_dir().join(format!("zo-advisor-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let transcript = dir.join("batch.session.jsonl");
        let mut session = Session::new();
        let both = ConversationMessage::assistant(
            ["a1", "a2"]
                .into_iter()
                .map(|id| ContentBlock::ToolUse { id: id.to_string(), name: ADVISOR.to_string(), input: "{}".to_string() })
                .collect(),
        );
        for message in [ConversationMessage::user_text("do it"), both] {
            session.push_message(message).expect("push");
        }
        session.save_to_path(&transcript).expect("save");
        // No model asking: a call that passes the limit stops right after it.
        let ctx = ToolContext::new();
        ctx.set_advisor_model(Some(crate::HelperModel { model: "sample/advisor".into(), effort: None }));
        ctx.set_advisor_max_calls_per_turn(Some(1));
        ctx.install_fork_source(crate::ForkSource { transcript, system_prompt: vec!["system".into()], tools: Vec::new() });
        let capped = |result: Result<String, ToolError>| matches!(result, Err(ToolError::Declined(text)) if text == CAP_REACHED);
        assert!(!capped(run_advisor(&ctx)), "the first of the batch is within the limit");
        assert!(capped(run_advisor(&ctx)), "the second is past it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_call_carried_by_capability_invoke_is_asked_and_counted() {
        let carried = ConversationMessage::assistant(vec![ContentBlock::ToolUse {
            id: "c1".to_string(),
            name: core_types::tool_names::CAPABILITY_INVOKE.to_string(),
            input: json!({"name": ADVISOR, "input": {}}).to_string(),
        }]);
        let mut messages = vec![ConversationMessage::user_text("do it"), carried, call("r1", "read_file")];
        assert_eq!(calls_this_turn(&messages), 1);
        answer_pending_calls(&mut messages);
        let answers: Vec<(&str, &str)> = messages
            .iter()
            .flat_map(|message| &message.blocks)
            .filter_map(|block| match block {
                ContentBlock::ToolResult { tool_use_id, output, .. } => Some((tool_use_id.as_str(), output.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(answers, vec![("c1", ASKED), ("r1", STILL_RUNNING)]);
        assert!(
            matches!(messages.last(), Some(message) if message.role == MessageRole::User
                && matches!(&message.blocks[..], [ContentBlock::Text { text }] if text == ASK)),
            "the ask is the person's message after the answers"
        );
    }

    #[test]
    fn the_advisors_request_answers_the_callers_own_call_with_the_ask_and_drops_the_tool() {
        let tools = vec![
            api::ToolDefinition { name: "read_file".into(), description: None, input_schema: json!({"type": "object"}) },
        ];
        let mut messages = vec![ConversationMessage::user_text("do it"), call("a1", ADVISOR)];
        answer_pending_calls(&mut messages);
        let carried = carried_calls(messages, &tools, "gpt-sample");
        let text: Vec<&str> = carried
            .iter()
            .flat_map(|message| &message.blocks)
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                ContentBlock::ToolResult { output, .. } => Some(output.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            text.iter().any(|text| text.contains("You are now the advisor")),
            "the ask reaches the advisor: {text:?}"
        );
        assert!(
            !carried.iter().flat_map(|message| &message.blocks).any(
                |block| matches!(block, ContentBlock::ToolUse { name, .. } if name == ADVISOR)
            ),
            "a strict provider is sent no call of a tool its request does not define"
        );
    }

    fn tool_use(id: &str, name: &str) -> ContentBlock {
        ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input: "{}".to_string(),
        }
    }

    fn carried_advisor_use(id: &str) -> ContentBlock {
        ContentBlock::ToolUse {
            id: id.to_string(),
            name: core_types::tool_names::CAPABILITY_INVOKE.to_string(),
            input: json!({"name": ADVISOR, "input": {}}).to_string(),
        }
    }

    fn wire_tool_results(message: &api::InputMessage) -> Vec<(&str, &str, bool)> {
        message
            .content
            .iter()
            .filter_map(|block| match block {
                api::InputContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                    ..
                } => {
                    let text = content
                        .iter()
                        .find_map(|part| match part {
                            api::ToolResultContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .unwrap_or("");
                    Some((tool_use_id.as_str(), text, *is_error))
                }
                _ => None,
            })
            .collect()
    }

    fn wire_tool_use_ids(message: &api::InputMessage) -> Vec<&str> {
        message
            .content
            .iter()
            .filter_map(|block| match block {
                api::InputContentBlock::ToolUse { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    fn anthropic_wire(messages: Vec<ConversationMessage>) -> Vec<api::InputMessage> {
        let tools = vec![
            api::ToolDefinition {
                name: "read_file".into(),
                description: None,
                input_schema: json!({"type": "object"}),
            },
            api::ToolDefinition {
                name: "bash".into(),
                description: None,
                input_schema: json!({"type": "object"}),
            },
        ];
        let carried = carried_calls(messages, &tools, "claude-opus-4-6");
        runtime::convert_messages_for(
            &carried,
            runtime::WireTarget::for_model("claude-opus-4-6"),
        )
    }

    #[test]
    fn interrupted_historical_tool_uses_are_sealed_before_next_user_message() {
        let mut messages = vec![
            ConversationMessage::user_text("first prompt"),
            ConversationMessage::assistant(vec![
                tool_use("ok_read", "read_file"),
                tool_use("miss_bash", "bash"),
                carried_advisor_use("miss_advisor"),
            ]),
            ConversationMessage::tool_result("ok_read", "read_file", "preserved real output", false),
            ConversationMessage::user_text("resume after interrupt"),
            ConversationMessage::assistant(vec![
                tool_use("cur_advisor", ADVISOR),
                tool_use("cur_read", "read_file"),
            ]),
        ];

        answer_pending_calls(&mut messages);
        let wire = anthropic_wire(messages);

        assert_eq!(
            wire.len(),
            7,
            "expected [user, asst, sealed-results, user, asst, cur-results, ask]"
        );
        assert_eq!(wire[1].role, "assistant");
        assert_eq!(wire_tool_use_ids(&wire[1]), vec!["ok_read", "miss_bash", "miss_advisor"]);

        assert_eq!(wire[2].role, "user");
        let past_results = wire_tool_results(&wire[2]);
        assert_eq!(
            past_results.len(),
            3,
            "all three historical results must sit in one user message: {past_results:?}"
        );
        assert_eq!(past_results[0], ("ok_read", "preserved real output", false));
        for &(id, text, is_error) in &past_results[1..] {
            assert!(is_error, "interrupted historical call {id} must be is_error=true");
            assert_ne!(text, ASKED, "interrupted historical call {id} must not be marked ASKED");
            assert_ne!(
                text, STILL_RUNNING,
                "interrupted historical call {id} must not be marked STILL_RUNNING"
            );
        }
        assert_eq!(
            past_results.iter().map(|&(id, _, _)| id).collect::<Vec<_>>(),
            vec!["ok_read", "miss_bash", "miss_advisor"]
        );

        let all_result_ids: Vec<&str> = wire
            .iter()
            .flat_map(wire_tool_results)
            .map(|(id, _, _)| id)
            .collect();
        for historical_id in ["ok_read", "miss_bash", "miss_advisor"] {
            assert_eq!(
                all_result_ids.iter().filter(|&&id| id == historical_id).count(),
                1,
                "historical result {historical_id} must appear once across the wire request: {all_result_ids:?}"
            );
        }

        assert_eq!(wire[3].role, "user");
        assert!(matches!(
            wire[3].content.as_slice(),
            [api::InputContentBlock::Text { text, .. }] if text == "resume after interrupt"
        ));
        assert_eq!(wire[4].role, "assistant");
        assert_eq!(wire_tool_use_ids(&wire[4]), vec!["cur_advisor", "cur_read"]);
        assert_eq!(wire[5].role, "user");
        assert_eq!(
            wire_tool_results(&wire[5]),
            vec![("cur_advisor", ASKED, false), ("cur_read", STILL_RUNNING, false)]
        );
        assert_eq!(wire[6].role, "user");
        assert!(matches!(
            wire[6].content.as_slice(),
            [api::InputContentBlock::Text { text, .. }] if text == ASK
        ));
    }

    #[test]
    fn historical_unanswered_advisor_does_not_lower_turn_cap() {
        let dir = tempfile::tempdir().expect("dir");
        let transcript = dir.path().join("interrupted-cap.session.jsonl");
        let mut session = Session::new();
        let interrupted_prev = ConversationMessage::assistant(vec![
            tool_use("prev_ok", "read_file"),
            carried_advisor_use("prev_advisor"),
        ]);
        for message in [
            ConversationMessage::user_text("first"),
            interrupted_prev,
            ConversationMessage::tool_result("prev_ok", "read_file", "ok", false),
            ConversationMessage::user_text("resume"),
            call("turn_a1", ADVISOR),
            ConversationMessage::tool_result("turn_a1", ADVISOR, "advice", false),
            call("turn_a2", ADVISOR),
        ] {
            session.push_message(message).expect("push");
        }
        assert_eq!(calls_this_turn(&session.messages), 2);
        assert_eq!(
            unanswered_calls(&session.messages),
            1,
            "a historical unanswered advisor call must not inflate this turn's unanswered count"
        );
        session.save_to_path(&transcript).expect("save");
        let ctx = ToolContext::new();
        ctx.set_advisor_model(Some(crate::HelperModel {
            model: "sample/advisor".into(),
            effort: None,
        }));
        ctx.set_advisor_max_calls_per_turn(Some(1));
        ctx.install_fork_source(crate::ForkSource {
            transcript,
            system_prompt: vec!["system".into()],
            tools: Vec::new(),
        });
        assert!(
            matches!(run_advisor(&ctx), Err(ToolError::Declined(text)) if text == CAP_REACHED),
            "second advisor call of this turn must still hit the cap of 1"
        );
    }

    #[test]
    fn reused_historical_tool_id_does_not_mask_current_turn_call() {
        let mut answered_earlier = vec![
            ConversationMessage::user_text("turn 1"),
            ConversationMessage::assistant(vec![tool_use("dup_id", "bash")]),
            ConversationMessage::tool_result("dup_id", "bash", "old bash output", false),
            ConversationMessage::user_text("turn 2"),
            ConversationMessage::assistant(vec![
                tool_use("dup_id", ADVISOR),
                tool_use("cur_read", "read_file"),
            ]),
        ];
        assert_eq!(unanswered_calls(&answered_earlier), 1);
        answer_pending_calls(&mut answered_earlier);
        let wire = anthropic_wire(answered_earlier);
        assert_eq!(wire.len(), 7);
        assert_eq!(wire_tool_results(&wire[2]), vec![("dup_id", "old bash output", false)]);
        assert_eq!(
            wire_tool_results(&wire[5]),
            vec![("dup_id", ASKED, false), ("cur_read", STILL_RUNNING, false)]
        );

        let mut interrupted_advisor_earlier = vec![
            ConversationMessage::user_text("turn 1"),
            ConversationMessage::assistant(vec![carried_advisor_use("dup_adv")]),
            ConversationMessage::user_text("turn 2"),
            ConversationMessage::assistant(vec![
                tool_use("dup_adv", "read_file"),
                tool_use("cur_adv", ADVISOR),
            ]),
        ];
        assert_eq!(unanswered_calls(&interrupted_advisor_earlier), 1);
        answer_pending_calls(&mut interrupted_advisor_earlier);
        let wire_second = anthropic_wire(interrupted_advisor_earlier);
        assert_eq!(wire_second.len(), 7);
        let sealed = wire_tool_results(&wire_second[2]);
        assert_eq!(sealed.len(), 1);
        assert_eq!(sealed[0].0, "dup_adv");
        assert!(sealed[0].2, "historical interrupted advisor must be sealed with is_error=true");
        assert_ne!(sealed[0].1, ASKED);
        assert_eq!(
            wire_tool_results(&wire_second[5]),
            vec![("dup_adv", STILL_RUNNING, false), ("cur_adv", ASKED, false)]
        );
    }

    #[test]
    fn same_turn_earlier_interrupted_batch_is_sealed_before_next_assistant() {
        let mut messages = vec![
            ConversationMessage::user_text("single turn"),
            ConversationMessage::assistant(vec![
                tool_use("batch1_ok", "read_file"),
                tool_use("batch1_miss", "bash"),
            ]),
            ConversationMessage::tool_result("batch1_ok", "read_file", "first batch output", false),
            ConversationMessage::assistant(vec![
                tool_use("batch2_adv", ADVISOR),
                tool_use("batch2_read", "read_file"),
            ]),
        ];

        answer_pending_calls(&mut messages);
        let wire = anthropic_wire(messages);

        assert_eq!(wire.len(), 6);
        assert_eq!(wire[1].role, "assistant");
        assert_eq!(wire_tool_use_ids(&wire[1]), vec!["batch1_ok", "batch1_miss"]);
        assert_eq!(wire[2].role, "user");
        let first_batch_results = wire_tool_results(&wire[2]);
        assert_eq!(first_batch_results.len(), 2);
        assert_eq!(first_batch_results[0], ("batch1_ok", "first batch output", false));
        assert_eq!(first_batch_results[1].0, "batch1_miss");
        assert!(
            first_batch_results[1].2,
            "earlier interrupted call in same turn must be sealed as error"
        );
        assert_ne!(first_batch_results[1].1, STILL_RUNNING);
        assert_eq!(wire[3].role, "assistant");
        assert_eq!(wire_tool_use_ids(&wire[3]), vec!["batch2_adv", "batch2_read"]);
        assert_eq!(wire[4].role, "user");
        assert_eq!(
            wire_tool_results(&wire[4]),
            vec![("batch2_adv", ASKED, false), ("batch2_read", STILL_RUNNING, false)]
        );
        assert_eq!(wire[5].role, "user");
        assert!(matches!(
            wire[5].content.as_slice(),
            [api::InputContentBlock::Text { text, .. }] if text == ASK
        ));
    }
}
