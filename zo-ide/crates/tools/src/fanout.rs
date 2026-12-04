//! Automatic multi-agent fan-out — host-callable stages 2 (decompose) and 3
//! (run engine).
//!
//! The live-turn seam (`run_live_turn_with_images`) uses these to split a broad
//! request into independent subtasks and run them through the existing
//! `SpawnMultiAgent` engine *without the model emitting a `tool_use`*. They reuse
//! the model-driven primitives (`execute_agent_with_parent_model_and_hooks`,
//! `wait_for_agent_completions`, `run_spawn_multi_agent`) so sub-agents inherit
//! the parent provider and then apply the same smart model routing as the manual
//! path, share the rate-limit semaphore, and flow through the same completion
//! plumbing.
//!
//! **Blocking contract.** Both functions block until their agents finish. The
//! caller MUST invoke them inside `tokio::task::spawn_blocking` — the
//! `is_long_running` routing that keeps the
//! TUI render loop ticking applies only to model-driven tool dispatch, not to a
//! host-initiated call.
//!
//! **Permission contract.** `run_fanout_spawn_with_timeout_and_hooks` runs agents unconditionally.
//! `SpawnMultiAgent` requires `DangerFullAccess`, so the caller MUST gate on
//! that mode first (the seam does). This keeps fan-out fail-closed without
//! threading a `PermissionEnforcer` across the `spawn_blocking` boundary.

use std::time::Duration;

use serde_json::{json, Value};

use crate::error::ToolError;
use crate::model_home::ModelHome;
use crate::misc_tools::{
    execute_agent_with_parent_model_and_hooks, run_spawn_multi_agent_with_timeout_and_hooks,
    wait_for_agent_completions, AgentInput, SpawnMultiAgentInput, AGENT_MODEL_ENV,
};

/// One decomposed subtask: a short role label and the self-contained prompt the
/// parallel sub-agent runs.
#[derive(Debug, Clone)]
pub struct FanoutSubtask {
    pub role: String,
    pub prompt: String,
}

/// Upper bound on decomposed subtasks — keeps fan-out within the
/// `SpawnMultiAgent` agent cap and bounds the token spend of an auto-fan-out.
pub const MAX_FANOUT_SUBTASKS: usize = 4;

/// The narrowest split that is actually a split: one agent is delegation, not
/// breadth. Anchors the low end of the width band [`fanout_width_for`]
/// projects difficulty onto.
pub const MIN_FANOUT_SUBTASKS: usize = 2;

/// The complexity ranks that justify breadth, in ascending order. This is the
/// LADDER the width derivation walks, not a lookup table: adding a rank
/// between these two automatically gives it the interpolated width, and
/// removing one re-derives the rest. Ranks below it
/// ([`RouteTaskComplexity::Trivial`]/`Small`) are excluded by construction —
/// they get no width at all, because splitting work that one agent finishes
/// in a few tool calls spends more on coordination than the split saves.
const FANOUT_COMPLEXITY_LADDER: &[runtime::RouteTaskComplexity] = &[
    runtime::RouteTaskComplexity::Medium,
    runtime::RouteTaskComplexity::Large,
];

/// How many agents a fan-out for this task difficulty should spawn — `None`
/// when the difficulty says not to fan out at all.
///
/// DERIVED, not chosen: the width band is `[MIN_FANOUT_SUBTASKS,
/// MAX_FANOUT_SUBTASKS]` (2 because a one-way "split" is delegation, and the
/// existing spawn cap at the top), and a task's position on
/// `FANOUT_COMPLEXITY_LADDER` is projected linearly onto it. With today's
/// two-rank ladder that is Medium → 2, Large → 4; a new rank in between
/// would interpolate rather than need a new number.
///
/// `Trivial`/`Small` return `None` — a difficulty VETO, deliberately stronger
/// than a narrow width: when the shape classifier says breadth but the
/// difficulty classifier says the whole task is small, the cheaper verdict
/// wins and the turn stays solo. `Unknown` takes the band floor: an
/// unclassified turn spends the least a fan-out can spend, never the most.
#[must_use]
pub fn fanout_width_for(complexity: runtime::RouteTaskComplexity) -> Option<usize> {
    let rank = match complexity {
        runtime::RouteTaskComplexity::Trivial | runtime::RouteTaskComplexity::Small => {
            return None
        }
        runtime::RouteTaskComplexity::Unknown => 0,
        other => FANOUT_COMPLEXITY_LADDER
            .iter()
            .position(|rung| *rung == other)?,
    };
    let span = FANOUT_COMPLEXITY_LADDER.len().saturating_sub(1).max(1);
    let reach = MAX_FANOUT_SUBTASKS.saturating_sub(MIN_FANOUT_SUBTASKS);
    Some((MIN_FANOUT_SUBTASKS + rank * reach / span).min(MAX_FANOUT_SUBTASKS))
}

/// Result collection window for automatic pre-analysis. This is intentionally
/// shorter than manual `SpawnMultiAgent`: pre-analysis is preliminary context,
/// not a reason to hold the foreground turn for twenty minutes.
pub const AUTO_FANOUT_DECOMPOSE_TIMEOUT: Duration = Duration::from_secs(15);
pub const AUTO_FANOUT_AGENT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Stage 2 — decompose `user_text` into at most `width` independent parallel
/// subtasks on a cheap model chosen for the active provider (see
/// `decompose_model`), for a caller that has already settled the width (the
/// host prelude, whose ladder may honor an explicit parallel request below the
/// difficulty veto). Returns fewer than two subtasks when the task does not
/// split cleanly or decomposition fails. BLOCKING — run inside `spawn_blocking`.
/// `registry` is the spawning session's agent registry (t-2511): the host
/// prelude passes its context's handle so the decomposition agent lands in
/// the session's store; `None` is the bare/test fallback.
#[allow(clippy::too_many_arguments)] // one more handle beside the parent's hooks and session id
pub fn decompose_for_fanout_with_width(
    user_text: &str,
    parent_model: Option<&str>,
    timeout: Duration,
    hook_config: Option<&runtime::RuntimeHookConfig>,
    parent_session_id: Option<&str>,
    registry: Option<std::sync::Arc<crate::AgentRegistry>>,
    width: usize,
) -> Vec<FanoutSubtask> {
    // `resolve_agent_model` ignores the per-agent `model` field and honours the
    // `parent_model` we pass, so the decompose model is whatever `decompose_model`
    // selects for the active provider — never a hardcoded Claude id dialed out to
    // a non-Anthropic one.
    let model = decompose_model(parent_model);
    // StructuredOutput is reliable on Anthropic, but forcing it on some OpenAI
    // models (e.g. gpt-5.5-fast) yields an empty stream ("assistant stream
    // produced no content"). Plain-text sub-agents work on every provider, so for
    // non-Anthropic models we ask for a JSON object in the reply text and parse
    // it instead of forcing the tool.
    //
    // The agent actually runs on `ZO_AGENT_MODEL` when that override is set
    // (`resolve_agent_model` honours it before the parent), so the structured
    // decision must follow the *effective* run model — otherwise an override to a
    // GPT model gets StructuredOutput forced on it and returns empty (BUG-R15).
    let effective_model = non_empty_env(AGENT_MODEL_ENV).unwrap_or_else(|| model.clone());
    let structured = is_anthropic_model(&effective_model);
    let input = AgentInput {
        launch: crate::misc_tools::agent_tools::ledger::Launch::default(),
        fork_source: None,
        allow_cross_provider: false,
        description: "fan-out decomposition".to_string(),
        prompt: decompose_prompt(user_text, structured, width),
        registry,
        // Micro-prompt harness: this one-shot classification runs on a cheap
        // model outside the parent's cache namespace, so the full system
        // prompt would be pure re-billed weight (see `classifier` in
        // subagent_profile).
        subagent_type: Some("classifier".to_string()),
        name: Some("decompose".to_string()),
        addressable_name: None,
        model: None,
        cwd: None,
        schema: structured.then(decompose_schema),
        workflow_member: false,
        one_shot: false,
        plan_shape: None,
        route_tax: Some(runtime::RouteTaxCall::Decompose),
        background: Some(false),
        // Micro-prompt classifier harness (no workspace tools); the spawn
        // clamp is not threaded through this internal helper path.
        parent_permission_mode: None,
        parent_session_id: parent_session_id.map(str::to_string),
        tool_call_id: None,
        mcp_passthrough: None,
        api_concurrency: None,
        time_budget: Some(timeout),
        prior_failures: 0,
        route_reason: None,
        route_role: None,
        route_complexity: None,
        route_risk: None,
        route_source: None,
        route_probe_confidence: None,
        route_model: None,
        route_fallback_models: Vec::new(),
        route_effort: None,
        judged_agent: None,
        verify_loop: None,
        sees: Vec::new(),
        sidekick: false,
    };
    let Ok(output) =
        execute_agent_with_parent_model_and_hooks(input, Some(&model), None, hook_config)
    else {
        return Vec::new();
    };
    let Some(completion) = wait_for_agent_completions(&[output.agent_id], timeout)
        .into_iter()
        .next()
    else {
        return Vec::new();
    };
    // Prefer the captured `StructuredOutput` input (Anthropic); otherwise parse a
    // JSON object out of the reply text (non-Anthropic, and a salvage path when a
    // structured reply came back empty).
    completion
        .structured
        .map(|value| parse_subtasks(&value, width))
        .filter(|subtasks| !subtasks.is_empty())
        .or_else(|| {
            completion
                .result
                .as_deref()
                .map(|text| parse_subtasks_from_text(text, width))
        })
        .unwrap_or_default()
}

/// The JSON schema the `StructuredOutput` decomposition (Anthropic path) answers
/// in: `{ "subtasks": [{ "role", "prompt" }] }`.
fn decompose_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "subtasks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "role": {
                            "type": "string",
                            "description": "2-4 word label for this slice (e.g. 'api layer')"
                        },
                        "prompt": {
                            "type": "string",
                            "description": "self-contained instruction for one agent"
                        }
                    },
                    "required": ["role", "prompt"]
                }
            }
        },
        "required": ["subtasks"]
    })
}

/// The decomposition prompt. `structured` selects the reply contract: the
/// `StructuredOutput` tool (Anthropic) or a raw JSON object in the text reply
/// (every other provider, where forcing the tool yields no content).
fn decompose_prompt(user_text: &str, structured: bool, width: usize) -> String {
    let reply = if structured {
        "Reply via the StructuredOutput tool exactly once with {\"subtasks\":[{\"role\":\"label\",\"prompt\":\"instruction\"}]}. \
         An empty answer is {\"subtasks\":[]}, never {\"output\":[]}. Do not narrate the tool contract or add prose before or after it."
    } else {
        "Reply with ONLY a single JSON object and NOTHING else — no prose, no markdown fences, \
         and do NOT call any tools. Shape: \
         {\"subtasks\":[{\"role\":\"2-4 word label\",\"prompt\":\"self-contained instruction\"}]}. \
         If it does not split cleanly, reply {\"subtasks\":[]}."
    };
    format!(
        "Split the user's task into AT MOST {width} INDEPENDENT subtasks that can run in \
         parallel with no shared mutable state — split by different files, layers, or angles of analysis. \
         Read-only analyses may inspect the same repository independently. For migration or architecture \
         reviews, identifying the current architecture, evaluating target designs, and assessing migration \
         risks are independent investigation angles, even when they all first read the code. \
         Resolve 'this' and similar references using CURRENT PROJECT and RECENT CONVERSATION when supplied. \
         The planner has no workspace tools; the analysis agents can discover the code themselves. \
         Missing file names alone do not prevent a split. Include the project path and relevant reference \
         context in each subtask; never invent code facts. \
         Each subtask's `prompt` must be fully self-contained: the agent running it sees ONLY that \
         prompt, not the original task. If the task does not split cleanly into independent parallel \
         work, return an empty list. Write each subtask as bounded analysis: ask for the key \
         findings and `file:line` evidence, and tell the agent to stop tool calls once it has \
         enough evidence instead of exhaustively searching the repository. {reply}\n\nUSER TASK:\n{user_text}"
    )
}

/// Parse subtasks from a free-text reply containing a JSON object (the
/// non-Anthropic path). Extracts the first balanced `{...}` so prose or markdown
/// fences around it do not defeat parsing, then reuses [`parse_subtasks`]. An
/// unparseable reply yields an empty list — the caller's graceful fallback.
fn parse_subtasks_from_text(text: &str, width: usize) -> Vec<FanoutSubtask> {
    extract_json_object(text)
        .and_then(|object| serde_json::from_str::<Value>(object).ok())
        .map(|value| parse_subtasks(&value, width))
        .unwrap_or_default()
}

/// The first balanced JSON object substring in `text`, or `None`. String-aware so
/// a `{`/`}` inside a JSON string value does not end the scan early; tolerant of
/// prose or markdown JSON fences around the object.
fn extract_json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (offset, byte) in text.bytes().enumerate().skip(start) {
        if escaped {
            escaped = false;
        } else if in_str {
            match byte {
                b'\\' => escaped = true,
                b'"' => in_str = false,
                _ => {}
            }
        } else {
            match byte {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&text[start..=offset]);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Read an env var, returning `Some(trimmed)` only when it is set and non-blank.
fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The model the decomposition agent runs on. Decomposition is one cheap
/// reply, so it goes to the Fast-tier model of the provider the session runs
/// on, as the connected catalog ranks it (see [`fast_tier_model`]) — the same
/// rule for every provider, no per-family literal. A session whose provider
/// has no Fast tier that is its own runs it on the session's model: a
/// provider is never dialled with another company's model id, and what a
/// session sends never goes to an account the session is not on. A parentless
/// call (a bare harness) triages for the catalog's Anthropic head.
///
/// A model a person's own provider serves is such a session, and so is a name
/// the catalog does not know — whatever built-in provider the wire one speaks
/// or the logins the machine holds would read them as. Until v1.1.145 both
/// were given that provider's catalog model, dialled on that provider's
/// account: a session on a person's own endpoint sent its over-cap tool
/// output and the request it was asked to split to OpenAI.
pub(crate) fn decompose_model(parent_model: Option<&str>) -> String {
    fast_tier_model(parent_model).unwrap_or_else(|| session_model(parent_model).to_string())
}

/// The model a session is on, as its caller names it; a bare harness that
/// names none stands on the catalog's Anthropic head.
fn session_model(parent_model: Option<&str>) -> &str {
    parent_model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or(api::ANTHROPIC_LATEST_MODEL_ALIAS)
}

/// The Fast-tier model of the provider `parent_model` runs on, or `None`
/// where that provider has no Fast tier that is its own. [`decompose_model`]
/// answers with the parent itself there; a caller that may only ask a fast
/// model — one that hands over more than a short question, or was promised
/// the session's provider's fast model and no other — asks this.
///
/// The provider is where the session's requests go ([`crate::model_home`]),
/// read in the order the session's client is built. The catalog comes first:
/// a row the person wrote, or a `<catalog key>/<id>` selection, is on the
/// provider it names whatever the id reads as. Until v1.1.147 the id was
/// read, so a session spelled `openai/gemini-…` folded and split on Google's
/// fast model, and one on a row written under Google had no fast model.
///
/// A model a person's own provider serves (`<provider>/<model>`, or an id it
/// declares — which may be spelled like a built-in family's, `gpt-…` or
/// `claude-…`) has the fast model that provider's row names for it
/// (`fast_model`), and `None` where the row names none: the provider speaks
/// the wire a built-in provider speaks, and a pick off the catalog would be
/// that built-in provider's model, dialled on that provider's account — not
/// where the session's words went. `None` for a name nothing knows, which is
/// built for whichever login the machine holds.
///
/// "Where the session's requests go" is what its client was built by, not
/// what the catalog file says when this is asked
/// ([`crate::model_home::of_the_session`]): read from the file each time, a
/// row written while the session ran moved its folds to the provider the row
/// named, and left its own requests where they were.
pub(crate) fn fast_tier_model(parent_model: Option<&str>) -> Option<String> {
    let parent = session_model(parent_model);
    fast_tier_model_where(parent, &crate::model_home::of_the_session(parent))
}

/// [`fast_tier_model`] for a session whose home the caller holds itself: a
/// helper's context, told where the helper's own client was built to send.
pub(crate) fn fast_tier_model_where(parent: &str, home: &ModelHome) -> Option<String> {
    match home {
        ModelHome::BuiltIn(provider) => fast_tier_triage_model(parent, *provider),
        ModelHome::Own(_) => own_fast_model(parent, home),
        ModelHome::Unknown => None,
    }
}

/// The fast model the person named for the provider of theirs that serves
/// `parent` (`fast_model` in its `providers` row), by that provider's own
/// name for it ([`api::own_fast_model_ref`]: `<provider>/<id>`) — where that
/// name sends where `parent`'s requests go (`home`), read as a client for it
/// is built ([`crate::model_home::of_the_session`]).
///
/// The two part where the session is held to a provider that is no longer
/// the one serving its model: the row was replaced by another while the
/// session ran, and the session's own client still sends to the first. The
/// row's fast model is then the other provider's, and nobody is asked.
fn own_fast_model(parent: &str, home: &ModelHome) -> Option<String> {
    api::own_fast_model_ref(parent).filter(|named| crate::model_home::of_the_session(named) == *home)
}

/// Decomposition/triage's model, derived from the connected catalog instead
/// of a hardcoded per-family literal: the same-provider Fast-tier model with
/// the highest `release_rank` (the newest Fast-tier entry), via the SAME
/// `RouteRole::Fast` AUTO selector the smart router uses elsewhere — so a
/// GPT-5.6 (or any future) parent triages onto its provider's CURRENT fast
/// model instead of a literal frozen at whatever was newest when this file was
/// last edited (the GPT-5.3-era `gpt-5.3-codex-spark` staleness this
/// generalizes away from). Uses `model_inventory_from_authorized_providers`
/// (an explicit provider list), not `connected_model_inventory` (which probes
/// live credentials), so this stays a deterministic function of `parent_model`
/// and `provider` — no ambient environment/credential dependence, and
/// testable without faking connectivity.
///
/// `None` when the provider's catalog has no Fast-tier entry at all (or the
/// resolved route is the main-model fallback, i.e. no genuine Fast pick
/// exists) — the caller falls back to the pre-Phase-2 literal in that case.
fn fast_tier_triage_model(parent_model: &str, provider: api::ProviderKind) -> Option<String> {
    let inventory = runtime::model_inventory_from_authorized_providers(parent_model, &[provider], &[]);
    let request = runtime::RouteRequest::new(runtime::RouteRole::Fast, parent_model);
    let decision = runtime::route_model(&request, &inventory);
    // A genuine AUTO pick is either the normal winner (`AutoSelector`) or
    // Phase 5's deterministic exploration rotation over the SAME rung
    // (`Exploration`) — both are real Fast-tier catalog picks, unlike
    // `MainOnly` (no qualifying candidate at all, which must fall back to the
    // caller's pre-Phase-2 literal). `Exploration` was unreachable here before
    // Phase 5 landed (this fn builds its own single-provider, no-history
    // inventory/context, so a slot could never be set) but is wrong-by-
    // inspection if left unhandled now that the variant exists.
    matches!(
        decision.source,
        runtime::RouteDecisionSource::AutoSelector
            | runtime::RouteDecisionSource::Exploration
            | runtime::RouteDecisionSource::LearnedAdmission
    )
    .then_some(decision.resolved_model)
}

/// Whether the model the decomposition agent will run on is served by
/// Anthropic — the provider on which forcing `StructuredOutput` is reliable.
/// The provider is the catalog's answer for the id (aliases and dated
/// variants included), not a family substring.
fn is_anthropic_model(model: &str) -> bool {
    let raw = model.trim();
    !raw.is_empty() && api::detect_provider_kind(raw) == api::ProviderKind::Anthropic
}

/// Parse the decomposition agent's structured `{ "subtasks": [{role, prompt}] }`
/// reply, dropping malformed or empty-prompt entries and capping the count.
fn parse_subtasks(structured: &Value, width: usize) -> Vec<FanoutSubtask> {
    structured
        .get("subtasks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let role = item.get("role").and_then(Value::as_str)?.trim();
                    let prompt = item.get("prompt").and_then(Value::as_str)?.trim();
                    (!prompt.is_empty()).then(|| FanoutSubtask {
                        role: if role.is_empty() { "subtask" } else { role }.to_string(),
                        prompt: prompt.to_string(),
                    })
                })
                .take(width)
                .collect()
        })
        .unwrap_or_default()
}

/// Run fan-out while applying configured hooks to each spawned sub-agent.
/// `parent_permission_mode` clamps every member exactly as a model-invoked
/// `SpawnMultiAgent` clamps its members to the host's active mode; `None`
/// leaves the harness default.
/// `registry` is the spawning session's agent registry (t-2511); every member
/// is written into it. `None` is the bare/test fallback.
#[allow(clippy::too_many_arguments)] // one more handle beside the parent's hooks, session id, mode and helper
pub fn run_fanout_spawn_with_timeout_and_hooks(
    subtasks: &[FanoutSubtask],
    parent_model: Option<&str>,
    wait_timeout: Duration,
    agent_time_budget: Option<Duration>,
    hook_config: Option<&runtime::RuntimeHookConfig>,
    parent_session_id: Option<&str>,
    registry: Option<std::sync::Arc<crate::AgentRegistry>>,
    parent_permission_mode: Option<runtime::PermissionMode>,
    helper_model: Option<&crate::HelperModel>,
) -> Result<String, ToolError> {
    let agents: Vec<Value> = subtasks
        .iter()
        .map(|subtask| json!({ "prompt": subtask.prompt, "description": subtask.role }))
        .collect();
    let mut input: SpawnMultiAgentInput = serde_json::from_value(json!({ "agents": agents }))
        .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
    input.parent_session_id = parent_session_id.map(str::to_string);
    input.registry = registry;
    input.parent_permission_mode = parent_permission_mode;
    if let Some(helper) = helper_model {
        crate::misc_tools::apply_helper_model_to_spawn_input(&mut input, helper, &[]);
    }
    // The host's pre-analysis, not a fan-out the model asked for: the lanes
    // are read-only and the turn still does the work afterwards.
    input.plan_shape = Some(runtime::PlanShape::HostPrelude {
        width: u32::try_from(subtasks.len()).unwrap_or(u32::MAX),
    });
    run_spawn_multi_agent_with_timeout_and_hooks(
        &input,
        parent_model,
        None,
        wait_timeout,
        agent_time_budget,
        true,
        hook_config,
    )
}

/// The fan-out engine's JSON summary as one markdown body, one `### <role>`
/// section per subtask in spawn order; an agent without a result says so
/// with its status. `None` when no agent returned anything — the caller then
/// has no pre-analysis to seat.
#[must_use]
pub fn fanout_analysis(summary: &str, subtasks: &[FanoutSubtask]) -> Option<String> {
    let parsed: Value = serde_json::from_str(summary).ok()?;
    let agents = parsed.get("agents")?.as_array()?;
    let mut sections = Vec::with_capacity(agents.len());
    let mut any_result = false;
    for agent in agents {
        let index = agent
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|index| usize::try_from(index).ok())
            .unwrap_or(0);
        let role = subtasks
            .get(index)
            .map_or("subtask", |subtask| subtask.role.as_str());
        let result = agent
            .get("result")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty());
        if let Some(result) = result {
            any_result = true;
            sections.push(format!("### {role}\n{result}"));
        } else {
            let status = agent
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            sections.push(format!("### {role}\n(no result; status: {status})"));
        }
    }
    any_result.then(|| sections.join("\n\n"))
}

/// The body a completed host pre-analysis is seated under: it tells the
/// model to CONSUME the parallel findings as an evidence base rather than
/// re-derive them. Delivered as a `SpawnMultiAgent` tool result, so
/// microcompact can clear it once it ages past the recent tail.
#[must_use]
pub fn prelude_evidence(analysis: &str, width: usize) -> String {
    format!(
        "[Smart pre-analysis]\nZo split this request into {width} independent subtasks and \
         ran them through parallel sub-agents. Use this completed parallel pre-analysis as an \
         evidence base; do NOT re-run or re-derive it — build on it.\n\n{analysis}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc_tools::SPAWN_MULTI_AGENT_WAIT_TIMEOUT;

    #[test]
    fn auto_fanout_collection_window_is_shorter_than_manual_spawn() {
        assert!(
            AUTO_FANOUT_AGENT_TIMEOUT < SPAWN_MULTI_AGENT_WAIT_TIMEOUT,
            "automatic pre-analysis should not monopolize the foreground turn as long as manual SpawnMultiAgent"
        );
    }

    /// Fan-out width is DERIVED from difficulty, and the derivation must stay
    /// a projection of the complexity ladder onto the width band — not a
    /// table of numbers that drifts from either endpoint.
    #[test]
    fn fanout_width_is_derived_from_task_difficulty() {
        use runtime::RouteTaskComplexity as C;

        // The veto: difficulty below the ladder outranks a breadth shape
        // verdict — splitting a small task costs more than it saves.
        assert_eq!(fanout_width_for(C::Trivial), None);
        assert_eq!(fanout_width_for(C::Small), None);

        // The band endpoints are the ladder endpoints, by construction.
        let narrowest = fanout_width_for(FANOUT_COMPLEXITY_LADDER[0]).expect("first rung splits");
        let widest = fanout_width_for(FANOUT_COMPLEXITY_LADDER[FANOUT_COMPLEXITY_LADDER.len() - 1])
            .expect("last rung splits");
        assert_eq!(narrowest, MIN_FANOUT_SUBTASKS);
        assert_eq!(widest, MAX_FANOUT_SUBTASKS);

        // Monotone across the whole ladder: a harder task never gets fewer
        // agents than an easier one.
        let widths: Vec<usize> = FANOUT_COMPLEXITY_LADDER
            .iter()
            .map(|rung| fanout_width_for(*rung).expect("every ladder rung has a width"))
            .collect();
        assert!(
            widths.windows(2).all(|pair| pair[0] <= pair[1]),
            "width must be monotone in difficulty: {widths:?}"
        );

        // An unclassified turn spends the floor, never the ceiling.
        assert_eq!(fanout_width_for(C::Unknown), Some(MIN_FANOUT_SUBTASKS));

        // Every width stays inside the band the spawn cap defines.
        for width in widths {
            assert!((MIN_FANOUT_SUBTASKS..=MAX_FANOUT_SUBTASKS).contains(&width));
        }
    }

    /// The width reaches BOTH the decomposition request and the parse cap —
    /// asking for N and then keeping 2N (or asking for the cap and keeping N)
    /// would make the difficulty signal decorative.
    #[test]
    fn the_derived_width_bounds_both_the_request_and_the_parse() {
        let width = fanout_width_for(runtime::RouteTaskComplexity::Medium).expect("medium splits");
        assert_eq!(width, MIN_FANOUT_SUBTASKS);
        let prompt = decompose_prompt("analyze backend, UI, and ops", false, width);
        assert!(
            prompt.contains(&format!("AT MOST {width} INDEPENDENT subtasks")),
            "the decomposer must be asked for the derived width: {prompt}"
        );
        let over_wide = json!({
            "subtasks": (0..MAX_FANOUT_SUBTASKS + 2)
                .map(|index| json!({"role": format!("r{index}"), "prompt": format!("p{index}")}))
                .collect::<Vec<_>>()
        });
        assert_eq!(
            parse_subtasks(&over_wide, width).len(),
            width,
            "a decomposer that ignores the ask must still be cut to the derived width"
        );
    }

    #[test]
    fn parse_subtasks_keeps_valid_caps_and_skips_blank() {
        let structured = json!({
            "subtasks": [
                {"role": "api layer", "prompt": "analyze api error handling"},
                {"role": "", "prompt": "analyze tui error handling"},
                {"role": "blank", "prompt": "   "},
                {"role": "ok", "prompt": "x"},
                {"role": "fifth", "prompt": "over the cap"}
            ]
        });
        let subtasks = parse_subtasks(&structured, MAX_FANOUT_SUBTASKS);
        // Blank-prompt entry dropped, count capped at MAX_FANOUT_SUBTASKS.
        assert_eq!(subtasks.len(), MAX_FANOUT_SUBTASKS);
        assert_eq!(subtasks[0].role, "api layer");
        // Empty role is backfilled to a placeholder, never empty.
        assert_eq!(subtasks[1].role, "subtask");
        assert!(subtasks.iter().all(|s| !s.prompt.trim().is_empty()));
    }

    #[test]
    fn parse_subtasks_empty_or_missing_yields_none() {
        assert!(parse_subtasks(&json!({ "subtasks": [] }), MAX_FANOUT_SUBTASKS).is_empty());
        assert!(parse_subtasks(&json!({}), MAX_FANOUT_SUBTASKS).is_empty());
        assert!(parse_subtasks(&json!({ "subtasks": "nope" }), MAX_FANOUT_SUBTASKS).is_empty());
    }

    #[test]
    fn decompose_prompt_asks_for_bounded_agent_work() {
        let prompt = decompose_prompt("analyze backend, UI, and ops", false, MAX_FANOUT_SUBTASKS);

        assert!(prompt.contains("bounded analysis"));
        assert!(prompt.contains("stop tool calls once it has enough evidence"));
        assert!(prompt.contains("file:line"));
    }

    #[test]
    fn decompose_model_follows_active_provider_not_hardcoded_haiku() {
        // Anthropic active model → the catalog's Anthropic Fast-tier model,
        // by the same inventory rule every provider gets (no `haiku` literal).
        let anthropic_fast = api::resolve_model_alias("haiku");
        assert_eq!(anthropic_fast, "claude-haiku-4-5-20251001", "fixture: the catalog's fast row");
        assert_eq!(decompose_model(Some("opus")), anthropic_fast);
        assert_eq!(decompose_model(Some("claude-sonnet-4-6")), anthropic_fast);
        // `opus-4.6` has no catalog row and no family prefix, so nothing here
        // can say whose model it is: it is asked on itself, where it used to
        // be read as Anthropic's by the login the machine holds.
        assert_eq!(decompose_model(Some("opus-4.6")), "opus-4.6");
        assert_eq!(decompose_model(Some("haiku")), anthropic_fast);
        // OpenAI/GPT active model → the catalog's current highest-release-rank
        // Fast-tier model — inventory-derived, never a Claude id. Phase 8:
        // `gpt-5.6-luna` (rank 56) is now OpenAI's own declared Fast-and-
        // affordable model (Codex model cache, priority 3) and outranks it,
        // beating both `gpt-5.5-fast` (rank 55; no longer Fast-tier — `-fast`
        // is a priority SERVICE tier of the same-quality gpt-5.5, now declared
        // balanced like its parent) and the GPT-5.3-era `gpt-5.3-codex-spark`
        // (rank 53).
        assert_eq!(decompose_model(Some("gpt-5.5")), "gpt-5.6-luna");
        assert_eq!(decompose_model(Some("gpt-5.5-2026-04-23")), "gpt-5.6-luna");
        // A GPT-5.6 parent triages onto the SAME current fast model — not the
        // stale 5.3-era literal — proving the pick tracks the provider's
        // catalog rather than a per-family hardcode.
        assert_eq!(decompose_model(Some("gpt-5.6-sol")), "gpt-5.6-luna");
        assert_eq!(decompose_model(Some("gpt-5.6-terra")), "gpt-5.6-luna");
        assert_eq!(decompose_model(Some("gpt-5.6-luna")), "gpt-5.6-luna");
        // A provider with no Fast tier of its own keeps the session's model.
        // xAI's catalog has no Fast-tier entry; and where no adapter gate or
        // xAI-side credential makes grok a known name, it is one the catalog
        // does not know — the same answer either way.
        assert_eq!(decompose_model(Some("grok-3")), "grok-3");
        // No active model (non-live harness) → the Anthropic head's fast tier.
        assert_eq!(decompose_model(None), anthropic_fast);
        assert_eq!(decompose_model(Some("  ")), anthropic_fast);
    }

    /// Where a provider has a Fast tier, [`fast_tier_model`] names the model
    /// [`decompose_model`] would dial; it is how a caller learns that the
    /// model named is a fast one and not the session's own.
    #[test]
    fn fast_tier_model_is_the_decomposition_pick_where_the_provider_has_one() {
        for parent in ["claude-sonnet-4-6", "gpt-5.5", "gpt-5.6-luna"] {
            assert_eq!(
                super::fast_tier_model(Some(parent)).as_deref(),
                Some(decompose_model(Some(parent)).as_str()),
                "{parent}"
            );
        }
        assert_eq!(super::fast_tier_model(None), Some(decompose_model(None)));
    }

    /// A name the catalog does not know has no fast tier that is its own,
    /// whatever login the machine holds: the pick would be made for the
    /// provider that login belongs to, and dialled on its account. The same
    /// for a model spelled as a person's own provider serves it. What is
    /// asked of such a session's "fast model" is asked of its own.
    #[test]
    fn fast_tier_model_is_none_for_a_name_the_catalog_does_not_know() {
        for unknown in ["zq-model-nobody-lists", "zq-relay/some-model", "  "] {
            let expected = if unknown.trim().is_empty() { Some(decompose_model(None)) } else { None };
            assert_eq!(super::fast_tier_model(Some(unknown)), expected, "{unknown:?}");
        }
        for unknown in ["zq-model-nobody-lists", "zq-relay/some-model"] {
            assert_eq!(decompose_model(Some(unknown)), unknown);
        }
    }

    /// A session on a person's own provider is never handed a built-in
    /// provider's fast model, however its model is spelled. The ids are
    /// chosen to read as OpenAI's and Anthropic's own when nobody declares
    /// them — which is what the first half shows, and what made a session on
    /// a person's endpoint send its tool output to OpenAI (measured on
    /// v1.1.144: 1,500 of 1,500 rows of a `bash` result).
    #[test]
    fn a_model_a_persons_own_provider_serves_keeps_to_that_provider() {
        let env = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let openai_fast = decompose_model(Some("gpt-5.5"));
        let anthropic_fast = decompose_model(Some("opus"));

        // Undeclared, the names are built-in families' by their spelling.
        {
            let _none = crate::tests::OwnProviders::declared(&env, "[]");
            assert_eq!(decompose_model(Some("gpt-oss-120b")), openai_fast);
            assert_eq!(decompose_model(Some("claude-zq-gateway")), anthropic_fast);
        }

        let _own = crate::tests::OwnProviders::declared(
            &env,
            r#"[{"name":"zqown","base_url":"https://own.invalid/v1","models":["gpt-oss-120b","claude-zq-gateway","zq-own-model"],"requires_auth":false}]"#,
        );
        for served in [
            "gpt-oss-120b",
            "claude-zq-gateway",
            "zq-own-model",
            "zqown/zq-own-model",
            "zqown/gpt-oss-120b",
        ] {
            assert_eq!(super::fast_tier_model(Some(served)), None, "{served}");
            assert_eq!(decompose_model(Some(served)), served, "{served}");
        }
        // A built-in model keeps its provider's fast tier beside it.
        assert_eq!(decompose_model(Some("gpt-5.5")), openai_fast);
        assert_eq!(decompose_model(Some("opus")), anthropic_fast);
    }

    /// The fast tier is the session's provider's, and the catalog says which
    /// provider that is before the name does: a row the person wrote under
    /// Google is on Google though nothing in its name says so, and a
    /// `<catalog key>/<id>` selection is on the key's provider though its id
    /// reads as another's. Read by the id, such a session's over-cap tool
    /// output and the request it was asked to split went to the id's
    /// provider — not the account the session is on.
    #[test]
    fn the_fast_tier_is_of_the_provider_the_catalog_puts_the_session_on() {
        use runtime::model_catalog::CatalogProvider;

        let env = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ollama = crate::tests::Var::unset(&env, "OLLAMA_BASE_URL");
        let _home = crate::tests::ConfigHome::empty(&env)
            .catalog_row(CatalogProvider::Google, "zq-row-on-google")
            .catalog_row(CatalogProvider::Anthropic, "zq-row-on-anthropic")
            .catalog_row(CatalogProvider::Google, "zq-both-list");
        let _own = crate::tests::OwnProviders::declared(
            &env,
            r#"[{"name":"zqown","base_url":"https://own.invalid/v1","models":["zq-both-list","zq-own-model"],"requires_auth":false}]"#,
        );
        let fast = |parent: &str| super::fast_tier_model(Some(parent));
        let google = fast("gemini-zq-9").expect("Google ships a fast tier");
        let openai = fast("gpt-zq-9").expect("OpenAI ships a fast tier");
        let anthropic = fast("claude-zq-9").expect("Anthropic ships a fast tier");
        assert_ne!(google, openai);

        assert_eq!(fast("zq-row-on-google"), Some(google.clone()));
        assert_eq!(fast("zq-row-on-anthropic"), Some(anthropic));
        // A row a provider of the person's lists too is still the catalog's.
        assert_eq!(fast("zq-both-list"), Some(google.clone()));
        assert_eq!(fast("openai/gemini-zq-9"), Some(openai.clone()));
        assert_eq!(fast("google/gpt-zq-9"), Some(google.clone()));
        // An id the person's provider declares, under Google's key, is
        // Google's session; bare, it is the provider's and has no fast tier.
        assert_eq!(fast("google/zq-own-model"), Some(google));
        assert_eq!(fast("zq-own-model"), None);
        // A word before the slash that names nobody: the id is read.
        assert_eq!(fast("zqnobody/gpt-zq-9"), Some(openai));
        assert_eq!(fast("zqnobody/zq-some-model"), None);
    }

    /// A session on a provider of the person's own is asked on the fast model
    /// that provider's row names (`fast_model`), by the provider's own name
    /// for it, and on nothing where the row names none. However the id is
    /// spelled — like a built-in family's, like a row the person also wrote
    /// into the catalog under another provider — and whatever the provider
    /// is named, the name sends to that provider; a model the row does not
    /// list is nobody's. And a session held to a provider whose row another
    /// took the place of is not asked on the other's.
    #[test]
    fn a_persons_own_provider_is_asked_on_the_fast_model_its_row_names() {
        use crate::tests::{ConfigHome, OwnProviders, RunningSession, Var};
        use runtime::model_catalog::CatalogProvider;

        let env = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ollama = Var::unset(&env, "OLLAMA_BASE_URL");
        let _home = ConfigHome::empty(&env).catalog_row(CatalogProvider::Google, "zq-fast-also-a-row");
        let shipped = api::builtin_provider_catalog()
            .iter()
            .find(|entry| entry.provider == api::ProviderKind::Anthropic)
            .expect("an Anthropic row ships")
            .canonical_model_id;
        let provider = |name: &str, fast: &str, models: &str| {
            format!(r#"{{"name":"{name}","base_url":"https://{name}.invalid/v1","requires_auth":false,{fast}"models":[{models}]}}"#)
        };
        let rows = [
            provider("zqplain", r#""fast_model":"ZQ-Small","#, r#""zq-plain-big","zq-small""#),
            provider("zqnone", "", r#""zq-none-big","zq-none-small""#),
            provider("zqalias", r#""fast_model":"haiku","#, r#""zq-alias-big","haiku""#),
            provider("zqshipped", &format!(r#""fast_model":"{shipped}","#), &format!(r#""zq-shipped-big","{shipped}""#)),
            provider("openai", r#""fast_model":"zq-keyed-small","#, r#""zq-keyed-big","zq-keyed-small""#),
            provider("zqstray", r#""fast_model":"zq-not-listed","#, r#""zq-stray-big""#),
            provider("zqrow", r#""fast_model":"zq-fast-also-a-row","#, r#""zq-row-big","zq-fast-also-a-row""#),
        ];
        let own_rows = OwnProviders::declared(&env, &format!("[{}]", rows.join(",")));
        let fast = |session: &str| super::fast_tier_model(Some(session));
        let own = |name: &str| ModelHome::Own(name.to_string());
        let home = |model: &str| crate::model_home::of_the_session(model);

        // Named, in the casing the row lists it; however the session is spelled.
        for session in ["zq-plain-big", "zqplain/zq-plain-big", "zq-small"] {
            assert_eq!(fast(session).as_deref(), Some("zqplain/zq-small"), "{session}");
        }
        // Not named, or not one of the row's models: asked nothing, as before.
        assert_eq!(fast("zq-none-big"), None);
        assert_eq!(fast("zq-stray-big"), None);
        // Whatever the id is spelled like and whatever the provider is named,
        // the name sends where the session's requests go.
        for (session, provider, id) in [
            ("zq-alias-big", "zqalias", "haiku"),
            ("zq-shipped-big", "zqshipped", shipped),
            ("zq-keyed-big", "openai", "zq-keyed-small"),
            ("zq-row-big", "zqrow", "zq-fast-also-a-row"),
        ] {
            let named = format!("{provider}/{id}");
            assert_eq!(fast(session), Some(named.clone()), "{session}");
            assert_eq!(home(&named), own(provider), "{named}");
            assert_eq!(home(session), own(provider), "{session}");
        }
        // The bare id the catalog holds under Google is Google's; it is never the name.
        assert_eq!(home("zq-fast-also-a-row"), ModelHome::BuiltIn(api::ProviderKind::Google));
        // The split falls back to the session's own model where none is named.
        assert_eq!(decompose_model(Some("zq-none-big")), "zq-none-big");
        assert_eq!(decompose_model(Some("zq-plain-big")), "zqplain/zq-small");

        // A session held to a provider whose row another took the place of
        // while it ran: its client still sends to the first, and the fast
        // model the new row names is the new provider's.
        let _session = RunningSession::built_now(&env, "zq-plain-big");
        drop(own_rows);
        let _replaced = OwnProviders::declared(
            &env,
            &format!("[{}]", provider("zqother", r#""fast_model":"zq-small","#, r#""zq-plain-big","zq-small""#)),
        );
        assert_eq!(api::own_fast_model_ref("zq-plain-big").as_deref(), Some("zqother/zq-small"));
        assert_eq!(home("zq-plain-big"), own("zqplain"), "the session is where its client was built");
        assert_eq!(fast("zq-plain-big"), None);
    }

    #[test]
    fn fast_tier_triage_model_falls_back_to_none_with_no_catalog_fast_entry() {
        // xAI's only catalog entry (grok-3) has no Fast tier, so the caller's
        // literal fallback applies — proving the fallback path still works.
        assert_eq!(
            super::fast_tier_triage_model("grok-3", api::ProviderKind::Xai),
            None
        );
    }

    #[test]
    fn parse_subtasks_from_text_tolerates_prose_fences_and_inner_braces() {
        // Bare JSON object.
        let bare =
            r#"{"subtasks":[{"role":"api","prompt":"do api"},{"role":"ui","prompt":"do ui"}]}"#;
        assert_eq!(parse_subtasks_from_text(bare, MAX_FANOUT_SUBTASKS).len(), 2);
        // Wrapped in prose + markdown fences (a non-Anthropic model often does this).
        let wrapped =
            "Sure:\n```json\n{\"subtasks\":[{\"role\":\"api\",\"prompt\":\"x\"}]}\n```\nDone.";
        let subtasks = parse_subtasks_from_text(wrapped, MAX_FANOUT_SUBTASKS);
        assert_eq!(subtasks.len(), 1);
        assert_eq!(subtasks[0].role, "api");
        // A brace inside a string value must not end the object early.
        let inner = r#"prefix {"subtasks":[{"role":"a","prompt":"use {x} and }y{ here"}]} suffix"#;
        assert_eq!(
            parse_subtasks_from_text(inner, MAX_FANOUT_SUBTASKS)[0].prompt,
            "use {x} and }y{ here"
        );
        // Unparseable reply → empty (the caller's graceful single-agent fallback).
        assert!(parse_subtasks_from_text("no json at all", MAX_FANOUT_SUBTASKS).is_empty());
        assert!(parse_subtasks_from_text("", MAX_FANOUT_SUBTASKS).is_empty());
    }
}
