//! Live `AsyncApiClient` adapter wiring `ConversationRuntime::run_turn_streaming`
//! to the production provider HTTP/SSE transport.
//!
//! This module is the L7c-C bridge: it owns the cloned `ProviderClient`
//! plus the per-turn parameters needed to lower a runtime
//! [`ApiRequest`] into the provider-neutral
//! [`api::MessageRequest`] wire shape, then drives a fresh
//! `HttpSource` through `parse_source_with_events` so a single SSE pass
//! feeds both the TUI render channel **and** the runtime's
//! `AssistantEvent` bookkeeping in one shot.
//!
//! ## Living standard
//!
//! 1. Module layout: one file, one concern (no submodules).
//! 2. Errors: one `thiserror`-derived enum
//!    ([`RuntimeBridgeError`]); no `anyhow`.
//! 3. Async trait impl is hand-rolled
//!    `Pin<Box<dyn Future + Send + 'a>>` per the L1 living standard.
//! 4. Tests live at
//!    `crates/zo-cli/tests/session_integration.rs`.
//! 5. Every `pub` item carries a `///` doc comment.
//!
//! Code-rule references: R1 (provider neutrality at the trait
//! boundary), R6 (typed errors), R8 (bounded channels — `render_tx` is
//! supplied by the caller).
//!
//! [`LiveAsyncApiClient`] is the live async bridge used by the streaming
//! TTY turn loop (`turn_controller::drive_turn`) and the ndjson sink.

use std::pin::Pin;

use api::{AuthRoute, ApiError, MessageRequest, ProviderClient, ProviderErrorClass, ToolChoice};
use runtime::message_stream::StreamError;
use runtime::message_stream::anthropic::AnthropicStream;
use runtime::message_stream::anthropic::source::HttpSource;
use runtime::message_stream::{BlockId, BlockIdGen, RenderBlock, SystemLevel};
use runtime::{ApiRequest, AssistantEvent, AsyncApiClient, RuntimeError};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use tokio::sync::mpsc;
use tools::GlobalToolRegistry;

use crate::cli_args::AllowedToolSet;
use crate::{
    filter_tool_specs, mark_conversation_cache_breakpoints, max_tokens_for_model,
};

/// Errors surfaced by the live streaming bridge.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeBridgeError {
    /// Underlying transport failure surfaced from the `api` crate.
    #[error("provider transport: {message}")]
    Transport {
        message: String,
        provider_error_class: Option<ProviderErrorClass>,
    },

    /// SSE parser surfaced an error while draining the stream.
    #[error("provider stream: {message}")]
    Stream {
        message: String,
        provider_error_class: Option<ProviderErrorClass>,
    },
}

impl RuntimeBridgeError {
    fn transport(message: impl Into<String>) -> Self {
        Self::Transport {
            message: message.into(),
            provider_error_class: None,
        }
    }

    fn from_api_error(error: &ApiError) -> Self {
        Self::Transport {
            message: error.to_string(),
            provider_error_class: Some(error.provider_error_class()),
        }
    }

    fn from_stream_error(error: &StreamError) -> Self {
        Self::Stream {
            message: error.to_string(),
            provider_error_class: error.provider_error_class(),
        }
    }

    fn provider_error_class(&self) -> Option<ProviderErrorClass> {
        match self {
            Self::Transport {
                provider_error_class,
                ..
            }
            | Self::Stream {
                provider_error_class,
                ..
            } => *provider_error_class,
        }
    }
}

impl From<RuntimeBridgeError> for RuntimeError {
    fn from(error: RuntimeBridgeError) -> Self {
        if let Some(provider_error_class) = error.provider_error_class() {
            RuntimeError::with_provider_error_class(error.to_string(), provider_error_class)
        } else {
            RuntimeError::new(error.to_string())
        }
    }
}

/// Build the wire-level [`MessageRequest`] for one runtime turn.
///
/// Mirrors the legacy synchronous path in
/// `AnthropicRuntimeClient::stream` exactly so byte-for-byte parity
/// with the non-TTY ndjson harness is preserved.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn build_message_request(
    request: &ApiRequest,
    model: &str,
    enable_tools: bool,
    allowed_tools: Option<&AllowedToolSet>,
    tool_registry: &GlobalToolRegistry,
    thinking: Option<api::ThinkingConfig>,
    named_effort: Option<api::EffortLevel>,
    effort_band_ceiling: Option<api::EffortLevel>,
) -> MessageRequest {
    // Per-turn wire-model override (refusal → Opus 4.8 fallback). Only the wire
    // model id and its `max_tokens` change; the bound Anthropic client is
    // unchanged (the fallback target is Anthropic, same as the refused Fable).
    let selected_model = request.model_override.as_deref().unwrap_or(model);
    let wire_model = api::wire_model_id(selected_model);
    // The advertised set must not depend on which leg of a turn this is: tool
    // definitions sit in front of the messages in the cached prefix, so a set
    // that changes between two requests of one conversation re-bills the entire
    // history behind it. A bounded PLAN/VERIFY leg still may not delegate — that
    // rule is enforced at authorize time by `DEEP_LEG_DELEGATION_TOOLS`, which
    // costs a refused call instead of a cold prefix.
    // A list that leaves nothing is sent as none: beside an empty one a provider
    // may refuse `tool_choice`.
    let mut tools = enable_tools
        .then(|| filter_tool_specs(tool_registry, allowed_tools))
        .filter(|tools| !tools.is_empty());
    if let Some(definition) = crate::autonomy::wakeup::tool_definition_if_active() {
        tools.get_or_insert_with(Vec::new).push(definition);
    }
    // Anthropic accepts historical tool names without requiring their schemas
    // on this request, so deferred/MCP/plugin calls remain linked. Strict
    // providers reconcile against the advertised subset to avoid a 400.
    let mut resolvable = tool_registry.resolvable_tool_names();
    resolvable.insert(crate::autonomy::wakeup::TOOL_NAME.to_string());
    let advertised = known_tool_names(tools.as_deref());
    // The wider Anthropic set applies only while tools ride the request: a
    // request that advertises no tools cannot carry tool blocks at all, so the
    // tools-disabled leg keeps the rewrite-everything contract on every
    // provider.
    let known = if tools.is_some()
        && crate::runtime_support::provider_kind_for_model(selected_model)
            == api::ProviderKind::Anthropic
    {
        &resolvable
    } else {
        &advertised
    };
    let reconciled = runtime::session::reconcile_tool_history(
        &request.messages,
        known,
        &resolvable,
    );
    // Lower for THIS request's provider: reasoning the target cannot verify is
    // carried as text rather than dropped, so a mid-session model switch hands
    // the next model the reasoning behind the conversation and not just its
    // conclusions (`runtime::convert_messages::ReasoningReplay`).
    //
    // And for THIS request's byte ceiling: the oldest pictures a body over the
    // catalog's `max_request_bytes` budget cannot carry are left out of the wire
    // form (stored history is not touched), and a refused request tightens the
    // cap (`ApiRequest::picture_cap`) so the same turn goes on.
    let mut messages = runtime::convert_messages_for(
        &reconciled,
        runtime::WireTarget::for_model(&wire_model).with_picture_cap(request.picture_cap),
    );
    // Reminders ride the newest user message so the system blocks — and the
    // cached history behind them — stay byte-identical across turns. Before
    // the breakpoints: the reminder tail is what the last-message breakpoint
    // should cover.
    runtime::append_wire_reminders(&mut messages, &request.wire_reminders);
    mark_conversation_cache_breakpoints(&mut messages);

    // Provider-neutral effort: derive it from the selected thinking budget so
    // both wire shapes are driven from one control. Adaptive Anthropic models
    // (Opus 4.6+/Fable) turn this into `output_config.effort` at the wire seam
    // (`normalize_thinking_for_wire`); GPT backends read it as `reasoning_effort`;
    // legacy Anthropic models keep using `thinking.budget_tokens`. A zero/absent
    // budget means "no explicit effort" — the backend default applies.
    //
    // `effort_override` is a floor (deep-gate escalation): it can only raise the
    // budget, never lower it. Rebuild `thinking` from the floored budget so a
    // legacy model's `budget_tokens` is escalated too, not just the adaptive
    // effort level.
    let configured_budget = thinking
        .as_ref()
        .and_then(|t| t.budget_tokens)
        .filter(|&budget| budget > 0);
    // The step governor's effort for THIS request, when it decided one, else
    // the turn's — one reading for both clients (`request_effort`).
    let requested = request_effort(request, named_effort, effort_band_ceiling, configured_budget);
    let (named_effort, effort_band_ceiling) = (requested.named, requested.band_ceiling);
    let effective_budget =
        api::effort_budget_with_floor(requested.budget, request.effort_override);
    let thinking = effective_budget.map_or(thinking, |b| Some(api::ThinkingConfig::enabled(b)));
    // Preserve a named preset independently of its legacy numeric budget while
    // still allowing a deep-gate floor to raise lower named tiers. The merge is
    // a tier maximum, so a floor can never lower explicit Ultra — EXCEPT when
    // `effort_band_ceiling` is Some (Smart mode): the merge is bypassed
    // entirely, or Smart's ever-present 28k legacy budget would derive a Max
    // floor (rank 4) that outranks the intended Xhigh band floor (rank 3),
    // silently re-pinning static Max and destroying the whole point of the
    // dynamic band. The thinking BUDGET NUMBER above still incorporates the
    // deep-gate floor either way; only this named-tier merge is bypassed.
    let effort = effort_with_budget_floor(named_effort, effective_budget, effort_band_ceiling);

    MessageRequest {
        model: wire_model.clone(),
        // The cap is the selected provider's: two providers listing the same
        // wire id may serve it with different limits.
        max_tokens: max_tokens_for_model(selected_model),
        messages,
        system: (!request.system_prompt.is_empty()).then(|| {
            let joined = request.system_prompt.join("\n\n");
            split_system_with_identity(&joined)
        }),
        tool_choice: (enable_tools && tools.is_some()).then_some(ToolChoice::Auto),
        tools,
        stream: true,
        thinking,
        output_config: None,
        effort,
        effort_band_ceiling,
    }
}

/// Resolve the concrete effort level this wire request will carry after
/// dynamic-band selection (`resolve_effort_band`) and model-ceiling clamping
/// (`effective_effort_for_model`).
#[must_use]
pub(crate) fn resolved_wire_effort(wire: &MessageRequest) -> Option<api::EffortLevel> {
    let level = wire.effort?;
    let picked = match wire.effort_band_ceiling {
        Some(ceiling) => api::resolve_effort_band(
            level,
            ceiling,
            &wire.model,
            api::band_difficulty_for_request(wire),
        ),
        None => level,
    };
    Some(api::effective_effort_for_model(picked, &wire.model))
}

/// The effort a request goes out with, before the deep-gate floor: the turn's
/// own, or — when the step effort governor decided one for this request
/// (`ApiRequest::effort_step`) — the governor's level and band ceiling, with
/// the legacy thinking budget re-sized from the ladder preset that sends
/// that level (`Effort::for_level`). Re-sizing is what lets a step go DOWN:
/// the budget merge below is a maximum, and the turn's own budget would
/// otherwise raise a lowered level straight back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RequestEffort {
    pub(crate) named: Option<api::EffortLevel>,
    pub(crate) band_ceiling: Option<api::EffortLevel>,
    pub(crate) budget: Option<u32>,
}

pub(crate) fn request_effort(
    request: &ApiRequest,
    named_effort: Option<api::EffortLevel>,
    effort_band_ceiling: Option<api::EffortLevel>,
    configured_budget: Option<u32>,
) -> RequestEffort {
    let mut resolved = match request.effort_step {
        Some(step) => RequestEffort {
            named: Some(step.effort),
            band_ceiling: step.band_ceiling,
            budget: configured_budget
                .and_then(|_| crate::effort::Effort::for_level(step.effort))
                .map(crate::effort::Effort::budget),
        },
        None => RequestEffort {
            named: named_effort,
            band_ceiling: effort_band_ceiling,
            budget: configured_budget,
        },
    };
    if let Some(ceiling) = request.effort_ceiling {
        if let Some(named) = resolved.named {
            if named.rung() > ceiling.rung() {
                resolved.named = Some(ceiling);
            }
        }
        if let Some(band_ceiling) = resolved.band_ceiling {
            if band_ceiling.rung() > ceiling.rung() {
                resolved.band_ceiling = Some(ceiling);
            }
        }
        if let Some(budget) = resolved.budget {
            if let Some(cap_budget) =
                crate::effort::Effort::for_level(ceiling).map(crate::effort::Effort::budget)
            {
                resolved.budget = Some(budget.min(cap_budget));
            }
        }
    }
    resolved
}

/// Merge an explicit named tier with a budget-derived escalation floor.
/// Named Ultra remains the top tier; lower named tiers may be raised.
///
/// `effort_band_ceiling: Some(_)` (Smart mode) bypasses the merge entirely
/// and returns `named` untouched: `named` is the band's FLOOR (Xhigh), and
/// the budget-derived floor must never displace it — see the call site doc
/// in [`build_message_request`] for why.
pub(crate) fn effort_with_budget_floor(
    named: Option<api::EffortLevel>,
    effective_budget: Option<u32>,
    effort_band_ceiling: Option<api::EffortLevel>,
) -> Option<api::EffortLevel> {
    if effort_band_ceiling.is_some() {
        return named;
    }
    let budget_level = effective_budget.map(api::effort_level_for_budget);
    match (named, budget_level) {
        (Some(named), Some(budget)) if api::effort_rank(budget) > api::effort_rank(named) => {
            Some(budget)
        }
        (Some(named), _) => Some(named),
        (None, budget) => budget,
    }
}

/// Names advertised on this request. Strict providers use this as their
/// accepted history set; Anthropic instead uses the registry's full resolvable
/// set because its wire format does not validate historical names against the
/// request tool list. `None` (tools disabled) yields an empty set on every
/// provider — a request with no tool list cannot carry a `tool_use`, so the
/// whole history is lowered to archived prose.
fn known_tool_names(tools: Option<&[api::ToolDefinition]>) -> std::collections::BTreeSet<String> {
    tools
        .into_iter()
        .flatten()
        .map(|def| def.name.clone())
        .collect()
}

/// Lower the runtime system prompt into wire-level [`api::SystemBlock`]s.
///
/// Thin re-export of the shared [`runtime::split_system_with_identity`] — the
/// single source of truth for identity isolation + cache breakpoints, now also
/// used by the sub-agent provider client so background agents send the exact
/// same system shape as the foreground turn (CC 429-parity).
#[must_use]
pub fn split_system_with_identity(system_text: &str) -> Vec<api::SystemBlock> {
    runtime::split_system_with_identity(system_text)
}

/// `AsyncApiClient` implementation backed by a live
/// [`ProviderClient`].
///
/// One instance is constructed per streaming TTY turn (see
/// `turn_controller::drive_turn`). It owns a cloned `ProviderClient` plus the
/// per-turn parameters required to rebuild the wire request, and
/// implements [`AsyncApiClient::stream_async`] by:
///
/// 1. Lowering the runtime [`ApiRequest`] into a `MessageRequest`.
/// 2. Calling `client.stream_message(..)` to obtain a live
///    `api::MessageStream`.
/// 3. Wrapping the stream in [`HttpSource`] and feeding it through
///    [`AnthropicStream::parse_source_with_events`] so the same SSE
///    pass populates both the TUI `render_tx` channel and the
///    `AssistantEvent` bookkeeping the runtime needs.
#[derive(Clone)]
pub struct LiveAsyncApiClient {
    client: ProviderClient,
    model: String,
    auth_route: AuthRoute,
    enable_tools: bool,
    allowed_tools: Option<AllowedToolSet>,
    tool_registry: GlobalToolRegistry,
    thinking: Option<api::ThinkingConfig>,
    named_effort: Option<api::EffortLevel>,
    /// `Some(ceiling)` when `named_effort` is Smart's dynamic-band floor
    /// (Xhigh) rather than a static pin — threaded straight through to
    /// [`build_message_request`] every request this client builds.
    effort_band_ceiling: Option<api::EffortLevel>,
    /// How often a request held for its Claude login looks for one
    /// ([`api::CLAUDE_LOGIN_LOOK_EVERY`]; a test shortens it).
    login_look_every: std::time::Duration,
    /// Who attends the turns this client serves: `None` reads what the host
    /// declared on the way into the turn ([`runtime::declared_attendance`]);
    /// a test pins it.
    attendance: Option<runtime::Attendance>,
    /// Live active-effort observer pushed right after each wire request is
    /// built (t-smart-effort-display).
    active_effort_tx: Option<tokio::sync::watch::Sender<Option<api::EffortLevel>>>,
    /// The session what every answer cost is written under; `None` writes
    /// nothing.
    cost_session: Option<String>,
    /// Whether these requests run beside the turn's own
    /// ([`AsyncApiClient::beside_turn`]).
    beside_turn: bool,
}

impl LiveAsyncApiClient {
    /// Build a fresh live client. The arguments mirror the subset of
    /// `AnthropicRuntimeClient` state required to lower an
    /// [`ApiRequest`] into the wire shape.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: ProviderClient,
        model: String,
        auth_route: AuthRoute,
        enable_tools: bool,
        allowed_tools: Option<AllowedToolSet>,
        tool_registry: GlobalToolRegistry,
        thinking: Option<api::ThinkingConfig>,
        named_effort: Option<api::EffortLevel>,
        effort_band_ceiling: Option<api::EffortLevel>,
    ) -> Self {
        Self {
            client,
            model,
            auth_route,
            enable_tools,
            allowed_tools,
            tool_registry,
            thinking,
            named_effort,
            effort_band_ceiling,
            login_look_every: api::CLAUDE_LOGIN_LOOK_EVERY,
            attendance: None,
            active_effort_tx: None,
            cost_session: None,
            beside_turn: false,
        }
    }

    /// Write what every answer cost under `session_id`.
    #[must_use]
    pub(crate) fn with_cost_session(mut self, session_id: &str) -> Self {
        self.cost_session = Some(session_id.to_string());
        self
    }

    /// Write what an answer to `request` cost. Anthropic's client writes its
    /// own rows; no other provider's does.
    fn record_cost(&self, request: &MessageRequest, events: &mut Vec<AssistantEvent>) {
        let Some(session_id) = self.cost_session.as_deref() else {
            return;
        };
        let provider = self.client.provider_kind();
        if self.beside_turn {
            runtime::record_non_anthropic_usage_beside_turn(session_id, provider, request, events);
        } else {
            runtime::record_non_anthropic_prompt_cache_usage(session_id, provider, request, events);
        }
    }

    /// Attach a watch sender that receives the concrete effort level resolved
    /// for each outgoing wire request.
    #[must_use]
    pub(crate) fn with_active_effort_tx(
        mut self,
        tx: tokio::sync::watch::Sender<Option<api::EffortLevel>>,
    ) -> Self {
        self.active_effort_tx = Some(tx);
        self
    }
}

impl AsyncApiClient for LiveAsyncApiClient {
    #[allow(clippy::too_many_lines)]
    fn stream_async<'a>(
        &'a self,
        request: ApiRequest,
        render_tx: mpsc::Sender<RenderBlock>,
        text_block_id: BlockId,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a,
        >,
    > {
        Box::pin(async move {
            let __wire_t = std::time::Instant::now();
            let compaction_summary = request.compaction_summary;
            // Build the wire request off the async executor thread. `convert_messages`
            // re-compresses every historical tool result (uncached) and clones the
            // whole conversation into the provider payload; right after an auto
            // fan-out injects three agents' (often large) outputs into context, that
            // is seconds of pure CPU. Run inline it holds `drive_turn`'s `select!`
            // without yielding, so the spinner *and* input freeze until it returns
            // (the reported ~5s "완전히 얼어붙음" on the first tool call). Hopping to
            // the blocking pool keeps `render_tick` painting while it runs; the
            // owned `request` moves in and every other input is a cheap clone
            // (`tool_registry` is Arc-backed by design).
            let wire = {
                let model = self.model.clone();
                let enable_tools = self.enable_tools;
                let allowed_tools = self.allowed_tools.clone();
                let tool_registry = self.tool_registry.clone();
                let thinking = self.thinking.clone();
                let named_effort = self.named_effort;
                let effort_band_ceiling = self.effort_band_ceiling;
                tokio::task::spawn_blocking(move || {
                    build_message_request(
                        &request,
                        &model,
                        enable_tools,
                        allowed_tools.as_ref(),
                        &tool_registry,
                        thinking,
                        named_effort,
                        effort_band_ceiling,
                    )
                })
                .await
                .map_err(|err| {
                    RuntimeBridgeError::transport(format!("request build task failed: {err}"))
                })?
            };
            if let Some(tx) = self.active_effort_tx.as_ref() {
                let _ = tx.send(resolved_wire_effort(&wire));
            }
            if __wire_t.elapsed().as_millis() >= 50 && runtime::turn_profiling_enabled() {
                eprintln!(
                    "[TURN-SEG] build_message_request = {}ms (offloaded to spawn_blocking; render_tick stays live)",
                    __wire_t.elapsed().as_millis()
                );
            }

            // The shared id generator starts at the runtime's pre-allocated
            // text block id so retry notices and this iteration's streamed
            // blocks sit on one contiguous numbering range.
            let ids = BlockIdGen(Arc::new(AtomicU64::new(text_block_id.0)));
            let retry_ids = ids.clone();
            let retry_tx = render_tx.clone();
            let client = self
                .client
                .clone()
                .with_anthropic_retry_notice_callback(move |notice| {
                    // One classifier for the label, the backoff schedule, and the
                    // quota-escape decision: a row that says "rate limited" while
                    // the retry layer is treating the same error as a provider
                    // overload teaches the user to distrust both.
                    let label = core_types::retry_signal::retry_notice_label(&notice.error);
                    // Surface the underlying cause: a bare "retrying" row left
                    // users unable to tell a 429 from an overload or a network
                    // drop during multi-attempt ladders.
                    let reason = core_types::retry_signal::retry_notice_reason(&notice.error);
                    let text = format!(
                        "{label}; retrying in {:.0}s (attempt {}/{}) — {reason}",
                        notice.delay.as_secs_f64().ceil(),
                        notice.attempt,
                        notice.max_attempts
                    );
                    let _ = retry_tx.try_send(RenderBlock::System {
                        id: retry_ids.next(),
                        level: SystemLevel::Warn,
                        text,
                    });
                });

            // Establish the upstream stream. A cached OAuth bearer that lapsed
            // mid-turn surfaces as a server 401 here (the request path uses a
            // bare snapshot and never refreshes per-request), so the credential
            // is taken again and the request retried instead of failing the
            // turn until the process restarts. The 401 is raised at
            // establishment, before any block is rendered, so the retry never
            // double-renders. Recovery is per-provider: the Anthropic client
            // swaps its bearer in place, while OAuth-backed non-Anthropic
            // clients (Gemini Code Assist / ChatGPT) capture their bearer at
            // construction and only rotate by rebuilding — a plain
            // `with_anthropic_auth` swap is a no-op for them and would retry
            // with the identical stale token and 401 again.
            //
            // A Claude login that cannot be found at all — refused, expired and
            // not renewed by its own CLI, or never there — does not end the
            // turn (t-11045): the request waits here for a login and goes on as
            // the same request once one is back. Every credential this request
            // was refused with is remembered and never sent again, so the loop
            // moves only when a different login appears; the runtime races the
            // request against the turn's cancel, so Esc ends the wait. Only a
            // turn a person attends waits: nobody signs in again for a headless
            // or window-driven turn, which fails as before.
            let mut client = client;
            let mut refused_logins: Vec<Option<String>> = Vec::new();
            let stream = loop {
                let refused = match client.stream_message(&wire).await {
                    Ok(stream) => break stream,
                    Err(err) => err,
                };
                if !(refused.is_unauthorized() || api::is_missing_claude_login(&refused)) {
                    return Err(RuntimeBridgeError::from_api_error(&refused).into());
                }
                let attendance = self.attendance.unwrap_or_else(runtime::declared_attendance);
                if !waits_for_a_claude_login(&client, self.auth_route, attendance) {
                    let Some(recovered) =
                        recover_oauth_client_after_401(&client, self.auth_route).await
                    else {
                        return Err(RuntimeBridgeError::from_api_error(&refused).into());
                    };
                    break recovered
                        .stream_message(&wire)
                        .await
                        .map_err(|err| RuntimeBridgeError::from_api_error(&err))?;
                }
                refused_logins.push(anthropic_bearer(&client).map(str::to_string));
                client = wait_for_a_claude_login(
                    &client,
                    &refused_logins,
                    &render_tx,
                    &ids,
                    self.login_look_every,
                    crate::runtime_support::refresh_claude_oauth_explained,
                )
                .await;
            };

            // Surface the streaming backends' internal mid-stream restarts (a
            // pre-commit stall re-opens the upstream connection transparently and
            // never returns an error the establish-time retry layer above could
            // render, so the turn would otherwise just freeze for the backoff).
            // Covers ChatGPT, OpenAI-compatible, and Gemini Code Assist streams;
            // the Anthropic stream's restart is deliberately silent. Mirrors the
            // establish-time Anthropic notice wording.
            let restart_ids = ids.clone();
            let restart_tx = render_tx.clone();
            let stream = stream
                .for_compaction_summary(compaction_summary)
                .with_stream_retry_notice(move |notice| {
                for block in stream_notice_blocks(&notice, &restart_ids) {
                    let _ = restart_tx.try_send(block);
                }
            });

            let source = HttpSource::new(stream);

            let mut events = AnthropicStream::parse_source_with_events(source, render_tx, ids)
                .await
                .map_err(|err| RuntimeBridgeError::from_stream_error(&err))?
                .events;
            self.record_cost(&wire, &mut events);
            Ok(events)
        })
    }

    /// The URL this client posts a turn to (t-57512); see `destination_of`.
    fn destination(&self) -> Option<String> {
        destination_of(&self.client, api::cloud_gateway_active)
    }

    /// Nobody watches the request it sends: it holds for no login, and the
    /// effort shown stays the turn's.
    fn beside_turn(&self) -> Option<Arc<dyn AsyncApiClient>> {
        Some(Arc::new(Self {
            client: self.client.beside_turn()?,
            attendance: Some(runtime::Attendance::Unattended),
            active_effort_tx: None,
            beside_turn: true,
            ..self.clone()
        }))
    }
}

/// Where a turn on `client` is posted, as that client builds the URL
/// (`{base_url}/v1/messages`), path and port included (t-57512). `None` for
/// any other client, for a base URL that does not parse or carries userinfo,
/// a query or a fragment, and while a cloud gateway carries Anthropic
/// requests elsewhere, which `gateway_active` says. It is asked only for an
/// Anthropic client, so no other client reads the process-wide gateway state.
fn destination_of(
    client: &ProviderClient,
    gateway_active: impl FnOnce() -> bool,
) -> Option<String> {
    let ProviderClient::Anthropic(client) = client else {
        return None;
    };
    if gateway_active() {
        return None;
    }
    let base_url = url::Url::parse(client.base_url()).ok()?;
    if !base_url.username().is_empty()
        || base_url.password().is_some()
        || base_url.query().is_some()
        || base_url.fragment().is_some()
    {
        return None;
    }
    Some(format!("{}/v1/messages", client.base_url().trim_end_matches('/')))
}

/// What a stream notice becomes on screen: a quiet stretch is a PHASE the
/// status line wears (content ends it), a reconnect is a transcript row.
fn stream_notice_block(
    notice: &core_types::StreamRetryNotice,
    ids: &runtime::message_stream::types::BlockIdGen,
) -> RenderBlock {
    match notice.kind {
        core_types::StreamNoticeKind::QuietReasoning => RenderBlock::StreamPhase(
            runtime::message_stream::types::StreamPhase::QuietReasoning {
                since_secs: notice.delay.as_secs(),
            },
        ),
        core_types::StreamNoticeKind::QuietWaiting => RenderBlock::StreamPhase(
            runtime::message_stream::types::StreamPhase::QuietWaiting {
                since_secs: notice.delay.as_secs(),
            },
        ),
        core_types::StreamNoticeKind::Reconnect => {
            let (level, text) = stream_notice_row(notice);
            RenderBlock::System {
                id: ids.next(),
                level,
                text,
            }
        }
    }
}

/// Everything one stream notice puts on the turn's channel: its row or its
/// phase ([`stream_notice_block`]), and for a reconnect the `Retrying` phase a
/// turn's own retry sends too (t-69472). The Working line and the window's
/// activity card then say the turn is reconnecting — the attempt, and the
/// pause counted down — until the stream's text or a quiet-stretch notice
/// says it is live again.
pub(crate) fn stream_notice_blocks(
    notice: &core_types::StreamRetryNotice,
    ids: &runtime::message_stream::types::BlockIdGen,
) -> Vec<RenderBlock> {
    let mut blocks = vec![stream_notice_block(notice, ids)];
    if notice.kind == core_types::StreamNoticeKind::Reconnect {
        // Whole seconds rounded up, as the row says them.
        let delay_secs = notice.delay.as_secs() + u64::from(notice.delay.subsec_nanos() > 0);
        blocks.push(RenderBlock::StreamPhase(
            runtime::message_stream::types::StreamPhase::Retrying {
                // The row's count: the requests sent, the first one included.
                attempt: notice.attempt.saturating_add(1),
                delay_secs,
            },
        ));
    }
    blocks
}

/// The transcript row for a reconnect notice: a warning with the
/// backoff/attempt detail. Pure so the wording is unit-testable. A quiet
/// stretch is a phase, not a row ([`stream_notice_block`]); its arm here only
/// keeps the match whole.
fn stream_notice_row(notice: &core_types::StreamRetryNotice) -> (SystemLevel, String) {
    match notice.kind {
        core_types::StreamNoticeKind::QuietReasoning | core_types::StreamNoticeKind::QuietWaiting => (
            SystemLevel::Info,
            format!(
                "{} ({}s+ without visible output)",
                notice.label,
                notice.delay.as_secs()
            ),
        ),
        core_types::StreamNoticeKind::Reconnect => (
            SystemLevel::Warn,
            match &notice.no_progress {
                // zo cut the attempt itself: the row names the model and the wait,
                // and where the cut stands before zo stops sending the request.
                Some(cut) => format!(
                    "{}, {}; sending it again in {:.0}s",
                    core_types::retry_signal::no_progress_words(&cut.model, cut.waited, ""),
                    core_types::retry_signal::no_progress_cut_words(cut.cut, cut.of),
                    notice.delay.as_secs_f64().ceil(),
                ),
                // The notice counts restarts; the row counts the requests sent, the
                // first one included — the count the error names once the ladder is
                // spent.
                None => format!(
                    "{}; reconnecting in {:.0}s (attempt {}/{})",
                    notice.label,
                    notice.delay.as_secs_f64().ceil(),
                    notice.attempt.saturating_add(1),
                    notice.max_attempts.saturating_add(1)
                ),
            },
        ),
    }
}

/// A model client can renew a refused bearer. Native Antigravity requests
/// never take this path. The official CLI owns its own login lifecycle.
async fn recover_oauth_client_after_401(
    client: &ProviderClient,
    auth_route: AuthRoute,
) -> Option<ProviderClient> {
    if matches!(
        client,
        ProviderClient::ChatGpt(_)
    ) {
        let provider_kind = client.provider_kind();
        // Carry the session-pinned prompt-cache scope onto the fresh client:
        // the rebuild replaces the whole instance, and losing the scope here
        // would roll the provider cache key on every 401 recovery.
        let cache_scope = client.pinned_cache_scope().map(str::to_string);
        return tokio::task::spawn_blocking(move || {
            let rebuilt = ProviderClient::from_provider_kind_with_auth_route(
                provider_kind,
                auth_route,
            )
            .ok()?;
            Some(match cache_scope {
                Some(scope) => rebuilt.with_cache_scope(&scope),
                None => rebuilt,
            })
        })
        .await
        .ok()
        .flatten();
    }

    if auth_route == AuthRoute::ApiKey || !matches!(client, ProviderClient::Anthropic(_)) {
        return None;
    }
    let fresh = crate::runtime_support::refresh_claude_oauth().await?;
    Some(client.clone().with_anthropic_auth(fresh))
}

/// The bearer an Anthropic client sends, when it sends one.
fn anthropic_bearer(client: &ProviderClient) -> Option<&str> {
    match client {
        ProviderClient::Anthropic(client) => client.auth().bearer_token(),
        _ => None,
    }
}

/// Whether a request refused for its credential waits for a Claude login: an
/// Anthropic client on a subscription route holding a login or none, in a
/// turn a person attends. A key — pinned by the route or set in the
/// environment — that is refused is a bad key, not a login a person brings
/// back, and fails as it always did; so does a refused login in a turn nobody
/// attends (a headless run, or a turn the window or the goal controller
/// drives): only a person signs in again, and a wait there would only hang it.
fn waits_for_a_claude_login(
    client: &ProviderClient,
    auth_route: AuthRoute,
    attendance: runtime::Attendance,
) -> bool {
    attendance == runtime::Attendance::Attended
        && match client {
            ProviderClient::Anthropic(anthropic) => {
                auth_route != AuthRoute::ApiKey && anthropic.auth().api_key().is_none()
            }
            _ => false,
        }
}

/// The one row a held request shows: why, and the ways back this build has,
/// said once — a why that already names them is not followed by them again.
fn claude_login_needed_row(why: &str) -> String {
    if why.contains(api::CLAUDE_SIGN_IN_AGAIN) {
        return format!(
            "Claude login needed — {why}. This turn waits and goes on by itself once a login is back."
        );
    }
    format!(
        "Claude login needed — {why}. This turn waits and goes on by itself once a login is back ({}).",
        api::CLAUDE_SIGN_IN_AGAIN
    )
}

/// The row that says the wait is over.
const CLAUDE_LOGIN_BACK: &str = "Claude login is back — this turn goes on";

/// Take the Claude login again from the stores and hand back a client that
/// carries one this request was not refused with (t-11045). `look` resolves
/// the credential chain — the store the CLI keeps, renewed by its own CLI when
/// it expired; zo's own saved login; the environment — and is asked at once
/// (a lapsed bearer is usually just renewed), then, when it finds nothing
/// new, once every `every` after one row that says why and how to bring a
/// login back. A look re-reads; it never renews on a timer: a renewal that
/// did not bring the login back is not asked again, and the answer to it is a
/// person. The caller's cancel ends the wait.
async fn wait_for_a_claude_login<L, F>(
    client: &ProviderClient,
    refused: &[Option<String>],
    render_tx: &mpsc::Sender<RenderBlock>,
    ids: &BlockIdGen,
    every: std::time::Duration,
    mut look: L,
) -> ProviderClient
where
    L: FnMut() -> F,
    F: std::future::Future<Output = Result<api::AuthSource, api::CredentialMiss>>,
{
    let mut announced = false;
    loop {
        let why = match look().await {
            Ok(auth)
                if !refused
                    .iter()
                    .any(|login| login.as_deref() == auth.bearer_token()) =>
            {
                if announced {
                    let _ = render_tx.try_send(RenderBlock::System {
                        id: ids.next(),
                        level: SystemLevel::Info,
                        text: CLAUDE_LOGIN_BACK.to_string(),
                    });
                }
                return client.clone().with_anthropic_auth(auth);
            }
            Ok(_) => "the Claude login zo holds was refused".to_string(),
            Err(api::CredentialMiss::Absent) => "no Claude login is kept".to_string(),
            Err(api::CredentialMiss::Unusable(why)) => why,
        };
        if !announced {
            let _ = render_tx.try_send(RenderBlock::System {
                id: ids.next(),
                level: SystemLevel::Warn,
                text: claude_login_needed_row(&why),
            });
            announced = true;
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
pub(in crate::session) mod tests {
    use super::*;

    use runtime::CLAUDE_CODE_IDENTITY;
    use serde_json::json;

    fn block_text(block: &api::SystemBlock) -> &str {
        let api::SystemBlock::Text { text, .. } = block;
        text
    }

    fn block_cache(block: &api::SystemBlock) -> Option<&api::CacheControl> {
        let api::SystemBlock::Text { cache_control, .. } = block;
        cache_control.as_ref()
    }

    fn advertised_tool_names(
        registry: &GlobalToolRegistry,
        model: &str,
    ) -> std::collections::BTreeSet<String> {
        advertised_tool_names_for_messages(registry, model, Vec::new())
    }

    fn advertised_tool_names_for_messages(
        registry: &GlobalToolRegistry,
        model: &str,
        messages: Vec<runtime::ConversationMessage>,
    ) -> std::collections::BTreeSet<String> {
        let request = ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(messages),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        };
        build_message_request(&request, model, true, None, registry, None, None, None)
            .tools
            .unwrap_or_default()
            .into_iter()
            .map(|tool| tool.name)
            .collect()
    }

    #[test]
    fn loop_schedule_changes_only_the_loop_turn_request() {
        let _lock = crate::test_env_lock();
        let registry = GlobalToolRegistry::builtin();
        let outside = advertised_tool_names(&registry, "claude-sonnet-4-6");
        assert!(!outside.contains(crate::autonomy::wakeup::TOOL_NAME));

        let _scope = crate::autonomy::wakeup::begin_scope();
        let inside = advertised_tool_names(&registry, "claude-sonnet-4-6");

        // Named, not counted: a count that is off by one says nothing about which tool came or went.
        let want = crate::autonomy::wakeup::TOOL_NAME.to_string();
        let added: Vec<&String> = inside.difference(&outside).collect();
        let gone: Vec<&String> = outside.difference(&inside).collect();
        assert_eq!(added, vec![&want], "inside the scope exactly the loop tool is added (gone: {gone:?})");
        assert!(gone.is_empty(), "the scope takes nothing away: {gone:?}");
    }

    /// The governor's per-request effort replaces the turn's, and re-sizes
    /// the legacy budget from the ladder preset that sends the new level —
    /// which is what lets a step go DOWN past the budget merge.
    #[test]
    fn a_step_effort_replaces_the_turns_and_resizes_the_budget_from_the_ladder() {
        use api::EffortLevel as L;
        let mut request = ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(Vec::new()),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        };
        // No step: byte-identical to the turn's own reading.
        let turn = request_effort(&request, Some(L::Xhigh), Some(L::Max), Some(28_000));
        assert_eq!(
            turn,
            RequestEffort { named: Some(L::Xhigh), band_ceiling: Some(L::Max), budget: Some(28_000) }
        );
        // A step a rung down on the Smart band: both ends move, the budget is
        // High's own, and the merge below cannot raise it back.
        request.effort_step = Some(runtime::EffortStep { effort: L::High, band_ceiling: Some(L::Xhigh) });
        let down = request_effort(&request, Some(L::Xhigh), Some(L::Max), Some(28_000));
        assert_eq!(
            down,
            RequestEffort {
                named: Some(L::High),
                band_ceiling: Some(L::Xhigh),
                budget: Some(crate::effort::Effort::High.budget())
            }
        );
        assert_eq!(effort_with_budget_floor(down.named, down.budget, down.band_ceiling), Some(L::High));
        // A static pin lowered a rung: no band, the pin's budget replaced.
        request.effort_step = Some(runtime::EffortStep { effort: L::Medium, band_ceiling: None });
        let pin = request_effort(&request, Some(L::High), None, Some(10_000));
        assert_eq!(pin.budget, Some(crate::effort::Effort::Medium.budget()));
        assert_eq!(effort_with_budget_floor(pin.named, pin.budget, pin.band_ceiling), Some(L::Medium));
        // Thinking off stays off whatever the step says.
        assert_eq!(request_effort(&request, None, None, None).budget, None);
    }

    #[test]
    fn effort_ceiling_only_lowers_and_never_raises_or_enables_effort() {
        use api::EffortLevel as L;
        let mut request = ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(Vec::new()),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: Some(L::Medium),
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        };
        // Configured Low must never be raised to Medium by a Medium ceiling.
        let low = request_effort(
            &request,
            Some(L::Low),
            None,
            Some(crate::effort::Effort::Low.budget()),
        );
        assert_eq!(
            low,
            RequestEffort {
                named: Some(L::Low),
                band_ceiling: None,
                budget: Some(crate::effort::Effort::Low.budget()),
            }
        );
        // Effort off must stay off under any ceiling.
        assert_eq!(
            request_effort(&request, None, None, None),
            RequestEffort { named: None, band_ceiling: None, budget: None }
        );
        // Pinned High under Low ceiling lowers to pinned Low (no band added).
        request.effort_ceiling = Some(L::Low);
        let lowered_pin = request_effort(
            &request,
            Some(L::High),
            None,
            Some(crate::effort::Effort::High.budget()),
        );
        assert_eq!(
            lowered_pin,
            RequestEffort {
                named: Some(L::Low),
                band_ceiling: None,
                budget: Some(crate::effort::Effort::Low.budget()),
            }
        );
        // Banded Smart Xhigh..Max under Medium ceiling lowers both ends to Medium.
        request.effort_ceiling = Some(L::Medium);
        let lowered_band = request_effort(&request, Some(L::Xhigh), Some(L::Max), Some(28_000));
        assert_eq!(
            lowered_band,
            RequestEffort {
                named: Some(L::Medium),
                band_ceiling: Some(L::Medium),
                budget: Some(crate::effort::Effort::Medium.budget()),
            }
        );
    }

    fn request_with_tool_history(name: &str) -> ApiRequest {
        ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(vec![
                runtime::ConversationMessage::assistant(vec![
                    runtime::ContentBlock::ToolUse {
                        id: "tool-1".to_string(),
                        name: name.to_string(),
                        input: r#"{"issue":"TS-8502"}"#.to_string(),
                    },
                ]),
                runtime::ConversationMessage::tool_result(
                    "tool-1",
                    name,
                    r#"{"key":"TS-8502"}"#,
                    false,
                ),
            ]),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        }
    }

    fn wire_history_text(request: &MessageRequest) -> String {
        request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                api::InputContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn anthropic_keeps_resolvable_unadvertised_mcp_history_on_the_wire() {
        let tool_name = "mcp__atlassian__getJiraIssue";
        let registry = GlobalToolRegistry::builtin()
            .with_runtime_tools(vec![tools::RuntimeToolDefinition {
                name: tool_name.to_string(),
                description: Some("fetch one Jira issue".to_string()),
                input_schema: json!({ "type": "object" }),
                required_permission: runtime::PermissionMode::ReadOnly,
            }])
            .expect("MCP registry");
        let request = request_with_tool_history(tool_name);

        let wire = build_message_request(
            &request,
            "claude-sonnet-4-6",
            true,
            None,
            &registry,
            None,
            None,
            None,
        );

        assert!(
            wire.tools
                .as_ref()
                .is_some_and(|tools| tools.iter().all(|tool| tool.name != tool_name)),
            "MCP schema must stay deferred from the advertised list"
        );
        assert!(
            matches!(
                &wire.messages[0].content[0],
                api::InputContentBlock::ToolUse { name, .. } if name == tool_name
            ),
            "Anthropic accepts the resolvable MCP tool_use history verbatim: {:?}",
            wire.messages
        );
        assert!(
            matches!(
                &wire.messages[1].content[0],
                api::InputContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == "tool-1"
            ),
            "the paired MCP tool_result must retain its linkage: {:?}",
            wire.messages
        );
    }

    #[test]
    fn tools_disabled_request_lowers_every_tool_block_even_on_anthropic() {
        let _lock = crate::test_env_lock();
        let tool_name = "mcp__atlassian__getJiraIssue";
        let registry = GlobalToolRegistry::builtin()
            .with_runtime_tools(vec![tools::RuntimeToolDefinition {
                name: tool_name.to_string(),
                description: Some("fetch one Jira issue".to_string()),
                input_schema: json!({ "type": "object" }),
                required_permission: runtime::PermissionMode::ReadOnly,
            }])
            .expect("MCP registry");
        let request = request_with_tool_history(tool_name);

        let wire = build_message_request(
            &request,
            "claude-sonnet-4-6",
            false,
            None,
            &registry,
            None,
            None,
            None,
        );

        assert!(wire.tools.is_none(), "tools stay off the wire");
        assert!(
            !wire.messages.iter().flat_map(|m| &m.content).any(|block| matches!(
                block,
                api::InputContentBlock::ToolUse { .. } | api::InputContentBlock::ToolResult { .. }
            )),
            "a request with no tool list cannot carry tool blocks: {:?}",
            wire.messages
        );
        assert!(
            wire_history_text(&wire).contains("Archived tool activity"),
            "the lowered history keeps the archived prose"
        );
    }

    #[test]
    fn openai_compat_rewrites_unadvertised_resolvable_history_as_archived_prose() {
        let tool_name = "TaskList";
        let registry = GlobalToolRegistry::builtin();
        let request = request_with_tool_history(tool_name);

        let wire = build_message_request(
            &request,
            "gpt-5.6-sol",
            true,
            None,
            &registry,
            None,
            None,
            None,
        );
        let text = wire_history_text(&wire);

        assert!(
            wire.tools
                .as_ref()
                .is_some_and(|tools| tools.iter().all(|tool| tool.name != tool_name)),
            "premise: TaskList remains outside this request's tool list"
        );
        assert!(
            wire.messages.iter().flat_map(|message| &message.content).all(
                |block| !matches!(
                    block,
                    api::InputContentBlock::ToolUse { name, .. } if name == tool_name
                )
            ),
            "OpenAI-compatible history outside the request tool list stays rewritten"
        );
        assert!(
            text.contains(
                "Archived tool activity: the tool \"TaskList\" was called earlier. Recorded input: \
                 {\"issue\":\"TS-8502\"}. It remains callable through CapabilityInvoke."
            ),
            "rewrite must be non-imitable archived prose and explain the live route: {text}"
        );
        assert!(
            !text.contains("— tool no longer available]"),
            "old fake-call grammar must be absent: {text}"
        );
    }

    /// The advertised tool set must not move when a deep leg runs.
    ///
    /// It used to: a PLAN or VERIFY leg dropped the four delegation tools from
    /// the wire, and the next ordinary turn put them back. Tool definitions sit
    /// in front of the messages in the cached prefix, so each flip re-billed the
    /// whole conversation behind them — measured at 41% of one day's cache-write,
    /// every occurrence a fully cold read. The leg still may not delegate; that
    /// is now `DEEP_LEG_DELEGATION_TOOLS` denying the call at authorize time
    /// (see `deep_leg_phase_blocks_delegation_tools_without_touching_the_wire`
    /// in the runtime crate), which costs one refused call instead.
    #[test]
    fn a_deep_leg_prompt_does_not_change_the_advertised_tool_set() {
        let _lock = crate::test_env_lock();
        let registry = GlobalToolRegistry::builtin();

        let ordinary = advertised_tool_names_for_messages(
            &registry,
            "gpt-5.6-sol",
            vec![runtime::ConversationMessage::user_text("implement the next change")],
        );
        // The premise is that SOMETHING is advertised to compare against, not
        // that any particular tool is. `Agent` stood here until it was deferred
        // (see `DEFERRED_TOOL_NAMES_EXTRA`); the property under test — a deep
        // leg advertises the same set as an ordinary turn — never depended on
        // which tool that was.
        assert!(
            ordinary.contains(core_types::tool_names::CoreTool::Bash.wire()),
            "premise: the ordinary turn advertises a tool set at all"
        );

        for marker in ["[deep:PLAN] inspect and plan", "[deep:VERIFY] judge the diff"] {
            let leg = advertised_tool_names_for_messages(
                &registry,
                "gpt-5.6-sol",
                vec![runtime::ConversationMessage::user_text(marker)],
            );
            assert_eq!(
                leg, ordinary,
                "{marker} changed the advertised set — that strands the whole prefix"
            );
        }
    }

    /// Deferral holds on every provider, and a lookup does not lift it.
    ///
    /// OpenAI used to front-load the whole deferred set so a `ToolSearch`
    /// activation could not mutate the cached tool prefix — ~55 KB of schema on
    /// every request, including turns that call no tool at all. Activation
    /// replaced that, and cost a prefix rewrite per search instead.
    /// `CapabilityInvoke` ends both: the request a provider sees is the same
    /// before and after any number of searches.
    #[test]
    fn a_lookup_never_lifts_deferral_on_any_provider() {
        let _lock = crate::test_env_lock();
        for model in ["gpt-5.6-sol", "claude-sonnet-4-6"] {
            let registry = GlobalToolRegistry::builtin();
            let before = advertised_tool_names(&registry, model);
            for name in ["WebFetch", "Workflow", "TaskList", "REPL", "SpawnMultiAgent"] {
                assert!(!before.contains(name), "{model} must defer {name}");
            }
            assert!(
                before.contains("CapabilityInvoke"),
                "{model} must carry the door that makes deferral workable"
            );

            let output = registry.search("select:Workflow", 3, None, None);
            assert_eq!(output.matches, vec!["Workflow".to_string()]);
            assert_eq!(
                advertised_tool_names(&registry, model),
                before,
                "{model}: a lookup rewrote the advertised tool block"
            );
        }
    }

    /// Advertisement no longer varies by provider: the deferred set is the same
    /// wherever the turn is routed, so swapping models mid-session cannot
    /// change the tool surface underneath the model.
    #[test]
    fn builtin_advertisement_is_identical_across_a_model_swap() {
        let _lock = crate::test_env_lock();
        let registry = GlobalToolRegistry::builtin();
        let openai = advertised_tool_names(&registry, "gpt-5.6-sol");
        let anthropic = advertised_tool_names(&registry, "claude-sonnet-4-6");

        assert_eq!(openai, anthropic);
        for name in ["WebFetch", "Workflow", "TaskList", "REPL"] {
            assert!(!openai.contains(name), "{name} stays deferred on both");
        }
    }

    /// Tests that read the advertised tools hold the env lock: the loop tool
    /// rides a process-wide scope, so a reader without it can see the extra tool.
    #[test]
    fn advertisement_readers_wait_out_a_loop_scope() {
        type Reader = fn();
        let readers: [Reader; 4] = [
            a_lookup_never_lifts_deferral_on_any_provider,
            builtin_advertisement_is_identical_across_a_model_swap,
            a_deep_leg_prompt_does_not_change_the_advertised_tool_set,
            tools_disabled_request_lowers_every_tool_block_even_on_anthropic,
        ];
        for reader in readers {
            let lock = crate::test_env_lock();
            let scope = crate::autonomy::wakeup::begin_scope();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let checker = std::thread::spawn(move || {
                started_tx.send(()).expect("main is waiting");
                let outcome = std::panic::catch_unwind(reader);
                let _ = done_tx.send(());
                outcome
            });
            let entered = started_rx.recv_timeout(std::time::Duration::from_secs(10));
            // A reader holding the lock cannot finish while this thread holds it.
            let finished = entered.is_ok()
                && done_rx.recv_timeout(std::time::Duration::from_millis(500)).is_ok();
            drop(scope);
            drop(lock);
            let outcome = checker.join().expect("checker thread");
            assert!(entered.is_ok(), "the reader never started");
            assert!(!finished, "a reader finished while a loop scope was open");
            assert!(outcome.is_ok(), "the reader failed once the scope closed");
        }
    }

    /// The quiet-reasoning heartbeat must read as information, never as a
    /// reconnect warning — its whole point is "nothing is wrong".
    #[test]
    fn quiet_reasoning_notice_renders_as_info_not_reconnect() {
        let quiet = core_types::StreamRetryNotice {
            kind: core_types::StreamNoticeKind::QuietReasoning,
            label: "model reasoning silently — stream alive",
            attempt: 0,
            max_attempts: 0,
            delay: std::time::Duration::from_secs(61),
            no_progress: None,
        };
        // A quiet stretch is a PHASE the status line wears, never a transcript
        // row: a long turn left five such rows behind (2026-09-07).
        let ids = runtime::message_stream::types::BlockIdGen(std::sync::Arc::new(
            std::sync::atomic::AtomicU64::new(1),
        ));
        match stream_notice_block(&quiet, &ids) {
            RenderBlock::StreamPhase(runtime::message_stream::types::StreamPhase::QuietReasoning {
                since_secs,
            }) => assert_eq!(since_secs, 61),
            other => panic!("a quiet stretch is a phase, not a row: {other:?}"),
        }

        let reconnect = core_types::StreamRetryNotice {
            kind: core_types::StreamNoticeKind::Reconnect,
            label: "connection dropped",
            attempt: 2,
            max_attempts: 3,
            delay: std::time::Duration::from_secs(4),
            no_progress: None,
        };
        let (level, text) = stream_notice_row(&reconnect);
        assert_eq!(level, SystemLevel::Warn);
        // The notice counts restarts; the row counts the requests sent, the first
        // one included — the count the error names once the ladder is spent.
        assert!(text.contains("reconnecting in 4s (attempt 3/4)"), "text: {text}");
    }

    /// An attempt zo cut because its model made no progress in time is named by that
    /// model and the wait, with the cut's place in the run after which zo stops
    /// sending the request — never as a transient provider error (t-68710).
    #[test]
    fn a_cut_for_no_progress_names_the_model_and_the_wait() {
        let cut = core_types::StreamRetryNotice {
            kind: core_types::StreamNoticeKind::Reconnect,
            label: "no progress from the model",
            attempt: 1,
            max_attempts: 7,
            delay: std::time::Duration::from_millis(1_200),
            no_progress: Some(core_types::NoProgressCut {
                model: "gpt-6.1-sol".to_string(),
                waited: std::time::Duration::from_secs(240),
                cut: 1,
                of: 2,
            }),
        };
        let (level, text) = stream_notice_row(&cut);
        assert_eq!(level, SystemLevel::Warn);
        assert_eq!(
            text,
            "gpt-6.1-sol made no progress for 240s, so zo cut the request (1/2); \
             sending it again in 2s"
        );
    }

    #[test]
    fn build_message_request_preserves_named_ultra_alongside_20k_budget() {
        let request = ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(Vec::new()),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        };
        let wire = build_message_request(
            &request,
            "gpt-5.6-sol",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            Some(api::ThinkingConfig::enabled(20_000)),
            Some(api::EffortLevel::Ultra),
            None,
        );
        assert_eq!(wire.thinking.unwrap().budget_tokens, Some(20_000));
        assert_eq!(wire.effort, Some(api::EffortLevel::Ultra));
        assert_eq!(wire.effort_band_ceiling, None);

        assert_eq!(
            effort_with_budget_floor(Some(api::EffortLevel::Low), Some(16_000), None),
            Some(api::EffortLevel::Xhigh),
            "a deep-gate floor must still raise lower named tiers"
        );
        assert_eq!(
            effort_with_budget_floor(Some(api::EffortLevel::Ultra), Some(24_000), None),
            Some(api::EffortLevel::Ultra),
            "a budget floor must never lower explicit Ultra"
        );
    }

    #[test]
    fn build_message_request_strips_provider_qualification_from_wire_model() {
        let request = ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(Vec::new()),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        };
        let wire = build_message_request(
            &request,
            "google/gemini-3.6-flash",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            None,
            None,
            None,
        );
        assert_eq!(wire.model, "gemini-3.6-flash");
    }

    #[test]
    fn build_message_request_bypasses_the_budget_floor_for_a_banded_smart_request() {
        // The seam bug this defuses: Smart's ever-present 28k legacy budget
        // resolves via `effort_level_for_budget` to Max (rank 4), which would
        // outrank the intended Xhigh band floor (rank 3) in the normal merge
        // and silently re-pin static Max — destroying the whole point of the
        // dynamic band. `effort_band_ceiling: Some(_)` must bypass that merge.
        let request = ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(Vec::new()),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        };
        let wire = build_message_request(
            &request,
            "gpt-5.6-sol",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            // Smart's legacy 28k budget — would derive Max via
            // `effort_level_for_budget` if the merge were not bypassed.
            Some(api::ThinkingConfig::enabled(28_000)),
            Some(api::EffortLevel::Xhigh),
            Some(api::EffortLevel::Max),
        );
        assert_eq!(
            wire.effort,
            Some(api::EffortLevel::Xhigh),
            "banded floor must survive the 28k budget untouched, not get re-pinned to Max"
        );
        assert_eq!(wire.effort_band_ceiling, Some(api::EffortLevel::Max));
        // The thinking budget NUMBER itself is unaffected by the bypass — it
        // still rides for Anthropic's adaptive-thinking token accounting.
        assert_eq!(wire.thinking.unwrap().budget_tokens, Some(28_000));

        assert_eq!(
            effort_with_budget_floor(
                Some(api::EffortLevel::Xhigh),
                Some(24_000),
                Some(api::EffortLevel::Ultra)
            ),
            Some(api::EffortLevel::Xhigh),
            "Some(ceiling) bypasses the merge entirely, regardless of the budget"
        );
    }

    #[test]
    fn resolved_wire_effort_reflects_band_difficulty_and_model_ceiling() {
        let light_request = ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(vec![runtime::ConversationMessage::user_text("hi")]),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        };
        let fable_light_wire = build_message_request(
            &light_request,
            "claude-fable-5",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            Some(api::ThinkingConfig::enabled(28_000)),
            Some(api::EffortLevel::Xhigh),
            Some(api::EffortLevel::Max),
        );
        assert_eq!(resolved_wire_effort(&fable_light_wire), Some(api::EffortLevel::Xhigh));

        let opus46_light_wire = build_message_request(
            &light_request,
            "claude-opus-4-6",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            Some(api::ThinkingConfig::enabled(28_000)),
            Some(api::EffortLevel::Xhigh),
            Some(api::EffortLevel::Max),
        );
        assert_eq!(resolved_wire_effort(&opus46_light_wire), Some(api::EffortLevel::High));

        let heavy_prompt = format!("please architect and debug: {}", "x".repeat(650));
        let heavy_request = ApiRequest {
            messages: Arc::new(vec![runtime::ConversationMessage::user_text(&heavy_prompt)]),
            ..light_request
        };
        let heavy_wire = build_message_request(
            &heavy_request,
            "claude-fable-5",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            Some(api::ThinkingConfig::enabled(28_000)),
            Some(api::EffortLevel::Xhigh),
            Some(api::EffortLevel::Max),
        );
        assert_eq!(resolved_wire_effort(&heavy_wire), Some(api::EffortLevel::Max));

        let gemini_wire = build_message_request(
            &heavy_request,
            "gemini-3.5-flash",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            Some(api::ThinkingConfig::enabled(28_000)),
            Some(api::EffortLevel::Xhigh),
            Some(api::EffortLevel::Max),
        );
        assert_eq!(resolved_wire_effort(&gemini_wire), Some(api::EffortLevel::High));

        let off_wire = build_message_request(
            &heavy_request,
            "claude-opus-4-6",
            false,
            None,
            &GlobalToolRegistry::builtin(),
            None,
            None,
            None,
        );
        assert_eq!(resolved_wire_effort(&off_wire), None);
    }

    #[test]
    fn splits_identity_static_and_dynamic_dropping_the_marker() {
        let prompt = format!(
            "{CLAUDE_CODE_IDENTITY}\n\n# Static guidance\nrules\n\n{}\n\n# Project context\ngit dirty",
            runtime::SYSTEM_PROMPT_DYNAMIC_BOUNDARY
        );
        let blocks = split_system_with_identity(&prompt);

        assert_eq!(blocks.len(), 3, "identity + static + dynamic");
        // Identity must be the verbatim first block with no cache_control
        // (Claude Max OAuth fingerprint requirement).
        assert_eq!(block_text(&blocks[0]), CLAUDE_CODE_IDENTITY);
        assert!(block_cache(&blocks[0]).is_none());
        // Static scaffolding caches independently of the dynamic tail.
        assert!(block_text(&blocks[1]).contains("# Static guidance"));
        assert_eq!(
            block_cache(&blocks[1]),
            Some(&api::CacheControl::ephemeral_1h())
        );
        // Dynamic context after the boundary.
        assert!(block_text(&blocks[2]).contains("# Project context"));
        assert_eq!(
            block_cache(&blocks[2]),
            Some(&api::CacheControl::ephemeral_1h())
        );
        // The marker itself never reaches the model.
        for block in &blocks {
            assert!(
                !block_text(block).contains(runtime::SYSTEM_PROMPT_DYNAMIC_BOUNDARY),
                "boundary marker must be stripped from every block"
            );
        }
    }

    #[test]
    fn collapses_to_identity_plus_static_when_dynamic_is_empty() {
        let prompt = format!(
            "{CLAUDE_CODE_IDENTITY}\n\n# Static guidance\nrules\n\n{}",
            runtime::SYSTEM_PROMPT_DYNAMIC_BOUNDARY
        );
        let blocks = split_system_with_identity(&prompt);
        assert_eq!(
            blocks.len(),
            2,
            "empty dynamic tail produces no trailing block"
        );
        assert_eq!(block_text(&blocks[0]), CLAUDE_CODE_IDENTITY);
        assert!(block_text(&blocks[1]).contains("# Static guidance"));
    }

    #[test]
    fn caches_whole_body_when_no_boundary_present() {
        // A custom system prompt with no identity and no boundary marker is
        // cached as a single block (back-compat with bare `--system-prompt`).
        let blocks = split_system_with_identity("custom system prompt");
        assert_eq!(blocks.len(), 1);
        assert_eq!(block_text(&blocks[0]), "custom system prompt");
        assert_eq!(
            block_cache(&blocks[0]),
            Some(&api::CacheControl::ephemeral_1h())
        );
    }

    /// The wait's three answers (t-11045): a look that finds a new login at
    /// once goes on silently (a lapsed bearer renewed); one that finds nothing
    /// says why once and looks again until a login this request was not
    /// refused with appears; a look that hands back the refused login keeps
    /// waiting.
    #[test]
    fn a_held_request_goes_on_only_with_a_login_it_was_not_refused_with() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let client = ProviderClient::Anthropic(api::AnthropicClient::from_auth(
            api::AuthSource::BearerToken("refused".to_string()),
        ));
        let refused = vec![Some("refused".to_string())];
        let every = std::time::Duration::from_millis(1);

        let (tx, mut rx) = mpsc::channel(8);
        let renewed = runtime.block_on(wait_for_a_claude_login(
            &client,
            &refused,
            &tx,
            &BlockIdGen::default(),
            every,
            || async { Ok(api::AuthSource::BearerToken("renewed".to_string())) },
        ));
        assert_eq!(anthropic_bearer(&renewed), Some("renewed"));
        assert!(rx.try_recv().is_err(), "a login found at once needs no row");

        let answers = std::sync::Mutex::new(std::collections::VecDeque::from([
            Err(api::CredentialMiss::Unusable("the sign-in expired".to_string())),
            Ok(api::AuthSource::BearerToken("refused".to_string())),
            Err(api::CredentialMiss::Absent),
            Ok(api::AuthSource::BearerToken("signed-in-again".to_string())),
        ]));
        let looks = std::sync::atomic::AtomicUsize::new(0);
        let back = runtime.block_on(wait_for_a_claude_login(
            &client,
            &refused,
            &tx,
            &BlockIdGen::default(),
            every,
            || {
                looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let answer = answers.lock().expect("answers").pop_front().expect("an answer");
                async move { answer }
            },
        ));
        assert_eq!(anthropic_bearer(&back), Some("signed-in-again"));
        assert_eq!(looks.load(std::sync::atomic::Ordering::SeqCst), 4);
        let mut rows = Vec::new();
        while let Ok(RenderBlock::System { text, .. }) = rx.try_recv() {
            rows.push(text);
        }
        assert_eq!(rows.len(), 2, "one row for the wait, one for its end: {rows:?}");
        assert!(rows[0].starts_with("Claude login needed — the sign-in expired."), "{rows:?}");
        assert!(rows[0].contains(api::CLAUDE_SIGN_IN_AGAIN), "{rows:?}");
        assert_eq!(rows[1], CLAUDE_LOGIN_BACK);
    }

    /// A reason that already says how to sign in again — the keychain's
    /// reasons for an unusable sign-in do — is not followed by the same road
    /// a second time; a reason that does not is followed by it once.
    #[test]
    fn a_login_row_names_the_way_back_once() {
        let named = format!(
            "the Claude Code sign-in expired and its own CLI could not renew it — {}",
            api::CLAUDE_SIGN_IN_AGAIN
        );
        for why in [named.as_str(), "the sign-in expired"] {
            let row = claude_login_needed_row(why);
            assert_eq!(row.matches(api::CLAUDE_SIGN_IN_AGAIN).count(), 1, "{row}");
        }
    }

    /// One request as the endpoint heard it: the headers, then as much body as
    /// they announce.
    async fn one_request(socket: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut request = Vec::new();
        let mut chunk = [0_u8; 8192];
        while let Ok(read) = socket.read(&mut chunk).await {
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&request).to_string();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&request).to_string()
    }

    /// `body` as a whole streamed answer.
    fn streamed(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// An endpoint that answers only the login it was told to expect: a
    /// request without it gets the 401 a revoked or expired login gets, one
    /// with it a short streamed answer. Every authorization it saw is kept.
    /// (The mock API answers without any login — the client lets a loopback
    /// endpoint go unauthenticated — so it cannot stand in for a refusal.)
    async fn a_login_gate(expected: &'static str) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the gate");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let heard = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let text = one_request(&mut socket).await;
                let authorization = text
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("authorization").then(|| value.trim().to_string())
                    })
                    .unwrap_or_default();
                heard.lock().expect("seen").push(authorization.clone());
                let reply = if authorization == format!("Bearer {expected}") {
                    streamed(concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_gate\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-6\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"back\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                    ))
                } else {
                    let body = r#"{"type":"error","error":{"type":"authentication_error","message":"OAuth token has expired"}}"#;
                    format!(
                        "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (base_url, seen)
    }

    /// A world with no Claude login in it: an empty zo home, an empty Claude
    /// folder the store rule reads — where a person's new login lands — and
    /// no keychain, key or model list. The caller holds the test env lock.
    pub(in crate::session) struct NoLoginAnywhere {
        store: tempfile::TempDir,
        _home: tempfile::TempDir,
        _env: Vec<crate::support::EnvVarGuard>,
    }

    impl NoLoginAnywhere {
        pub(in crate::session) fn new() -> Self {
            let home = tempfile::tempdir().expect("an empty zo home");
            let store = tempfile::tempdir().expect("the Claude folder");
            let home_path = home.path().to_str().expect("utf8 home");
            let store_path = store.path().to_str().expect("utf8 store");
            let env = vec![
                crate::support::EnvVarGuard::set("ZO_CONFIG_HOME", Some(home_path)),
                crate::support::EnvVarGuard::set("ZO_HOME", None),
                crate::support::EnvVarGuard::set("HOME", Some(home_path)),
                crate::support::EnvVarGuard::set("CLAUDE_CONFIG_DIR", Some(store_path)),
                crate::support::EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1")),
                crate::support::EnvVarGuard::set("ZO_DISABLE_MODEL_DISCOVERY", Some("1")),
                crate::support::EnvVarGuard::set("ANTHROPIC_API_KEY", None),
                crate::support::EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", None),
            ];
            api::managed_account::clear();
            api::invalidate_claude_code_keychain_cache();
            crate::runtime_support::forget_cached_claude_auth();
            Self {
                store,
                _home: home,
                _env: env,
            }
        }
    }

    impl Drop for NoLoginAnywhere {
        fn drop(&mut self) {
            crate::runtime_support::forget_cached_claude_auth();
            api::managed_account::clear();
        }
    }

    /// A live client whose login was refused, in a turn attended as
    /// `attendance`, and the turn's one request. The gate it talks to answers
    /// only `signed-in-again`, the login a person brings back; the third part
    /// is what the gate heard.
    async fn a_refused_request(
        attendance: runtime::Attendance,
    ) -> (LiveAsyncApiClient, ApiRequest, Arc<std::sync::Mutex<Vec<String>>>) {
        let (gate, seen) = a_login_gate("signed-in-again").await;
        let client = ProviderClient::Anthropic(
            api::AnthropicClient::from_auth(api::AuthSource::BearerToken(
                "refused-login".to_string(),
            ))
            .with_base_url(gate),
        );
        let mut live = LiveAsyncApiClient::new(
            client,
            "claude-sonnet-4-6".to_string(),
            AuthRoute::Auto,
            false,
            None,
            GlobalToolRegistry::builtin(),
            None,
            None,
            None,
        );
        live.login_look_every = std::time::Duration::from_millis(20);
        live.attendance = Some(attendance);
        (live, go_on(), seen)
    }

    /// A turn's shortest request.
    fn go_on() -> ApiRequest {
        ApiRequest {
            system_prompt: Arc::from(Vec::<String>::new()),
            wire_reminders: Arc::from(Vec::<String>::new()),
            messages: Arc::new(vec![runtime::ConversationMessage::user_text("go on")]),
            tool_choice: None,
            effort_override: None,
            effort_step: None,
            effort_ceiling: None,
            model_override: None,
            picture_cap: None,
            compaction_summary: false,
        }
    }

    /// Only the Claude client writes down what its answers cost. An answer of
    /// any other provider leaves its row here, under the session the live
    /// client was given: what it read from the provider's cache apart from the
    /// rest, and whether it ran beside the turn. Without a session nothing is
    /// written.
    #[test]
    fn an_answer_of_another_provider_leaves_what_it_cost_in_the_ledger() {
        use tokio::io::AsyncWriteExt;
        let _lock = crate::test_env_lock();
        let _world = NoLoginAnywhere::new();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind the endpoint");
            let base_url = format!("http://{}/v1", listener.local_addr().expect("addr"));
            tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    one_request(&mut socket).await;
                    let reply = streamed(concat!(
                        "data: {\"id\":\"c1\",\"model\":\"gpt-5.5\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"c1\",\"model\":\"gpt-5.5\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1200,\"completion_tokens\":5,\"prompt_tokens_details\":{\"cached_tokens\":1000}}}\n\n",
                        "data: [DONE]\n\n",
                    ));
                    let _ = socket.write_all(reply.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            });
            let client = api::OpenAiCompatClient::new("a-key", api::OpenAiCompatConfig::openai())
                .with_base_url(base_url);
            let unnamed = LiveAsyncApiClient::new(
                ProviderClient::OpenAi(client),
                "gpt-5.5".to_string(),
                AuthRoute::Auto,
                false,
                None,
                GlobalToolRegistry::builtin(),
                None,
                None,
                None,
            );
            let turn = unnamed.clone().with_cost_session("cost-rows");
            let mut beside = turn.clone();
            beside.beside_turn = true;
            for live in [&turn, &beside, &unnamed] {
                let (render_tx, _render_rx) = mpsc::channel(256);
                live.stream_async(go_on(), render_tx, BlockId(1))
                    .await
                    .expect("the endpoint answers");
            }

            let rows = api::read_request_ledger(&api::PromptCachePaths::for_session("cost-rows").requests_path);
            let costs: Vec<_> = rows
                .iter()
                .map(|row| (row.beside_turn, row.input_uncached, row.cache_read, row.output))
                .collect();
            assert_eq!(costs, vec![(false, 200, 1_000, 5), (true, 200, 1_000, 5)]);
        });
    }

    /// The system rows a request rendered.
    fn system_rows(render_rx: &mut mpsc::Receiver<RenderBlock>) -> Vec<String> {
        let mut rows = Vec::new();
        while let Ok(block) = render_rx.try_recv() {
            if let RenderBlock::System { text, .. } = block {
                rows.push(text);
            }
        }
        rows
    }

    /// A request whose Claude login is gone does not end the turn (t-11045):
    /// it waits where it stands, says why once, and when a login appears in the
    /// store it goes on as the same request, sent with that login.
    #[test]
    fn a_request_whose_claude_login_is_gone_waits_and_goes_on_once_one_is_back() {
        let _lock = crate::test_env_lock();
        let world = NoLoginAnywhere::new();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(async {
            let (live, request, seen) = a_refused_request(runtime::Attendance::Attended).await;
            let (render_tx, mut render_rx) = mpsc::channel(256);
            let held = tokio::spawn(async move {
                live.stream_async(request, render_tx, BlockId(1)).await
            });

            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert!(!held.is_finished(), "the request ended instead of waiting for a login");

            // The person signs in again; the store holds a login.
            std::fs::write(
                world.store.path().join(".credentials.json"),
                r#"{"claudeAiOauth":{"accessToken":"signed-in-again","scopes":["user:inference"]}}"#,
            )
            .expect("the login comes back");
            let events = tokio::time::timeout(std::time::Duration::from_secs(20), held)
                .await
                .expect("the request went on once the login was back")
                .expect("the request task")
                .expect("the same request, answered");
            assert!(!events.is_empty(), "the answer streamed");

            let seen = seen.lock().expect("seen").clone();
            assert_eq!(
                seen,
                vec!["Bearer refused-login".to_string(), "Bearer signed-in-again".to_string()],
                "refused once, sent again only with the login that came back"
            );
            let rows = system_rows(&mut render_rx);
            assert!(
                rows.iter().any(|row| row.starts_with("Claude login needed")),
                "the wait said why: {rows:?}"
            );
            assert!(
                rows.iter().any(|row| row == CLAUDE_LOGIN_BACK),
                "and that it was over: {rows:?}"
            );
        });
    }

    /// Only a person signs in again (t-11045): a turn nobody attends — a
    /// headless run, or a turn the window or the goal controller drives —
    /// does not wait for a login, which would only hang it. Its refused
    /// request fails as it always did, after the one recovery that finds
    /// nothing, and speaks of no wait.
    #[test]
    fn an_unattended_request_whose_claude_login_is_refused_fails_as_before() {
        let _lock = crate::test_env_lock();
        let _world = NoLoginAnywhere::new();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(async {
            let (live, request, seen) = a_refused_request(runtime::Attendance::Unattended).await;
            let (render_tx, mut render_rx) = mpsc::channel(256);
            let answer = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                live.stream_async(request, render_tx, BlockId(1)),
            )
            .await
            .expect("an unattended request waited for a login nobody brings back");
            assert!(answer.is_err(), "the refused request failed");

            assert_eq!(
                seen.lock().expect("seen").clone(),
                vec!["Bearer refused-login".to_string()],
                "sent once, and never again with the login it was refused with"
            );
            let rows = system_rows(&mut render_rx);
            assert!(
                !rows.iter().any(|row| row.starts_with("Claude login needed")),
                "an unattended turn announced a wait: {rows:?}"
            );
        });
    }

    /// A live client of `client` on Sonnet 4.6, as a turn installs one.
    fn live_client_of(client: ProviderClient) -> LiveAsyncApiClient {
        LiveAsyncApiClient::new(
            client,
            "claude-sonnet-4-6".to_string(),
            AuthRoute::Auto,
            false,
            None,
            GlobalToolRegistry::builtin(),
            None,
            None,
            None,
        )
    }

    /// An Anthropic client at `base_url`, as a turn's live client holds one.
    fn anthropic_at(base_url: &str) -> ProviderClient {
        ProviderClient::Anthropic(
            api::AnthropicClient::from_auth(api::AuthSource::BearerToken("a-login".to_string()))
                .with_base_url(base_url),
        )
    }

    /// Where a live client of an Anthropic client at `base_url` says its
    /// turns go.
    fn named_at(base_url: &str) -> Option<String> {
        live_client_of(anthropic_at(base_url)).destination()
    }

    /// A live Anthropic client names the URL it posts a turn to, as that
    /// client builds it, path and port included (t-57512): two clients that
    /// would send to different places never name the same one.
    #[test]
    fn a_live_anthropic_client_names_the_url_its_turns_are_posted_to() {
        let _lock = crate::test_env_lock();
        assert!(!api::cloud_gateway_active(), "the premise: no cloud gateway routes this process");
        let named = [
            "https://api.anthropic.com",
            "https://api.anthropic.com/",
            "https://api.anthropic.com:8443",
            "https://gateway.example.com:8443/anthropic",
        ]
        .map(named_at);
        assert_eq!(
            named,
            [
                Some("https://api.anthropic.com/v1/messages".to_string()),
                Some("https://api.anthropic.com/v1/messages".to_string()),
                Some("https://api.anthropic.com:8443/v1/messages".to_string()),
                Some("https://gateway.example.com:8443/anthropic/v1/messages".to_string()),
            ]
        );
    }

    /// A base URL that carries userinfo, a query or a fragment can hold a
    /// credential, and one that does not parse names no place: a client at
    /// such a URL names none, so its turns are never kept from going out
    /// (t-57512).
    #[test]
    fn a_live_anthropic_client_at_a_url_with_userinfo_a_query_or_a_fragment_names_no_place() {
        let _lock = crate::test_env_lock();
        for base_url in [
            "https://someone@gateway.example.com",
            "https://someone:word@gateway.example.com",
            "https://api.anthropic.com/?region=eu",
            "https://api.anthropic.com/#messages",
            "api.anthropic.com",
        ] {
            assert_eq!(named_at(base_url), None, "{base_url}");
        }
    }

    /// A live client of any other provider names no place (t-57512).
    #[test]
    fn a_live_client_of_another_provider_names_no_place() {
        let client = api::OpenAiCompatClient::new("a-key", api::OpenAiCompatConfig::openai());
        assert_eq!(live_client_of(ProviderClient::OpenAi(client)).destination(), None);
    }

    /// While a cloud gateway carries Anthropic requests, a turn goes to the
    /// gateway's own URL, not to `{base_url}/v1/messages`, so an Anthropic
    /// client names no place; with none it names its own (t-57512). The
    /// gateway state is a fixture: no test sets a gateway flag in this process.
    #[test]
    fn an_anthropic_client_names_no_place_while_a_cloud_gateway_carries_its_turns() {
        for (base_url, posted_to) in [
            ("https://api.anthropic.com", "https://api.anthropic.com/v1/messages"),
            (
                "https://gateway.example.com:8443/anthropic",
                "https://gateway.example.com:8443/anthropic/v1/messages",
            ),
        ] {
            let client = anthropic_at(base_url);
            let named = destination_of(&client, || false);
            assert_eq!(named, Some(posted_to.to_string()), "no gateway: {base_url}");
            assert_eq!(destination_of(&client, || true), None, "a gateway: {base_url}");
        }
    }

    /// Only an Anthropic client asks whether a cloud gateway carries its
    /// turns, and once; a client of another provider names no place without
    /// asking, so it never reads the process-wide gateway state (t-57512).
    #[test]
    fn only_an_anthropic_client_asks_whether_a_cloud_gateway_carries_its_turns() {
        let asked = std::cell::Cell::new(0);
        let no_gateway = || {
            asked.set(asked.get() + 1);
            false
        };
        let other = ProviderClient::OpenAi(api::OpenAiCompatClient::new(
            "a-key",
            api::OpenAiCompatConfig::openai(),
        ));
        assert_eq!(destination_of(&other, no_gateway), None);
        assert_eq!(asked.get(), 0, "a client of another provider asked about a gateway");
        let named = destination_of(&anthropic_at("https://api.anthropic.com"), no_gateway);
        assert_eq!((named.is_some(), asked.get()), (true, 1), "an Anthropic client asks once");
    }
}
