//! Refusal and cross-provider quota fallback for [`ConversationRuntime`], split
//! out of `mod.rs` so the turn loops there read as orchestration.
//! Behaviour-preserving: these were `ConversationRuntime` methods and
//! module-level helpers, now `pub(super)` where the loops in `mod.rs` still
//! reach them.

use std::sync::{Arc, Weak};

use tokio::sync::mpsc;

use crate::message_stream::types::{BlockIdGen, RenderBlock, WireModelSource};
use crate::session::{ContentBlock, ConversationMessage, DeclineKind};

use super::{
    ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, Attendance, ClassifierFallback,
    ConversationRuntime, ModelSwitch, RuntimeError, ToolExecutor,
    DEFAULT_STREAMING_CHANNEL_CAPACITY,
};
use crate::model_router::SwitchTrigger;

/// The SAME-provider model the catalog routes a refusal on `model` in
/// `category` to — the first candidate on `model`'s own provider that is not
/// `model` itself (cyber on Fable 5.1 or Opus 5 → Opus 4.8). `None` when the
/// category is routed nowhere or only across providers — the latter is the
/// cross-provider handoff, never a bound-client override, since a foreign
/// model id on the Anthropic client would 400. Nothing here names a lineup:
/// which classifier declines which category, and who stands in, are catalog
/// facts (`refusal_routes`), so a new lineup is a catalog edit.
fn refusal_route_for(model: &str, category: Option<&str>) -> Option<String> {
    let provider = api::detect_provider_kind(model);
    api::refusal_route_candidates(model, category)
        .into_iter()
        .find(|candidate| api::detect_provider_kind(candidate) == provider && candidate != model)
}

/// A category as the catalog reads it — case and space aside — so two
/// declines spelled differently by the classifier are the same category.
fn refusal_category_key(category: Option<&str>) -> Option<String> {
    category.map(|word| word.trim().to_ascii_lowercase())
}
/// The receipt for a turn the ladder moved off the chosen model — which model
/// it left, which it continues on, why, and for how long. Wraps the shared
/// vocabulary in [`core_types::retry_signal`] so every notice lives in one place.
pub(super) fn refusal_route_warn(from: &str, to: &str, category: Option<&str>) -> String {
    core_types::retry_signal::refusal_route_warn(from, to, category)
}
/// System-level warn naming the cross-provider model this doubly-refused turn is
/// handed to, like a quota fallback.
pub(super) fn refusal_cross_provider_warn(target: &str) -> String {
    core_types::retry_signal::refusal_cross_provider_warn(target)
}
/// System-level notice for the P3 context-cleaning retry (no fallback left).
pub(super) const REFUSAL_CONTEXT_CLEANED_WARN: &str = core_types::REFUSAL_CONTEXT_CLEANED_WARN;
/// System-level notice shown when a refusal cannot be auto-retried: the turn is
/// already on a fallback that refused too, the active model is non-Anthropic, or
/// every avenue (same-model retry, provider handoff, context cleaning) is spent.
/// Surfaced honestly instead of looping forever. Names `/model` for another
/// provider as the concrete next step, per P4.
pub(super) const REFUSAL_SURFACED_NOTICE: &str =
    "The model's safety classifier declined this request; giving up on automatic \
     retries. Rephrasing usually clears it, or /model to another provider — on a long \
     session, /compact can too.";

/// System-level warn shown when an Anthropic refusal with no same-provider
/// fallback is retried once on the same model (the classifier samples).
pub(super) const REFUSAL_SAME_MODEL_RETRY_WARN: &str =
    "The model's safety classifier declined this response — retrying once (the \
     classifier is sampling-dependent, so an identical retry often passes).";

/// One rung of zo's ladder for a safety-classifier refusal (t-6747) — the one
/// table both turn loops walk, first to last; what no rung answers is
/// surfaced.
///
/// Measured on this machine's own records, 2026-09-10..24: after a decline
/// the next request on the SAME model went through 6 times in 15, and on the
/// category's route (every one Opus 4.8) 15 times in 15, while Opus 5 and 5.5
/// were declined 10 times themselves. So the same model gets one try — it
/// keeps the model the person chose — and then the route, never the family
/// head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RefusalRung {
    /// The same model, once — not again for a decline that stands
    /// ([`SurfacedDecline`], t-15890).
    SameModel,
    /// The model the catalog routes the refusal's category to on the same
    /// provider, for this turn — as [`ClassifierFallback`] says.
    Route,
    /// The category's cross-provider candidate, handed the turn through the
    /// quota swap machinery — under the same consent.
    CrossProvider,
    /// The earlier declined exchange dropped from history and the same model
    /// asked once more — for a routed category only.
    Cleaned,
    /// The conversation compacted — its old context, pictures and all, folded
    /// into a summary — and the same model asked once more with the person's
    /// last words as they wrote them (t-10956). Last, and once a turn: what
    /// the surfaced notice told the person to do on a long session, done for
    /// them. A conversation too short to fold skips it, and so does one whose
    /// compaction this decline already survived (t-15890).
    Compacted,
}

/// The ladder, first to last.
pub(super) const REFUSAL_LADDER: [RefusalRung; 5] = [
    RefusalRung::SameModel,
    RefusalRung::Route,
    RefusalRung::CrossProvider,
    RefusalRung::Cleaned,
    RefusalRung::Compacted,
];

/// What the switching mode says before a rung leaves the model the person
/// chose.
enum SwitchGate {
    /// Switch.
    Go,
    /// `off`: no rung switches models.
    Skip,
    /// `ask`, a person at the keyboard, and no yes yet this turn or session.
    Ask,
    /// `ask`, nobody at the keyboard to ask (t-7153): a question that cannot
    /// be put is not answered — no switch, and the route it would have
    /// taken is noted so the turn can say why it stayed.
    Unasked,
}

/// The text a withheld image leaves in its place (t-6747): the conversation
/// keeps saying something was there and why it went.
pub(super) const DECLINED_IMAGE_PLACEHOLDER: &str =
    "[image withheld after a safety-classifier decline, with the person's consent]";

/// Consecutive public turns that must hit the refusal fallback before the
/// session stops probing Fable/Mythos on every new turn. Two catches a sticky
/// context-triggered classifier without parking the session after one isolated
/// refusal. See [`ConversationRuntime::refusal_consecutive_turns`].
const REFUSAL_DRY_TURN_THRESHOLD: u8 = 2;

/// Session-scoped refusal cooldown after [`REFUSAL_DRY_TURN_THRESHOLD`]
/// consecutive public turns. Thirty minutes avoids paying one doomed Fable
/// request per turn in a long classifier-sticky session while still probing
/// Fable again automatically. Process memory only, like the quota cooldown.
const REFUSAL_DRY_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// A decline surfaced with nowhere to go (t-15890), and what the session keeps
/// of it so that the same decline coming back on the next turn is not walked
/// from the first rung again.
///
/// 09-29 22:57: Opus 5.5 declined a long conversation in a category the
/// provider routes nowhere. The ladder spent itself — the same model once, one
/// compaction (369 messages folded), one retry after it — and surfaced the
/// decline. The person typed 「계속」 and it ran again from the start, down to
/// a second compaction of the conversation it had just compacted (6 messages
/// folded, 52.9k → 49.1k tokens). Nothing but the person's words differed
/// between the two turns, and those go out in the first request of the next
/// turn — the classifier itself says whether they changed the request — so
/// this keeps only which decline stood, on which conversation, and what the
/// ladder had already done to it.
#[derive(Debug, Clone)]
pub(super) struct SurfacedDecline {
    /// The session it stood in: a new or a resumed session is another
    /// conversation.
    pub(super) session_id: String,
    /// The category the classifier named, as [`refusal_category_key`] reads it;
    /// `None` when it named none.
    pub(super) category: Option<String>,
    /// How many messages the conversation held when the decline was surfaced —
    /// after the compaction the ladder made for it, if it made one.
    pub(super) messages: usize,
    /// The compaction the ladder made for this decline — on the turn that
    /// first surfaced it, and carried by every turn it has stood on since
    /// (t-16786) — and whether it cleared it: a decline that was surfaced was
    /// not cleared, so `resolved` reads `false`. `None` when the conversation
    /// was too short to fold.
    pub(super) compaction: Option<crate::turn_trace::RefusalCompaction>,
    /// Whether the latest public turn surfaced it (again): a public turn that
    /// ended any other way ended what stood.
    pub(super) renewed: bool,
    /// Whether the turn that kept it found the decline before it still
    /// standing and asked only once — the ladder's
    /// [`RefusalDecision::Standing`] — so that the notice that turn pushed
    /// right after keeping it is the notice of a decline that stood (t-57512).
    pub(super) stood: bool,
    /// The notice of a decline that stood, from right after its push and its
    /// write succeeded (t-57512). `None` until the push, and for a decline
    /// that did not stand.
    pub(super) notice: Option<StoodNotice>,
}

/// What the notice of a decline that stood ties it to (t-57512).
#[derive(Debug, Clone)]
pub(super) struct StoodNotice {
    /// The conversation the notice was pushed onto, held weakly. Any change to
    /// that conversation moves or copies its messages, and a replacement is
    /// another allocation, so only that very conversation answers to it; a
    /// change rolled back puts that very one back.
    conversation: Weak<Vec<ConversationMessage>>,
    /// Where the request the decline stood on went, as its client said when
    /// that request went out; the client is not asked again (m-59387). `None`
    /// when it could not say.
    sent_to: Option<RequestDestination>,
}

/// Where a request goes (t-57512, m-59387): the model it goes out on and the
/// endpoint its client names ([`ApiClient::destination`]). Kept in process
/// memory only; its `Debug` shows neither, so no log or panic message carries
/// the endpoint.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct RequestDestination {
    model: String,
    endpoint: String,
}

impl std::fmt::Debug for RequestDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RequestDestination(..)")
    }
}

/// The loop a turn runs on, which decides the client its requests go out on
/// (t-57512, m-59387): the sync loop sends on the cross-provider fallback when
/// the turn swapped to one, else on the runtime's own client
/// ([`ConversationRuntime::sync_stream_events`]); the streaming dispatcher,
/// deep legs included, on [`ConversationRuntime::active_async_client`], else
/// on that own client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnLoop {
    Sync,
    Streaming,
}

/// When a surfaced decline still stands — the one table of the rule
/// (t-15890).
pub(super) struct StandingRule {
    /// Twelve: four turns of nothing but `continue`, which add about three
    /// messages each (the person's words, a reminder, the notice: turn 8 to 9
    /// of the 09-29 record). The conversation may hold that many messages more,
    /// or fewer, than when the decline was surfaced and still be the one that
    /// was declined; beyond it is work the classifier has not read, or a
    /// conversation cut down since (`/compact`, a rewind), and the ladder runs
    /// as it always has.
    pub(super) message_drift: usize,
}

/// The rule for a [`SurfacedDecline`].
pub(super) const STANDING_REFUSAL: StandingRule = StandingRule { message_drift: 12 };

/// Session-scoped cooldown applied after a quota fallback fires when the
/// provider gave no `retry_after` hint. Fifteen minutes: long enough to ride
/// out a typical subscription/quota throttle window without re-spending the
/// main model's rate-limit retry budget every turn, short enough that a
/// transient exhaustion never parks the whole session off its configured model
/// for the rest of the day. While the session is inside this window every turn
/// pre-arms straight onto the fallback client; once it elapses the session
/// returns to the main model on its own. See [`ConversationRuntime::quota_dry_until`].
const QUOTA_FALLBACK_DEFAULT_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(15 * 60);

/// Ceiling on a provider-supplied `retry_after` when it sets the pre-arm
/// window. One hour, against a 15-minute default.
///
/// Once it elapses the session simply tries the main model again; if the wall
/// is still up that 429 re-arms with a fresh hint. So the cost of a ceiling
/// that is too short is one probe request per hour, while the cost of no
/// ceiling is a whole session spent on a model the user did not choose. `api`
/// bounds every other provider-hinted window for the same reason — a garbage
/// or weekly-scale hint must not mute a provider for the process lifetime.
const QUOTA_FALLBACK_MAX_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// How long the session pre-arms onto the fallback after a quota escape.
fn quota_fallback_cooldown(retry_after: Option<std::time::Duration>) -> std::time::Duration {
    retry_after.map_or(QUOTA_FALLBACK_DEFAULT_COOLDOWN, |hint| {
        hint.min(QUOTA_FALLBACK_MAX_COOLDOWN)
    })
}

/// Loud warn line for the mid-turn quota swap: the main model's quota window is
/// exhausted, so this turn continues on the cross-provider fallback and the
/// session returns to the main model once the recorded cooldown clears.
pub(super) fn quota_fallback_swap_warn(model: &str) -> String {
    format!(
        "{prefix}{model}; the main model is rate-limited (quota exhausted), so this turn \
         continues on {model}. The main model resumes automatically once the cooldown clears.",
        prefix = core_types::QUOTA_FALLBACK_ACTIVE_NOTICE_PREFIX,
    )
}

/// Short info line for a turn that pre-arms onto the fallback because the
/// session is still inside the quota-dry cooldown from an earlier turn.
///
/// Names the cooling-down model and the time left whenever the caller knows
/// them: the bare "the main model is still cooling down from a rate limit"
/// read as a statement about the *fallback* provider's quota to at least one
/// user ("luna has quota left, why is this showing?") — the rate limit is the
/// main model's, and the parenthetical bound is what makes the parking
/// legible as temporary.
pub(super) fn quota_fallback_prearm_info(
    model: &str,
    main_model: Option<&str>,
    remaining: Option<std::time::Duration>,
) -> String {
    let main = main_model.filter(|main| !main.is_empty()).unwrap_or("the main model");
    let left = remaining
        .filter(|left| !left.is_zero())
        .map(|left| format!(" ({} left)", human_wait(left)))
        .unwrap_or_default();
    format!(
        "{prefix}{model}; {main} is still cooling down from a rate limit{left}, so this turn \
         continues on {model}.",
        prefix = core_types::QUOTA_FALLBACK_ACTIVE_NOTICE_PREFIX,
    )
}

/// `92s` → `~2m`, `45s` → `45s`: the coarse human wait used by the quota
/// notices. Sub-second waits round up to `1s` so a live notice never claims a
/// zero wait.
fn human_wait(wait: std::time::Duration) -> String {
    core_types::retry_signal::human_reset_wait(wait)
}

/// Loud warn line for holding the turn on the main model instead of falling
/// back: the quota window lifts within the configured wait band, so the turn
/// waits it out rather than switching providers.
/// Warn line for a turn the provider shed, continuing on a lighter tier of the
/// same provider. Names both models: the user chose the heavier one, and a silent
/// swap would make the reply's quality look like the model they picked.
pub(super) fn overload_demotion_warn(shed: &str, lighter: &str) -> String {
    format!(
        "Provider capacity refused {shed} (not your rate limit — the window is not the wall), \
         so this turn continues on {lighter}. The next turn starts on {shed} again."
    )
}

/// Warn line for a turn continuing on a lighter tier after `error`. A request zo
/// stopped sending because its model made no progress is named by that model and
/// the wait (t-68710); calling it a capacity refusal would blame the provider for
/// a stall zo measured itself.
pub(super) fn demotion_warn(error: &RuntimeError, shed: &str, lighter: &str) -> String {
    match core_types::retry_signal::no_progress_stop(&error.to_string()) {
        Some(stop) => format!(
            "{stop}; this turn continues on {lighter}. The next turn starts on {shed} again."
        ),
        None => overload_demotion_warn(shed, lighter),
    }
}

pub(super) fn quota_wait_hold_warn(model: &str, wait: std::time::Duration) -> String {
    let human = human_wait(wait);
    // Starts with the shared prefix so the TUI can flip the spinner into the
    // quota-hold state — see `core_types::QUOTA_HOLD_NOTICE_PREFIX`.
    format!(
        "{prefix} ({model}); its quota window resets in {human}, so this turn \
         holds on {model} rather than switching providers. Press esc to interrupt.",
        prefix = core_types::QUOTA_HOLD_NOTICE_PREFIX,
    )
}

/// Which installed cross-provider client this turn has swapped onto, and why.
///
/// The swap machinery is shared: a quota-exhausted turn and a doubly-refused
/// turn both continue on a different provider's client through the same
/// `active_async_client` / `sync_stream_events` / wire-model path. This says
/// which of the two armed it, so `active_async_client` picks the matching
/// installed client and the wire badge shows the right reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CrossFallback {
    /// The main model's quota window is exhausted (see [`QuotaEscape::Fallback`]).
    Quota,
    /// The model's safety classifier declined and the catalog's refusal
    /// fallback for it is on another provider (see [`RefusalDecision::CrossProvider`]).
    Refusal,
    /// The model's every answer came back malformed and the empty-answer
    /// ladder is spent (see [`ConversationRuntime::decide_no_answer_handover`]).
    /// For the turn: no cooldown is recorded, so the next turn starts on the
    /// model again.
    NoAnswer,
}

/// The row for a turn handed to the other provider's model because its own
/// gave no answer: which model, after how many requests and on what stop, and
/// that the switch ends with the turn — `home` is the session's model, which
/// an overload demotion can have moved the wire off. One text for the screen
/// row and the headless stderr line.
pub(super) fn no_answer_handover_warn(
    from: &str,
    to: &str,
    home: &str,
    attempts: usize,
    stop_reason: Option<&str>,
) -> String {
    let stop = stop_reason
        .filter(|reason| !reason.is_empty())
        .map_or_else(String::new, |reason| format!(" ({reason})"));
    format!(
        "{from} sent no answer in {attempts} attempts{stop}; this turn continues on {to}. \
         The next turn starts on {home} again."
    )
}

/// How the turn loop should escape a hard `RateLimit` on the main model.
pub(super) enum QuotaEscape {
    /// Hold on the main model: its exhausted window lifts within the wait band.
    /// The caller sleeps this long (the TUI keeps its live elapsed + interrupt
    /// affordance), then re-requests the SAME turn on the SAME model — no
    /// provider swap and no session cooldown recorded.
    Wait(std::time::Duration),
    /// Swap this turn onto the cross-provider fallback (`model`) and re-request.
    Fallback(String),
    /// Re-request this turn on a lighter model of the SAME provider (`model`),
    /// because the provider is shedding the heavier one — or its server dropped
    /// the request and a 5xx outlived its ladder, which is read the same way.
    ///
    /// Preferred over [`Self::Fallback`] for a provider overload: it is the
    /// smaller change (same provider, same credentials, same tool surface), and
    /// the evidence says the tier is the wall — every Opus request was refused
    /// while Haiku on the same account answered in the same second. Costs one
    /// demotion per turn; a lighter tier that is shed too escalates to the
    /// cross-provider fallback on the next refusal.
    Lighter(String),
    /// Neither applies — the caller fails the turn as it did before the feature.
    None,
}

/// Whether a provider stop reason is a safety-classifier refusal. Case- and
/// whitespace-insensitive so a provider reporting `"Refusal"` or a padded value
/// still matches. Only Anthropic emits this; the fallback path additionally
/// gates on the active model's provider (see [`is_anthropic_model`]) so a
/// non-Anthropic provider is never affected even if one ever reported it.
pub(super) fn is_refusal_stop_reason(reason: &str) -> bool {
    reason.trim().eq_ignore_ascii_case("refusal")
}

/// Whether `model` is served by Anthropic — the only provider that emits a
/// `refusal` stop reason. Gates the refusal-fallback path so Gemini/OpenAI/
/// `DeepSeek` are never touched. The provider is the catalog's answer for
/// the id (aliases and dated variants included), not a family substring.
fn is_anthropic_model(model: &str) -> bool {
    api::detect_provider_kind(model) == api::ProviderKind::Anthropic
}

/// How the turn loop reacts to a `stop_reason: "refusal"`.
pub(super) enum RefusalDecision {
    /// Not a refusal this runtime handles (non-Anthropic or unknown model) —
    /// consume the turn through the ordinary content/empty path.
    Proceed,
    /// Fell back to the refused model's same-provider candidate for this turn
    /// (the override is now set — Fable/Sonnet/Haiku → the Opus head); the
    /// caller drops the refused partial and re-requests the same turn once.
    Retry,
    /// Re-request the same turn once on the *same* model. The classifier is
    /// sampling-dependent, so a decline of a benign request frequently passes on
    /// an identical second attempt — tried before any cross-provider handoff for
    /// a model with no same-provider fallback (Opus itself), since it is free.
    RetrySameModel,
    /// Handed this turn to the installed cross-provider refusal client (the
    /// override state is now armed): the same-model retry declined too and the
    /// catalog's next candidate is on another provider. The caller drops the
    /// refused partial and re-requests, which now dispatches on that client.
    CrossProvider,
    /// No fallback is left, but the earlier declined exchange is still in
    /// history dragging the classifier down. Drop it and re-request the same
    /// model once. Capped at one per turn.
    RetryCleaned,
    /// Nothing else is left and the conversation can be folded: compact it
    /// with `config` and re-request the same model once (t-10956). Capped at
    /// one per turn; a decline after it is surfaced.
    RetryCompacted(crate::compact::CompactionConfig),
    /// The next rung would leave the model the person chose, and the mode is
    /// `ask` with a person at the keyboard: ask before switching to `to`
    /// (t-6747). A yes is recorded and the ladder decided again.
    Ask { to: String },
    /// Cannot retry (every avenue spent). Surface a notice and end the turn.
    Surface,
    /// Surface it — a decline this conversation already had surfaced has come
    /// back and the ladder has nothing new to try (t-15890): the category is
    /// routed nowhere, every automatic step was spent on it last turn, and the
    /// conversation has not changed materially since. The turn asked once —
    /// the person's words as they wrote them — so the same-model retry and the
    /// compaction are not run a second time; the notice says what the person's
    /// next `continue` will meet.
    Standing,
}

/// The words a surfaced decline is told in: the ordinary notice, or — when the
/// decline is one this conversation already had surfaced and the ladder found
/// nothing new to try (`standing`, t-15890) — the words that say what the
/// person's next `continue` will meet. One choice for the screen, the recorded
/// message and the headless result, so they cannot drift apart.
pub(super) fn surfaced_refusal_notice(standing: bool) -> &'static str {
    if standing {
        core_types::retry_signal::REFUSAL_STANDING_NOTICE
    } else {
        REFUSAL_SURFACED_NOTICE
    }
}

/// Whether `text` is one of the notices a surfaced decline is told in — what
/// still marks an exchange as a declined one in history from before the
/// `decline` key (t-57445); a newer record names its decline.
fn is_surfaced_refusal_notice(text: &str) -> bool {
    text == REFUSAL_SURFACED_NOTICE || text == core_types::retry_signal::REFUSAL_STANDING_NOTICE
}

/// The synthetic assistant message recorded when a refusal is surfaced (rather
/// than retried), so the turn is well-formed — a user turn is never left with no
/// assistant response — and the notice is visible on the headless path. Its
/// record names the decline (t-57445), so the window and the refusal ladder
/// know it by that name and not by its words.
pub(super) fn refusal_surfaced_message(standing: bool) -> ConversationMessage {
    ConversationMessage::assistant(vec![ContentBlock::Text {
        text: surfaced_refusal_notice(standing).to_string(),
    }])
    .with_decline(if standing {
        DeclineKind::Standing
    } else {
        DeclineKind::Surfaced
    })
}
/// Drive an [`AsyncApiClient`] to completion from a synchronous context and
/// return its assembled [`AssistantEvent`] sequence, discarding the render
/// deltas. Used only by the sync turn loop's quota-fallback dispatch
/// ([`ConversationRuntime::sync_stream_events`]): the cross-provider fallback
/// client is async, but `run_turn_once` runs without an ambient runtime on the
/// headless `-p` text path. Mirrors the runtime-flavor-aware sync→async bridge
/// in [`crate::bash`] so it is correct whether called with no runtime (fresh
/// current-thread runtime), inside a multi-thread runtime (`block_in_place`), or
/// inside a current-thread runtime such as a `#[tokio::test]` (a dedicated
/// thread, since `block_in_place` panics on single-threaded executors).
fn block_on_async_client(
    client: Arc<dyn AsyncApiClient>,
    request: ApiRequest,
) -> Result<Vec<AssistantEvent>, RuntimeError> {
    // A bounded render channel drained concurrently with the stream: the client
    // "should short-circuit as soon as the next send().await fails", so the
    // receiver must stay alive until the stream finishes. Discard every block.
    async fn drive(
        client: Arc<dyn AsyncApiClient>,
        request: ApiRequest,
    ) -> Result<Vec<AssistantEvent>, RuntimeError> {
        let (tx, mut rx) = mpsc::channel::<RenderBlock>(DEFAULT_STREAMING_CHANNEL_CAPACITY);
        let block_id = BlockIdGen::default().next();
        let stream = client.stream_async(request, tx, block_id);
        tokio::pin!(stream);
        loop {
            tokio::select! {
                result = &mut stream => {
                    while rx.try_recv().is_ok() {}
                    return result;
                }
                _ = rx.recv() => {}
            }
        }
    }

    use tokio::runtime::{Builder, Handle, RuntimeFlavor};
    if let Ok(handle) = Handle::try_current() {
        return if handle.runtime_flavor() == RuntimeFlavor::CurrentThread {
            std::thread::spawn(move || {
                let runtime = Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| RuntimeError::new(error.to_string()))?;
                runtime.block_on(drive(client, request))
            })
            .join()
            .map_err(|_| RuntimeError::new("quota fallback bridge thread panicked"))?
        } else {
            tokio::task::block_in_place(|| handle.block_on(drive(client, request)))
        };
    }
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| RuntimeError::new(error.to_string()))?;
    runtime.block_on(drive(client, request))
}

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Install (or clear with `None`) the cross-provider client the turn loop
    /// swaps to when the main model's subscription/quota window is exhausted,
    /// together with its model id. The host re-derives and re-installs this on
    /// every turn entry — the top-ranked alternative on a *different* provider —
    /// so a model switch, a `/smart quota-fallback off`, or a change in
    /// connected providers never leaves a stale fallback installed. `None`
    /// disables the feature for the turn (a quota-exhausted turn then fails as
    /// it did before this feature existed). Mirrors [`Self::set_deep_verify_client`].
    pub fn set_quota_fallback_client(
        &mut self,
        client: Option<(Arc<dyn AsyncApiClient>, String)>,
    ) {
        self.quota_fallback_client = client;
    }

    /// Install (or clear with `None`) the cross-provider client the refusal
    /// path hands the turn to when the active model's classifier declines and
    /// its catalog `refusal_fallback` list names a candidate on another
    /// provider (Opus → an OpenAI/Google peer). The host resolves and installs
    /// this every turn entry from [`api::refusal_fallback_candidates`], exactly
    /// as it installs the quota fallback, so a model switch or a change in
    /// connected providers never leaves a stale client. `None` leaves a
    /// cross-provider refusal with nowhere to go — the turn then surfaces (or
    /// takes the context-cleaning retry). Mirrors [`Self::set_quota_fallback_client`].
    pub fn set_refusal_fallback_client(
        &mut self,
        client: Option<(Arc<dyn AsyncApiClient>, String)>,
    ) {
        self.refusal_fallback_client = client;
    }

    /// The model id of the currently installed cross-provider refusal fallback
    /// client, or `None`. A read accessor for the host contract test.
    pub fn refusal_fallback_client_model(&self) -> Option<&str> {
        self.refusal_fallback_client.as_ref().map(|(_, model)| model.as_str())
    }

    /// The model id of the currently installed quota fallback client, or `None`
    /// when no fallback is installed. A read accessor so a host contract test
    /// can assert that a turn-entry install set (or a `None` route cleared) the
    /// fallback without reaching into private state.
    pub fn quota_fallback_model(&self) -> Option<&str> {
        self.quota_fallback_client.as_ref().map(|(_, model)| model.as_str())
    }

    /// Install (or clear) the per-turn confidence-cascade model escalation:
    /// the wire model this turn's requests run on instead of the session
    /// model. Host-managed set-or-clear at every turn entry (mirrors
    /// [`Self::set_quota_fallback_client`]) so an escalation is scoped to
    /// exactly the one armed turn. Same-provider only — this changes the wire
    /// model id on the bound client, never the client itself; the host
    /// resolver enforces the provider match.
    pub fn set_escalation_model_override(&mut self, model: Option<String>) {
        self.escalation_model_override = model.filter(|model| !model.trim().is_empty());
        // Freshness latch: the NEXT turn begin consumes this install; any
        // later begin without a fresh install clears the override (see the
        // field doc on `escalation_armed_fresh`).
        self.escalation_armed_fresh = self.escalation_model_override.is_some();
    }

    /// The per-turn wire-model escalation currently installed by the host.
    #[must_use]
    pub fn escalation_model_override(&self) -> Option<&str> {
        self.escalation_model_override.as_deref()
    }

    /// Escalation freshness at a turn begin (see `escalation_armed_fresh`):
    /// the first PUBLIC turn begin after the host installed an escalation
    /// keeps it — that IS the escalated turn; any later public begin without
    /// a fresh install drops the stale override, so a slash-command or
    /// queued-text turn on the same runtime never silently runs on a
    /// previous turn's Deep model. Internal deep-lane subturns are exempt:
    /// they run INSIDE the escalated turn (unlike the per-leg refusal reset,
    /// which deliberately gives each leg its own fallback budget).
    pub(super) fn begin_turn_escalation(&mut self, internal_subturn: bool) {
        if internal_subturn {
            return;
        }
        if self.escalation_armed_fresh {
            self.escalation_armed_fresh = false;
        } else {
            self.escalation_model_override = None;
        }
    }

    /// Set how close to a quota reset the turn loop holds on the main model
    /// instead of falling back (see [`Self::quota_wait_band`]). `ZERO` disables
    /// the band. Re-applied by the host each turn from `smart.quotaWaitBandMinutes`.
    pub fn set_quota_wait_band(&mut self, band: std::time::Duration) {
        self.quota_wait_band = band;
    }

    /// The quota-wait band currently armed on this runtime. A read accessor so a
    /// host contract test can assert that a turn-entry install refreshed the
    /// band from settings.
    pub fn quota_wait_band(&self) -> std::time::Duration {
        self.quota_wait_band
    }

    /// Whether this turn is riding an installed cross-provider fallback client
    /// (quota or refusal) rather than the native client. The one predicate the
    /// override-suppression, retry-cap and effort-stand-aside checks share, so a
    /// new cross-provider reason is one match arm, not a scattered new bool.
    pub(super) fn cross_fallback_active(&self) -> bool {
        self.active_cross_fallback.is_some()
    }

    /// The installed client the active cross-provider fallback points at:
    /// [`Self::quota_fallback_client`] for a quota swap, `refusal_fallback_client`
    /// for a refusal handoff. `None` when no cross fallback is active or its
    /// client was cleared mid-session.
    fn active_cross_fallback_client(&self) -> Option<&(Arc<dyn AsyncApiClient>, String)> {
        match self.active_cross_fallback? {
            CrossFallback::Quota | CrossFallback::NoAnswer => self.quota_fallback_client.as_ref(),
            CrossFallback::Refusal => self.refusal_fallback_client.as_ref(),
        }
    }

    /// The async client the current streaming request runs on: the active
    /// cross-provider fallback when this turn has swapped to one (mid-turn
    /// exhaustion, a refusal handoff, or a cooldown pre-arm), else the
    /// natively-installed streaming client. Keeps the swap in one place so the
    /// request-dispatch site stays a single expression. A cross-fallback-active
    /// turn with no client installed (impossible today — arming requires the
    /// client) degrades to the native client rather than panicking.
    pub(super) fn active_async_client(&self) -> Option<&Arc<dyn AsyncApiClient>> {
        // A deep-gate leg's swapped client (cross-model verifier or the
        // Architect implementer) wins over the cross-provider fallback.
        if !self.deep_verify_leg_active && !self.exec_impl_leg_active {
            if let Some((client, _)) = self.active_cross_fallback_client() {
                return Some(client);
            }
        }
        self.async_api_client.as_ref()
    }
    /// The model the current request goes out on and the decision that put it
    /// there — the ONE answer to "which model is on the wire", most specific
    /// first: an Architect EXEC leg (the implementer), a deep VERIFY leg (its
    /// swapped client), the cross-provider quota fallback, then the
    /// same-provider overrides on the bound client in recency order (overload
    /// demotion, refusal fallback, escalation), and finally the session model.
    /// `None` when the host never reported a model (bare test harness).
    ///
    /// Announced to the render stream before every request (`RenderBlock::WireModel`)
    /// so an attended surface shows the wire truth, not the setting.
    pub(super) fn wire_model(&self) -> Option<(&str, WireModelSource)> {
        self.leg_wire_model()
            .or_else(|| self.cross_wire_model())
            .or_else(|| self.ordinary_wire_model())
    }

    /// A deep-gate or Architect leg's swapped model while that leg is active.
    fn leg_wire_model(&self) -> Option<(&str, WireModelSource)> {
        if self.exec_impl_leg_active {
            if let Some(contract) = &self.exec_contract {
                return Some((
                    contract.impl_model.as_str(),
                    WireModelSource::ExecImplementer,
                ));
            }
        }
        if self.deep_verify_leg_active {
            if let Some((_, model)) = self
                .deep_verify_candidates
                .get(self.deep_verify_candidate_idx)
            {
                return Some((model.as_str(), WireModelSource::DeepVerify));
            }
        }
        None
    }

    /// The active cross-provider fallback (quota or refusal) while this turn
    /// rides it — the same condition under which `active_async_client` hands out
    /// that client. A refusal handoff wears the refusal badge (`RefusalCooldown`
    /// when a cooldown pre-armed it, else `RefusalFallback`); a quota swap wears
    /// the quota badge.
    fn cross_wire_model(&self) -> Option<(&str, WireModelSource)> {
        if self.deep_verify_leg_active || self.exec_impl_leg_active {
            return None;
        }
        let source = match self.active_cross_fallback? {
            CrossFallback::Quota => WireModelSource::QuotaFallback,
            CrossFallback::NoAnswer => WireModelSource::NoAnswerFallback,
            CrossFallback::Refusal if self.refusal_dry_until.is_some() => {
                WireModelSource::RefusalCooldown
            }
            CrossFallback::Refusal => WireModelSource::RefusalFallback,
        };
        self.active_cross_fallback_client()
            .map(|(_, model)| (model.as_str(), source))
    }

    /// The same-provider override riding the bound client, else the session
    /// model. Precedence is recency: an overload demotion is the newest and
    /// most specific verdict available — the provider just refused the model
    /// the other two overrides would select — so it wins. It is same-provider
    /// by construction (`api::starvation_demotion_model` walks one provider's
    /// ladder), so it cannot smuggle a foreign model id onto the bound client.
    fn ordinary_wire_model(&self) -> Option<(&str, WireModelSource)> {
        if let Some(model) = &self.overload_demotion_model {
            return Some((model.as_str(), WireModelSource::OverloadDemotion));
        }
        if let Some(model) = &self.refusal_fallback_model {
            let source = if self.refusal_dry_until.is_some() {
                WireModelSource::RefusalCooldown
            } else {
                WireModelSource::RefusalFallback
            };
            return Some((model.as_str(), source));
        }
        if let Some(model) = &self.escalation_model_override {
            return Some((model.as_str(), WireModelSource::Escalation));
        }
        self.context_model
            .as_deref()
            .map(|model| (model, WireModelSource::Session))
    }

    /// The model override `assemble_request` puts on the bound client: the
    /// ordinary wire model, unless that is simply the session model.
    pub(super) fn bound_client_model_override(&self) -> Option<String> {
        self.ordinary_wire_model()
            .filter(|(_, source)| *source != WireModelSource::Session)
            .map(|(model, _)| model.to_string())
    }

    /// The model id the current request runs on for REFUSAL judgement —
    /// `wire_model`, except that a deep-gate VERIFY leg's verifier is a
    /// temporary client swap the refusal path deliberately ignores: refusal
    /// routing still belongs to the ordinary turn model (unchanged
    /// pre-quota-fallback behavior), and the quota fallback is not on that wire
    /// either. `None` when the host never reported a model (bare test harness).
    ///
    /// Judging the *active* model is the consistency the two fallbacks need to
    /// coexist: a fallback on a non-Anthropic provider makes
    /// `is_anthropic_claude_model` false, so a spurious `refusal` from that
    /// provider yields `Proceed` instead of arming the Opus override (which
    /// would force an Anthropic model id onto a non-Anthropic client). Likewise
    /// during an Architect EXEC leg a GPT implementer's spurious `refusal` is
    /// judged against the GPT model on the wire.
    pub(super) fn effective_request_model(&self) -> Option<&str> {
        match self.leg_wire_model() {
            Some((_, WireModelSource::DeepVerify)) => {
                self.ordinary_wire_model().map(|(model, _)| model)
            }
            Some((model, _)) => Some(model),
            None => self
                .cross_wire_model()
                .or_else(|| self.ordinary_wire_model())
                .map(|(model, _)| model),
        }
    }

    /// Model whose provider owns capacity errors from the active stream: the
    /// wire model. Deep VERIFY swaps only the client, so the leg model must
    /// override the ordinary turn model for quota accounting — the verifier
    /// included, unlike `effective_request_model`.
    pub(super) fn rate_limit_model_for_active_stream(&self) -> Option<&str> {
        self.wire_model().map(|(model, _)| model)
    }

    /// Decide how to react to a `stop_reason: "refusal"` in `category`,
    /// walking [`REFUSAL_LADDER`] in order (t-6747):
    ///
    /// 1. [`RefusalRung::SameModel`] — one free retry on the model the person
    ///    chose → [`RefusalDecision::RetrySameModel`].
    /// 2. [`RefusalRung::Route`] — the category's same-provider route for this
    ///    turn → [`RefusalDecision::Retry`], or [`RefusalDecision::Ask`] first.
    /// 3. [`RefusalRung::CrossProvider`] — the installed cross-provider client,
    ///    when the category routes to it → [`RefusalDecision::CrossProvider`].
    /// 4. [`RefusalRung::Cleaned`] — a routed category with an earlier declined
    ///    exchange still in history → [`RefusalDecision::RetryCleaned`].
    /// 5. [`RefusalRung::Compacted`] — the conversation folded and the same
    ///    model asked once more → [`RefusalDecision::RetryCompacted`].
    /// 6. Everything spent, or a category routed nowhere → [`RefusalDecision::Surface`].
    ///
    /// A decline the provider routes nowhere that this conversation already had
    /// surfaced — the same category, the conversation within [`STANDING_REFUSAL`]
    /// of what it was — is not walked from the first rung again (t-15890): rungs
    /// 1 and 5 are the ones it already lost, and after the one request the turn
    /// made the answer is [`RefusalDecision::Standing`]. Whether the same-model
    /// retry pays after a surfaced decline is not in this machine's records
    /// (only the compaction's outcome is, two declined of two), so it is not
    /// kept.
    ///
    /// Anthropic-only: a non-Anthropic active model (including a refusal already
    /// handed to a cross-provider client) yields [`RefusalDecision::Proceed`] so
    /// that provider's own reply is consumed, never re-judged as our refusal.
    /// The caller drops the refused partial (by not pushing it) and re-requests.
    pub(super) fn decide_refusal_fallback(&mut self, category: Option<&str>) -> RefusalDecision {
        // Own the string so the `&self` borrow is dropped before the mutation.
        let Some(model) = self.effective_request_model().map(str::to_string) else {
            return RefusalDecision::Proceed;
        };
        if !is_anthropic_model(&model) {
            return RefusalDecision::Proceed;
        }
        let routes = api::refusal_route_candidates(&model, category);
        // A decline the provider routes nowhere that this conversation had
        // surfaced on an earlier turn, and that nothing about it has changed
        // since: the rungs it already lost are not walked again — the same
        // model once, and the compaction it survived. The first request of the
        // turn has gone out with the person's words as written; that is the
        // one the classifier judges anew.
        let (stands, compaction_spent) = match routes
            .is_empty()
            .then(|| self.standing_decline(category))
            .flatten()
        {
            Some(declined) => (
                true,
                declined.compaction.is_some_and(|compaction| !compaction.resolved),
            ),
            None => (false, false),
        };
        for rung in REFUSAL_LADDER {
            let fresh = self.refusal_fallback_model.is_none() && !self.cross_fallback_active();
            match rung {
                RefusalRung::SameModel => {
                    if fresh && !self.refusal_same_model_retry_used && !stands {
                        self.refusal_same_model_retry_used = true;
                        return RefusalDecision::RetrySameModel;
                    }
                }
                RefusalRung::Route => {
                    let Some(to) = refusal_route_for(&model, category).filter(|_| fresh) else {
                        continue;
                    };
                    match self.refusal_switch_gate() {
                        SwitchGate::Skip => continue,
                        SwitchGate::Unasked => {
                            self.refusal_switch_unasked_to = Some(to);
                            continue;
                        }
                        SwitchGate::Ask => return RefusalDecision::Ask { to },
                        SwitchGate::Go => {}
                    }
                    self.note_model_switch_for(SwitchTrigger::Refusal, &model, &to, category);
                    self.refusal_fallback_model = Some(to);
                    self.mark_refusal_turn_hit(category);
                    return RefusalDecision::Retry;
                }
                RefusalRung::CrossProvider => {
                    if self.cross_fallback_active() {
                        continue;
                    }
                    let Some(to) = self
                        .refusal_fallback_client
                        .as_ref()
                        .map(|(_, to)| to.clone())
                        .filter(|to| routes.contains(to))
                    else {
                        continue;
                    };
                    match self.refusal_switch_gate() {
                        SwitchGate::Skip => continue,
                        SwitchGate::Unasked => {
                            self.refusal_switch_unasked_to = Some(to);
                            continue;
                        }
                        SwitchGate::Ask => return RefusalDecision::Ask { to },
                        SwitchGate::Go => {}
                    }
                    self.active_cross_fallback = Some(CrossFallback::Refusal);
                    // A same-provider override from the main model's world must
                    // never ride the cross-provider client (it has its own model).
                    self.refusal_fallback_model = None;
                    self.escalation_model_override = None;
                    self.note_model_switch_for(SwitchTrigger::Refusal, &model, &to, category);
                    self.mark_refusal_turn_hit(category);
                    return RefusalDecision::CrossProvider;
                }
                RefusalRung::Cleaned => {
                    if !routes.is_empty()
                        && !self.refusal_context_clean_used
                        && self.has_prior_declined_exchange()
                    {
                        self.refusal_context_clean_used = true;
                        return RefusalDecision::RetryCleaned;
                    }
                }
                RefusalRung::Compacted => {
                    if !self.refusal_compaction_used && !compaction_spent {
                        if let Some(config) = self.compaction_config_if_possible() {
                            self.refusal_compaction_used = true;
                            return RefusalDecision::RetryCompacted(config);
                        }
                    }
                }
            }
        }
        if stands && !self.refusal_same_model_retry_used && !self.refusal_compaction_used {
            RefusalDecision::Standing
        } else {
            RefusalDecision::Surface
        }
    }

    /// The last step of the empty-answer ladder: the model was asked every
    /// way the ladder has and the provider called each answer malformed. The
    /// row that ended such a turn told the person to switch models; where a
    /// switch needs no question, this does it for the turn and returns the
    /// model left and the one the turn goes on at.
    ///
    /// On one machine's records (2026-12-12..15) 33 of 33 malformed turns were
    /// answered inside the ladder, so this stands behind all of its asks, and
    /// only for a stop the provider itself calls malformed: a decline (a
    /// safety stop) is the refusal ladder's to route, and a stream that ended
    /// with no reason may be the connection's.
    ///
    /// It goes where a quota wall goes — the other provider's client the host
    /// installs under `smart.quotaFallback` — and only where a turn may leave
    /// its model without a question ([`Self::refusal_switch_gate`]): a launch
    /// that pinned its model says `off`, and under `ask` nobody has said yes
    /// to this, so the turn ends on its closing row as before. Once a turn,
    /// with no cooldown: the next turn starts on the model again.
    pub(super) fn decide_no_answer_handover(
        &mut self,
        stop_reason: Option<&str>,
    ) -> Option<(String, String)> {
        if !stop_reason.is_some_and(super::is_malformed_tool_call_stop_reason) {
            return None;
        }
        if self.deep_leg_owns_the_wire() || self.cross_fallback_active() {
            return None;
        }
        if !matches!(self.refusal_switch_gate(), SwitchGate::Go) {
            return None;
        }
        let to = self.quota_fallback_client.as_ref().map(|(_, to)| to.clone())?;
        let from = self.wire_model().map(|(model, _)| model.to_string())?;
        self.active_cross_fallback = Some(CrossFallback::NoAnswer);
        // As at a quota swap: an override from the model's own world must not
        // ride the other provider's client.
        self.refusal_fallback_model = None;
        self.escalation_model_override = None;
        self.note_model_switch(SwitchTrigger::NoAnswer, &from, &to);
        Some((from, to))
    }

    /// Whether a rung may leave the model the person chose (t-6747): never
    /// under `off`; under `ask`, only after a yes this turn or for the session
    /// — and a yes takes a person at the keyboard: a turn nobody attends
    /// cannot be asked, so nothing is answered for it and the model stays
    /// (t-7153: silence is not consent; the window launches a summoned zo
    /// worker with `auto` when it pinned no model, `off` when it did); at
    /// once under `auto`.
    fn refusal_switch_gate(&self) -> SwitchGate {
        if self.refusal_switch_refused_for_turn {
            return SwitchGate::Skip;
        }
        match self.classifier_fallback {
            ClassifierFallback::Off => SwitchGate::Skip,
            ClassifierFallback::Ask
                if self.refusal_switch_consented_for_turn
                    || self.refusal_switch_consented_for_session =>
            {
                SwitchGate::Go
            }
            ClassifierFallback::Ask if self.attendance == Attendance::Attended => SwitchGate::Ask,
            ClassifierFallback::Ask => SwitchGate::Unasked,
            ClassifierFallback::Auto => SwitchGate::Go,
        }
    }

    /// Record the person's answer to [`RefusalDecision::Ask`]: yes for this
    /// turn, or yes from now on in this model world.
    pub(super) fn consent_to_refusal_switch(&mut self, for_the_session: bool) {
        self.refusal_switch_consented_for_turn = true;
        self.refusal_switch_consented_for_session |= for_the_session;
    }

    /// Record the person's "stay" — or a question nobody answered (t-7153:
    /// a prompt ceiling passed, a headless loop with nobody to ask), which
    /// is the same for the model: no rung leaves the chosen one again this
    /// turn; a same-model rung still may.
    pub(super) fn refuse_refusal_switch(&mut self) {
        self.refusal_switch_refused_for_turn = true;
    }

    /// The declined request's images, when the ladder should ask about them
    /// now: at the first refusal of a turn a person attends, once. A turn
    /// nobody attends keeps them — nobody can say yes, and they are the
    /// person's.
    pub(super) fn declined_images_to_ask_about(&mut self) -> Option<usize> {
        if self.refusal_images_asked_for_turn || self.attendance != Attendance::Attended {
            return None;
        }
        let count = self.declined_request_images();
        if count == 0 {
            return None;
        }
        self.refusal_images_asked_for_turn = true;
        Some(count)
    }

    /// The images the declined request carried — every image the conversation
    /// holds, a pasted screenshot or a tool's (t-6747), from its first
    /// question on: each one rides every request. A picture of a declined
    /// screen re-declines whoever reads it (2026-09-21: three of a
    /// coordinator's answers in a row until the screenshot left the context),
    /// so the ladder asks before sending them again. Counting only the images
    /// sent since the last answer never asked about the one that mattered on
    /// 2026-09-27 — a screenshot in the conversation's first question, on
    /// every one of six declined requests (t-10956).
    pub(super) fn declined_request_images(&self) -> usize {
        self.session
            .messages
            .iter()
            .flat_map(|message| message.blocks.iter())
            .map(|block| match block {
                ContentBlock::Image { .. } => 1,
                ContentBlock::ToolResult { images, .. } => images.len(),
                _ => 0,
            })
            .sum()
    }

    /// Withhold the declined request's images — every one the conversation
    /// holds ([`Self::declined_request_images`]) — each replaced by
    /// [`DECLINED_IMAGE_PLACEHOLDER`], so no later request in this session
    /// carries them again. Only on the person's yes. Answers how many went.
    pub(super) fn withhold_declined_request_images(&mut self) -> usize {
        let messages = Arc::make_mut(&mut self.session.messages);
        let mut withheld = 0;
        for message in messages.iter_mut() {
            for block in &mut message.blocks {
                match block {
                    ContentBlock::Image { .. } => {
                        *block = ContentBlock::Text {
                            text: DECLINED_IMAGE_PLACEHOLDER.to_string(),
                        };
                        withheld += 1;
                    }
                    ContentBlock::ToolResult { images, output, .. } if !images.is_empty() => {
                        withheld += images.len();
                        images.clear();
                        output.push('\n');
                        output.push_str(DECLINED_IMAGE_PLACEHOLDER);
                    }
                    _ => {}
                }
            }
        }
        if withheld > 0 {
            self.session.mark_transcript_dirty();
            // The classifier reads another conversation now: what stood for
            // the one with the pictures does not stand for it (t-15890).
            self.surfaced_decline = None;
        }
        withheld
    }

    /// Note the compacted retry the ladder just made (t-10956) for the turn
    /// record: what the compaction cost, taken as clearing the decline until
    /// a decline after it says otherwise ([`Self::settle_surfaced_refusal`]).
    pub(super) fn note_refusal_compaction(&mut self, event: super::AutoCompactionEvent) {
        self.refusal_compaction = Some(crate::turn_trace::RefusalCompaction {
            removed_messages: event.removed_message_count,
            tokens_before: event.tokens_before,
            tokens_after: event.tokens_after,
            resolved: true,
        });
    }

    /// Settle a decline being surfaced (t-10956) and answer the lines that
    /// stand beside it: a compacted retry this turn made was declined too —
    /// its turn record says so — and the pictures still in the conversation
    /// ride every request, which is what a person can do something about.
    pub(super) fn settle_surfaced_refusal(&mut self, category: Option<&str>) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(compaction) = self.refusal_compaction.as_mut() {
            compaction.resolved = false;
            lines.push(core_types::retry_signal::REFUSAL_COMPACTED_RETRY_DECLINED.to_string());
        }
        let pictures = self.declined_request_images();
        if pictures > 0 {
            lines.push(core_types::retry_signal::refusal_pictures_ride_notice(pictures));
        }
        self.remember_surfaced_decline(category);
        lines
    }

    /// Keep what a decline surfaced with nowhere to go leaves behind
    /// (t-15890), for the next turn to find — or forget the last one when this
    /// decline has somewhere to go. The provider's answer decides which: a
    /// category it routes to some model is walked to its route each turn and
    /// counted by the streak, exactly as before.
    fn remember_surfaced_decline(&mut self, category: Option<&str>) {
        let unrouted = self
            .effective_request_model()
            .is_some_and(|model| api::refusal_route_candidates(model, category).is_empty());
        // A turn that folded nothing has no compaction of its own: the turn
        // start clears it. When the decline it surfaces is the one that stood,
        // that decline survived the compaction the kept one carries; kept as
        // none, it would read as a compaction never made, and the next
        // `continue` would fold the conversation again (t-16786).
        let compaction = self
            .refusal_compaction
            .or_else(|| self.standing_decline(category).and_then(|declined| declined.compaction));
        // What the ladder just answered: Standing exactly when the decline kept
        // before still stood and this leg asked only once.
        let stood = unrouted
            && self.standing_decline(category).is_some()
            && !self.refusal_same_model_retry_used
            && !self.refusal_compaction_used;
        self.surfaced_decline = unrouted.then(|| SurfacedDecline {
            session_id: self.session.session_id.clone(),
            category: refusal_category_key(category),
            messages: self.session.messages.len(),
            compaction,
            renewed: true,
            stood,
            notice: None,
        });
    }

    /// Tie a decline that stood to the conversation its notice was just
    /// pushed onto (t-57512): called right after the push and its write
    /// succeeded, and holding that conversation only weakly. Where the
    /// request it stood on went is what that request's client said when it
    /// went out ([`Self::sent_to`]), not what a client says now (m-59387).
    pub(super) fn remember_surfaced_notice(&mut self) {
        if let Some(declined) = self.surfaced_decline.as_mut().filter(|declined| declined.stood) {
            declined.notice = Some(StoodNotice {
                conversation: Arc::downgrade(&self.session.messages),
                sent_to: self.sent_to.clone(),
            });
        }
    }

    /// The surfaced decline that still stands for `category` on this
    /// conversation, if the session kept one: the same session, the same
    /// category, and a conversation within [`STANDING_REFUSAL`] of the one that
    /// was declined.
    fn standing_decline(&self, category: Option<&str>) -> Option<&SurfacedDecline> {
        let declined = self.surfaced_decline.as_ref()?;
        let unchanged = declined.session_id == self.session.session_id
            && self.session.messages.len().abs_diff(declined.messages) < STANDING_REFUSAL.message_drift;
        (unchanged && declined.category == refusal_category_key(category)).then_some(declined)
    }

    /// Whether a turn of `words` would only repeat the request a decline stood
    /// on (t-57512), so that it has nothing to ask: the latest public turn kept
    /// a decline that stood, asking once ([`SurfacedDecline::stood`]), on the
    /// very conversation the session holds, unchanged since its notice was
    /// pushed ([`SurfacedDecline::notice`]), and it still stands for this
    /// conversation ([`Self::standing_decline`]); the one message the session
    /// gained since it was kept is that notice; `words`
    /// are, to the byte, the words that turn asked with, and nothing else; and
    /// the request would go out on the model the person chose, as that one
    /// did, with nothing armed to move it elsewhere when the turn starts; and
    /// it would go where that one went: the client `turn_loop` sends on names
    /// the endpoint that one's client named when it went out, on the same model
    /// ([`Self::request_destination`], m-59387). Other words, another model,
    /// provider, endpoint or session, an endpoint either client cannot name,
    /// and a routed category are not this case; nor is a turn that brings
    /// pictures, which its caller rules out.
    pub(super) fn repeats_a_standing_decline(&self, words: &str, turn_loop: TurnLoop) -> bool {
        let Some(declined) = self.surfaced_decline.as_ref().filter(|declined| {
            declined.renewed
                && declined.stood
                && declined.notice.as_ref().is_some_and(|notice| {
                    notice.conversation.upgrade().is_some_and(|conversation| {
                        Arc::ptr_eq(&conversation, &self.session.messages)
                    })
                })
        }) else {
            return false;
        };
        if self.standing_decline(declined.category.as_deref()).is_none() {
            return false;
        }
        // Two places nobody can name are never the same place.
        let sent_to = declined.notice.as_ref().and_then(|notice| notice.sent_to.as_ref());
        if sent_to.is_none() || self.request_destination(turn_loop).as_ref() != sent_to {
            return false;
        }
        let on_the_chosen_model = matches!(self.wire_model(), Some((_, WireModelSource::Session)))
            && self.quota_dry_until.is_none()
            && self.refusal_dry_until.is_none();
        // The decline was kept on the conversation its notice was pushed onto
        // next: one message more, and that one the notice, or the conversation
        // moved since.
        if !on_the_chosen_model || self.session.messages.len() != declined.messages + 1 {
            return false;
        }
        let (before, since) = self.session.messages.split_at(declined.messages);
        let notice = refusal_surfaced_message(true);
        matches!(since, [pushed] if pushed.role == notice.role && pushed.blocks == notice.blocks)
            && before
                .iter()
                .rev()
                .find(|message| message.role != crate::session::MessageRole::System)
                .is_some_and(|asked| {
                    asked.role == crate::session::MessageRole::User
                        && matches!(
                            asked.blocks.as_slice(),
                            [ContentBlock::Text { text }] if text == words
                        )
                })
    }

    /// Where a request `turn_loop` sends now would go: the model on the wire
    /// and the endpoint the client that loop sends on names; `None` when
    /// either is unknown (t-57512, m-59387). The one answer for the request
    /// that goes out ([`Self::sent_to`]) and for the repeat the rule weighs.
    pub(super) fn request_destination(&self, turn_loop: TurnLoop) -> Option<RequestDestination> {
        let endpoint = match turn_loop {
            TurnLoop::Sync => match self.active_cross_fallback_client() {
                Some((client, _)) => client.destination(),
                None => self.api_client.destination(),
            },
            TurnLoop::Streaming => match self.active_async_client() {
                Some(client) => client.destination(),
                None => self.api_client.destination(),
            },
        }?;
        let (model, _) = self.wire_model()?;
        Some(RequestDestination {
            model: model.to_string(),
            endpoint,
        })
    }

    /// What a turn that only repeats the request a decline stood on
    /// ([`Self::repeats_a_standing_decline`]) answers with: no round-trip, and
    /// the one line that says nothing was sent, which the session never holds.
    pub(super) fn standing_repeat_summary(&self) -> super::TurnSummary {
        let output_tokens = self.usage_tracker.cumulative_usage().output_tokens;
        self.build_turn_summary(
            vec![ConversationMessage::assistant(vec![ContentBlock::Text {
                text: core_types::retry_signal::REFUSAL_STANDING_REPEAT_NOTICE.to_string(),
            }])],
            Vec::new(),
            Vec::new(),
            0,
            None,
            None,
            output_tokens,
            None,
            None,
        )
    }

    /// Fold this refused public turn into the consecutive-refusal streak and,
    /// on the threshold, arm the session-scoped cooldown that pre-arms the next
    /// turns onto the fallback. Shared by the same-provider override and the
    /// cross-provider handoff so both count toward the pre-arm.
    fn mark_refusal_turn_hit(&mut self, category: Option<&str>) {
        if self.refusal_turn_hit {
            return;
        }
        self.refusal_turn_hit = true;
        if self.refusal_consecutive_turns.saturating_add(1) >= REFUSAL_DRY_TURN_THRESHOLD
            && self
                .refusal_dry_until
                .is_none_or(|until| std::time::Instant::now() >= until)
        {
            self.refusal_dry_until = Some(std::time::Instant::now() + REFUSAL_DRY_COOLDOWN);
            self.refusal_dry_category = category.map(str::to_string);
            // The first begin that actually pre-arms owns the notice; do not let
            // this mid-turn retry emit it prematurely.
            self.refusal_prearm_notice_pending = false;
            self.refusal_prearm_notice_latched = false;
        }
    }

    /// Whether history still holds an earlier surfaced refusal — a user message
    /// answered by a recorded decline. That exchange is what a sticky
    /// classifier keeps reading, so [`Self::drop_last_declined_exchange`]
    /// removes it before the context-cleaning retry.
    fn has_prior_declined_exchange(&self) -> bool {
        self.last_declined_exchange_index().is_some()
    }

    /// The history index of the assistant message that surfaced a refusal, most
    /// recent first, when the message just before it is the user turn it
    /// declined. A message is that notice when its record names a decline
    /// (t-57445), whatever its words, or — in history from before the name —
    /// when its words are a notice's own. `None` when no such pair exists.
    fn last_declined_exchange_index(&self) -> Option<usize> {
        let messages = &self.session.messages;
        messages.iter().enumerate().rev().find_map(|(idx, message)| {
            let is_surfaced = message.role == crate::session::MessageRole::Assistant
                && (message.decline.is_some()
                    || message.blocks.iter().any(|block| {
                        matches!(block, ContentBlock::Text { text } if is_surfaced_refusal_notice(text))
                    }));
            (is_surfaced
                && idx > 0
                && messages[idx - 1].role == crate::session::MessageRole::User)
            .then_some(idx)
        })
    }

    /// Drop the most recent surfaced-refusal exchange (the user turn and its
    /// refusal notice) from history so the context-cleaning retry asks a clean
    /// conversation. Returns whether anything was removed.
    pub(super) fn drop_last_declined_exchange(&mut self) -> bool {
        let Some(idx) = self.last_declined_exchange_index() else {
            return false;
        };
        let messages = Arc::make_mut(&mut self.session.messages);
        // Remove the assistant notice first (higher index), then the user turn.
        messages.remove(idx);
        messages.remove(idx - 1);
        self.session.mark_transcript_dirty();
        self.note_messages_removed(idx - 1, 2);
        true
    }

    /// Fold the just-finished PUBLIC turn into the consecutive-refusal streak.
    /// Callers deliberately skip this for internal subturns/continuations so
    /// multiple deep-lane legs cannot count as multiple user turns. The hit
    /// flag is cleared only at this public boundary; each successful
    /// [`RefusalDecision::Retry`] within the new turn can set it once.
    pub(super) fn fold_finished_refusal_turn(&mut self) {
        if self.refusal_turn_hit {
            self.refusal_consecutive_turns = self.refusal_consecutive_turns.saturating_add(1);
        } else {
            self.refusal_consecutive_turns = 0;
        }
        self.refusal_turn_hit = false;
        // What a surfaced decline left standing lives on only while the public
        // turns keep surfacing it: one that ended any other way — answered,
        // cut short — ended it (t-15890).
        match self.surfaced_decline.as_mut() {
            Some(declined) if declined.renewed => declined.renewed = false,
            _ => self.surfaced_decline = None,
        }
    }

    /// Turn-start refusal-cooldown management, called after the ordinary
    /// per-leg override reset and after quota/escalation turn state has settled:
    ///
    /// - an elapsed cooldown clears itself and lets Fable/Mythos serve natively;
    /// - an active cooldown pre-arms the current Opus family head only when the model that would
    ///   otherwise serve this request is Fable/Mythos on the native client;
    /// - the first such pre-arm latches one warning, while later dry turns stay
    ///   silent.
    ///
    /// This still runs for internal subturns because each leg resets its
    /// one-shot override. Only the streak fold above is public-turn-only.
    pub(super) fn begin_turn_refusal_fallback(&mut self) {
        if self
            .refusal_dry_until
            .is_some_and(|until| std::time::Instant::now() >= until)
        {
            self.refusal_dry_until = None;
            self.refusal_prearm_notice_pending = false;
            self.refusal_prearm_notice_latched = false;
        }
        // A refusal pre-arm must never displace an active quota fallback (that
        // swap already runs on its own provider's client). A refusal cross
        // pre-arm setting `active_cross_fallback = Refusal` below is fine.
        if self.refusal_dry_until.is_none()
            || self.active_cross_fallback == Some(CrossFallback::Quota)
        {
            return;
        }
        let Some(model) = self.effective_request_model().map(str::to_string) else {
            return;
        };
        // A pre-arm leaves the chosen model before this turn was declined at
        // all, so only a switch that would go without asking may pre-arm
        // (t-6747) — and only onto the route of the category that cooled it.
        if !matches!(self.refusal_switch_gate(), SwitchGate::Go) {
            return;
        }
        let category = self.refusal_dry_category.clone();
        // A same-provider route rides the bound client as a per-turn model
        // override — the cheap, in-provider pre-arm.
        if let Some(fallback) = refusal_route_for(&model, category.as_deref()) {
            self.refusal_fallback_model = Some(fallback);
            self.latch_refusal_prearm_notice();
            return;
        }
        // No same-provider route: pre-arm the installed cross-provider refusal
        // client for the whole turn, exactly as the quota cooldown pre-arms its
        // client — when the category routes to it. Silent otherwise.
        let routed_across = self.refusal_fallback_client.as_ref().is_some_and(|(_, to)| {
            api::refusal_route_candidates(&model, category.as_deref()).contains(to)
        });
        if routed_across {
            self.active_cross_fallback = Some(CrossFallback::Refusal);
            self.latch_refusal_prearm_notice();
        }
    }

    /// Latch the one refusal pre-arm notice for this cooldown window; later dry
    /// turns in the same window stay silent.
    fn latch_refusal_prearm_notice(&mut self) {
        if !self.refusal_prearm_notice_latched {
            self.refusal_prearm_notice_pending = true;
            self.refusal_prearm_notice_latched = true;
        }
    }

    /// The pre-arm notice text for the model this turn is pre-armed onto: the
    /// same-provider Opus override or the cross-provider refusal client. Named so
    /// the two emitters (sync eprintln, streaming render block) cannot drift, and
    /// so the cross-provider case says which provider carries the session rather
    /// than the Fable/Opus-only wording.
    pub(super) fn refusal_prearm_notice_text(&self) -> String {
        let model = self
            .refusal_fallback_model
            .as_deref()
            .or_else(|| match self.active_cross_fallback {
                Some(CrossFallback::Refusal) => {
                    self.refusal_fallback_client.as_ref().map(|(_, model)| model.as_str())
                }
                _ => None,
            });
        core_types::retry_signal::refusal_prearm_warn(
            model,
            REFUSAL_DRY_TURN_THRESHOLD,
            REFUSAL_DRY_COOLDOWN,
        )
    }

    /// Turn-start quota-fallback state management, called from both turn entry
    /// points (`begin_turn_once`, `begin_streaming_turn`). Mirrors the per-turn
    /// refusal-fallback reset but with the session-cooldown twist:
    ///
    /// - a stale/elapsed [`Self::quota_dry_until`] is dropped so the session
    ///   returns to the main model on its own (natural recovery);
    /// - while still inside the cooldown window AND a fallback client is
    ///   installed, the turn PRE-arms straight onto the fallback so it does not
    ///   re-spend the main model's rate-limit retry budget just to rediscover
    ///   the wall is still up (a short notice is latched for the turn loop);
    /// - otherwise the turn starts on the main model (a live mid-turn
    ///   exhaustion can still arm the fallback within the turn).
    ///
    /// Applies uniformly to internal deep-lane subturns too: a quota-dry session
    /// applies to every leg.
    pub(super) fn begin_turn_quota_fallback(&mut self) {
        self.begin_turn_quota_fallback_with_gate(::api::quota::quota_fallback_permitted);
    }

    pub(super) fn begin_turn_quota_fallback_with_gate<G>(&mut self, fallback_permitted: G)
    where
        G: Fn(::api::ProviderKind) -> bool,
    {
        // The wait-band one-shot is per turn: a fresh turn may wait again.
        self.quota_waited_this_turn = false;
        // So is the overload demotion. A new turn starts on the model the user
        // chose; carrying a previous turn's demotion forward would silently pin
        // the session to a lighter tier after one capacity dip.
        self.overload_demoted_this_turn = false;
        self.overload_demotion_model = None;
        if self
            .quota_dry_until
            .is_some_and(|until| std::time::Instant::now() >= until)
        {
            self.quota_dry_until = None;
        }
        // Measured recovery ends the cooldown early. `fallback_permitted`
        // returning false means a FRESH utilization reading (this process's
        // response headers or a sibling zo process's shared telemetry) puts the
        // main provider below the swap threshold — the wall is demonstrably
        // down, and every remaining pre-armed minute would park turns on the
        // fallback for no reason (observed: a transient 429/529 with no fresh
        // reading arms the full default cooldown while the account's quota is
        // actually fine). Unknown state keeps the cooldown, exactly like the
        // swap decision: only evidence changes the course.
        if self.quota_dry_until.is_some() {
            let main_provider = self
                .context_model
                .as_deref()
                .map(::api::detect_provider_kind);
            if main_provider.is_some_and(|provider| !fallback_permitted(provider)) {
                self.quota_dry_until = None;
            }
        }
        let cooldown_active = self.quota_dry_until.is_some();
        if cooldown_active && self.quota_fallback_client.is_some() {
            self.active_cross_fallback = Some(CrossFallback::Quota);
            self.quota_prearm_notice_pending = true;
        } else {
            // No cooldown, or the cooldown outlived its fallback client (e.g.
            // `/smart quota-fallback off` mid-session cleared it): start native.
            // Clears any cross fallback so the refusal pre-arm (which runs after
            // this, per the turn-begin order) sees a clean slate before it may
            // re-arm its own.
            self.active_cross_fallback = None;
            self.quota_prearm_notice_pending = false;
        }
    }

    /// The prearm notice for this turn, stamped with the main model's name and
    /// the cooldown time left — both live on `self`, so the two emitters (sync
    /// eprintln, streaming render block) cannot drift apart.
    pub(super) fn quota_prearm_notice_text(&self, fallback_model: &str) -> String {
        quota_fallback_prearm_info(
            fallback_model,
            self.context_model.as_deref(),
            self.quota_dry_until
                .map(|until| until.saturating_duration_since(std::time::Instant::now())),
        )
    }

    /// Decide how a turn-killing error should escape a hard `RateLimit` on the
    /// main model. Only a [`api::ProviderErrorClass::RateLimit`] that survived
    /// the retry budget (the wall is still up) is a candidate — or a
    /// [`api::ProviderErrorClass::Transient`] whose text names the provider's own
    /// server (a 5xx that outlived its ladder, see
    /// [`core_types::retry_signal::is_server_fault`]), which is read as a
    /// provider-scoped wall; anything else, or a turn already on the fallback,
    /// yields [`QuotaEscape::None`] so the caller fails exactly as before.
    ///
    /// Preference order:
    /// 1. **Wait** — when the exhausted window lifts within [`Self::quota_wait_band`]
    ///    (from the 429's `retry_after` hint and/or the measured window resets,
    ///    per [`api::quota::reset_wait_within_band`]) and this turn has not waited
    ///    yet. The caller sleeps and re-requests on the SAME model; no swap, no
    ///    cooldown. A single one-shot ([`Self::quota_waited_this_turn`]) prevents
    ///    a lying "reset now" header from looping the wait.
    /// 2. **Fallback** — otherwise, when the provider's measured quota permits
    ///    a model swap and a cross-provider client is installed: arm the swap
    ///    (records [`Self::quota_dry_until`] and clears any refusal→Opus
    ///    override, which would otherwise force the current Opus catalog head
    ///    onto the fallback client whose own target model is correct).
    /// 3. **None** — no band match, fallback is below the Anthropic 95% gate,
    ///    or no fallback client is installed.
    ///
    /// Both account-scoped steps are **skipped for a provider overload**
    /// ([`api::CapacityScope::Provider`]), because both ask a question about the
    /// account's window that a 529 does not answer:
    ///
    /// * waiting for the window to reset is waiting on the wrong clock — capacity
    ///   shedding is unrelated to it (and at low utilization the reset is hours
    ///   away, so the band never matches anyway);
    /// * the 95 %-utilization gate exists so a 429 at low utilization is read as
    ///   burst pressure rather than an exhausted plan — correct for a throttle,
    ///   exactly inverted for an overload. Measured on the reported turn: 2 %
    ///   utilization, so the gate refused the swap and returned `None`, killing a
    ///   turn whose own error text advised switching models. A lighter model on
    ///   another provider was available and succeeded seconds later.
    pub(super) fn decide_quota_escape(&mut self, error: &RuntimeError) -> QuotaEscape {
        self.decide_quota_escape_with_gate(error, ::api::quota::quota_fallback_permitted)
    }

    /// Whether a deep-gate VERIFY / EXEC-implementer leg owns the client
    /// this turn is streaming on. A capacity wall there belongs to that leg's
    /// provider, not the main model's window, so both the escape decider and the
    /// retry cap in front of it stand aside — from one reading, so they cannot
    /// come to disagree about which legs count.
    pub(super) fn deep_leg_owns_the_wire(&self) -> bool {
        self.deep_verify_leg_active || self.exec_impl_leg_active
    }

    /// How many capacity retries the MAIN turn's stream may spend before the
    /// error propagates so [`Self::decide_quota_escape`] can run. `None` keeps
    /// the full `RATE_LIMIT_MAX_ELAPSED` wall-clock budget — the right patience
    /// when riding the wall out is the only recovery there is. `Some` is
    /// `retry::MAIN_TURN_CAPACITY_BURST`, which carries the measurement.
    ///
    /// The answer is decided by whether an escape EXISTS, read from the same
    /// state `decide_quota_escape` answers on, because that decider only ever
    /// sees the error once this cap has already let it through:
    ///
    /// * a cross-provider quota fallback client is installed
    ///   ([`QuotaEscape::Fallback`]), or
    /// * the model on the wire has a lighter rung left on its own provider's
    ///   ladder ([`QuotaEscape::Lighter`]);
    /// * and neither a deep-gate leg nor a turn already running on the fallback
    ///   is in the way — `decide_quota_escape` returns [`QuotaEscape::None`]
    ///   there whatever the error says, so there is nothing to hand over to.
    ///
    /// [`QuotaEscape::Wait`] is deliberately not counted. Whether the window
    /// resets inside the band is a fact about the refusal itself, unknowable
    /// before it arrives — and a *named* reset the budget cannot reach is
    /// already handed over on the first refusal by `classify_for_retry`. Once
    /// the cap does hand over, the wait rule runs unchanged: a reset inside the
    /// band still waits on the main model instead of swapping.
    pub(super) fn main_turn_rate_limit_retry_cap(&self) -> Option<u32> {
        self.main_turn_rate_limit_retry_cap_with_gate(::api::quota::quota_fallback_permitted)
    }

    pub(super) fn main_turn_rate_limit_retry_cap_with_gate(
        &self,
        fallback_permitted: impl FnOnce(::api::ProviderKind) -> bool,
    ) -> Option<u32> {
        if self.deep_leg_owns_the_wire() {
            return None;
        }
        if self.cross_fallback_active() {
            return None;
        }
        // One rung down the same provider — the overload escape, which the
        // account gate never applies to.
        let lighter_rung = !self.overload_demoted_this_turn
            && self
                .effective_request_model()
                .or(self.context_model.as_deref())
                .and_then(::api::starvation_demotion_model)
                .is_some();
        // The cross-provider swap, read through the SAME utilization gate
        // `decide_quota_escape` puts in front of it. A gate that refuses turns
        // an account 429 back into "burst pressure, ride it out" — the escape
        // would answer [`QuotaEscape::None`], so capping here would only shorten
        // the wall into a dead turn.
        let swap_ready = self.quota_fallback_client.is_some()
            && self
                .context_model
                .as_deref()
                .map(::api::detect_provider_kind)
                .is_none_or(fallback_permitted);
        (lighter_rung || swap_ready).then_some(crate::retry::MAIN_TURN_CAPACITY_BURST)
    }

    pub(super) fn decide_quota_escape_with_gate(
        &mut self,
        error: &RuntimeError,
        fallback_permitted: impl FnOnce(::api::ProviderKind) -> bool,
    ) -> QuotaEscape {
        // A deep-gate PLAN/VERIFY/EXEC-implementer leg runs on a swapped deep
        // client, so a hard `RateLimit` here belongs to that provider, not the
        // main model's quota window. Never arm the main-turn quota fallback
        // from one of these legs: that would poison
        // `quota_fallback_active`/`quota_dry_until` and force later main turns
        // onto a fallback chosen for the wrong provider. PLAN/VERIFY have
        // their own candidate handling; EXEC transport failures return to the
        // deep driver's bounded attempt loop.
        if self.deep_leg_owns_the_wire() {
            return QuotaEscape::None;
        }
        if self.cross_fallback_active() {
            return QuotaEscape::None;
        }
        let (retry_after, scope) = match error.provider_error_class() {
            Some(::api::ProviderErrorClass::RateLimit { retry_after, scope }) => {
                (retry_after, scope)
            }
            // A server that dropped the request after its ladder was spent — a 5xx
            // status or an `api_error` frame (t-15565) — is a provider wall as well:
            // it names no account window, and a lighter tier is what gets through
            // (the reported turn: five re-opens, then a dead turn, with the account
            // at 7 % and another client answered in the same minute). From here it
            // takes the road a 529 takes: one tier down, once per turn, then the
            // cross-provider client. `Transient` alone is not enough — it also covers
            // a dropped connection, a silent stream and a 408 / 409, none of which a
            // lighter tier answers — so the text has to name the server too.
            Some(::api::ProviderErrorClass::Transient)
                if core_types::retry_signal::is_server_fault(&error.to_string()) =>
            {
                (None, ::api::CapacityScope::Provider)
            }
            // The one stalled stream that takes the same road: a request zo
            // stopped sending after its model made no progress for two windows
            // in a row (t-68710). The same bytes got the same stall, so sending
            // them again buys nothing; the reported turn did it eight times in 33
            // minutes. A stream the restart ceiling ended names no stop and still
            // fails the turn.
            Some(::api::ProviderErrorClass::Transient)
                if core_types::retry_signal::no_progress_stop(&error.to_string()).is_some() =>
            {
                (None, ::api::CapacityScope::Provider)
            }
            _ => return QuotaEscape::None,
        };
        // Whose capacity ran out decides which of the two account-scoped steps
        // below still make sense. See this function's doc comment: for a provider
        // overload the answer is "neither" — the account window is not the wall,
        // so waiting on its reset and gating on its utilization are both asking
        // about the wrong thing, and the swap they block is the only recovery.
        let account_window = matches!(scope, ::api::CapacityScope::Account);
        let main_provider = self
            .context_model
            .as_deref()
            .map(::api::detect_provider_kind);
        // Prefer holding on the main model when its wall lifts within the band.
        if account_window && !self.quota_waited_this_turn && !self.quota_wait_band.is_zero() {
            if let Some(provider) = main_provider {
                if let Some(wait) = ::api::quota::reset_wait_within_band(
                    provider,
                    retry_after,
                    self.quota_wait_band,
                ) {
                    self.quota_waited_this_turn = true;
                    return QuotaEscape::Wait(wait);
                }
            }
        }
        // A provider that is shedding refused THIS REQUEST SHAPE, so the cheapest
        // recovery is a lighter shape — one tier down the same provider's ladder,
        // once per turn. Tried before the cross-provider swap because it is the
        // smaller change (same credentials, same tool surface, no session cooldown
        // armed) and because the measurement says the tier is the wall. Without
        // this, a session with no cross-provider fallback configured had NO
        // recovery at all: it rode the budget out on the exact shape being
        // refused and then died.
        if !account_window && !self.overload_demoted_this_turn {
            let shed = self
                .effective_request_model()
                .or(self.context_model.as_deref())
                .unwrap_or_default()
                .to_string();
            if let Some(lighter) = ::api::starvation_demotion_model(&shed) {
                let lighter = ::api::resolve_model_alias(&lighter);
                self.overload_demoted_this_turn = true;
                self.overload_demotion_model = Some(lighter.clone());
                self.note_model_switch(SwitchTrigger::Starvation, &shed, &lighter);
                return QuotaEscape::Lighter(lighter);
            }
        }
        // A blocked swap gets at most the one bounded wait above. If that wait
        // was unavailable or has already been consumed, end the turn normally
        // instead of creating an unbounded same-model retry loop.
        if account_window && main_provider.is_some_and(|provider| !fallback_permitted(provider)) {
            return QuotaEscape::None;
        }
        let Some((_, model)) = self.quota_fallback_client.as_ref() else {
            return QuotaEscape::None;
        };
        let model = model.clone();
        self.active_cross_fallback = Some(CrossFallback::Quota);
        self.refusal_fallback_model = None;
        // Sister clear to the refusal one above, same invariant: a per-turn
        // wire-model override from the main model's world must never ride
        // the cross-provider fallback client (assemble_request also guards
        // on `cross_fallback_active` — this keeps the state itself honest).
        self.escalation_model_override = None;
        let cooldown = quota_fallback_cooldown(retry_after);
        self.quota_dry_until = Some(std::time::Instant::now() + cooldown);
        let walled = self.context_model.clone().unwrap_or_default();
        self.note_model_switch(SwitchTrigger::Quota, &walled, &model);
        QuotaEscape::Fallback(model)
    }


    /// Drive one request through whichever client the SYNC turn loop
    /// ([`Self::run_turn_once`]) should use: the native [`ApiClient::stream`]
    /// normally, or — when this turn has swapped to the cross-provider quota
    /// fallback — the async fallback client driven to completion on a scoped
    /// tokio runtime (mirrors `bash.rs`'s sync→async bridge). The fallback is an
    /// [`AsyncApiClient`]; the sync loop has no ambient runtime (the headless
    /// `-p` text path is a sync context), so the bridge picks the same three
    /// cases `bash.rs` does. The render deltas the async client emits are
    /// drained and discarded — the sync loop rebuilds its own view from the
    /// returned events, exactly as it does for the native client.
    pub(super) fn sync_stream_events(
        &mut self,
        request: ApiRequest,
    ) -> Result<Vec<AssistantEvent>, RuntimeError> {
        self.sent_to = self.request_destination(TurnLoop::Sync);
        if let Some((client, _)) = self.active_cross_fallback_client().cloned() {
            return block_on_async_client(client, request);
        }
        self.api_client.stream(request)
    }
}

/// Bound-free so a deep-gate guard, which holds the runtime behind no
/// trait bounds, can report a leg's client swap.
impl<C, T> ConversationRuntime<C, T> {
    /// Tell the installed [`super::SwitchObserver`] that the wire is moving
    /// from `from` to `to` through `trigger` — with the context the new
    /// model has to read as the runtime estimates it now, and the attempt
    /// the switched requests bill to. Silent with no observer, and silent
    /// when the two are the same model (a leg client bound to the main
    /// model rewrites nothing). The observer must not fail the turn, so
    /// nothing here returns an error.
    pub(super) fn note_model_switch(&self, trigger: SwitchTrigger, from: &str, to: &str) {
        self.note_model_switch_for(trigger, from, to, None);
    }

    /// [`Self::note_model_switch`], naming the refusal category that moved the
    /// turn (t-6747) — the ledger row a classifier's switch leaves.
    pub(super) fn note_model_switch_for(
        &self,
        trigger: SwitchTrigger,
        from: &str,
        to: &str,
        category: Option<&str>,
    ) {
        let Some(observer) = self.switch_observer.as_ref() else {
            return;
        };
        if from == to {
            return;
        }
        observer(&ModelSwitch {
            trigger,
            from: from.to_string(),
            to: to.to_string(),
            context_tokens: u64::try_from(crate::estimate_session_tokens(&self.session)).unwrap_or(u64::MAX),
            attempt: self.attempt.clone(),
            category: category.map(str::to_string),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{quota_fallback_prearm_info, quota_fallback_swap_warn};

    #[test]
    fn quota_fallback_notices_round_trip_the_active_model() {
        let model = "openai:gpt-5.6-sol";
        for notice in [
            quota_fallback_swap_warn(model),
            quota_fallback_prearm_info(model, Some("claude-fable-5"), None),
            quota_fallback_prearm_info(model, None, None),
        ] {
            assert_eq!(core_types::parse_quota_fallback_model(&notice), Some(model));
            assert!(!notice.starts_with(core_types::QUOTA_HOLD_NOTICE_PREFIX));
        }
    }

    /// The prearm notice must say WHOSE rate limit and for how long: the bare
    /// "the main model" phrasing was read as a claim about the fallback
    /// provider's quota.
    #[test]
    fn prearm_notice_names_the_cooling_model_and_the_time_left() {
        let notice = quota_fallback_prearm_info(
            "openai:gpt-5.6-luna",
            Some("claude-fable-5"),
            Some(std::time::Duration::from_secs(200)),
        );
        assert!(
            notice.contains("claude-fable-5 is still cooling down") && notice.contains("(4m left)"),
            "got {notice:?}"
        );

        // Unknown main model / elapsed remainder degrade to the generic line.
        let bare = quota_fallback_prearm_info(
            "openai:gpt-5.6-luna",
            None,
            Some(std::time::Duration::ZERO),
        );
        assert!(
            bare.contains("the main model is still cooling down") && !bare.contains("left)"),
            "got {bare:?}"
        );
    }

    use super::{
        quota_fallback_cooldown, QUOTA_FALLBACK_DEFAULT_COOLDOWN, QUOTA_FALLBACK_MAX_COOLDOWN,
    };

    /// [`QUOTA_FALLBACK_DEFAULT_COOLDOWN`]'s contract is that a quota escape
    /// never parks the session off its configured model for the rest of the
    /// day. That held only while the provider stayed silent: a `retry_after`
    /// hint was applied verbatim, so a single weekly-limit 429 advertising many
    /// hours pre-armed every following turn onto the fallback model for that
    /// whole time. The hint is trusted for its shape, not for its size.
    #[test]
    fn a_provider_retry_hint_cannot_park_the_session_past_the_ceiling() {
        use std::time::Duration;

        assert_eq!(
            quota_fallback_cooldown(None),
            QUOTA_FALLBACK_DEFAULT_COOLDOWN,
            "no hint keeps the default window"
        );

        let modest = Duration::from_secs(90);
        assert_eq!(
            quota_fallback_cooldown(Some(modest)),
            modest,
            "a hint inside the ceiling is honored verbatim"
        );

        let weekly_limit = Duration::from_secs(9 * 60 * 60);
        assert_eq!(
            quota_fallback_cooldown(Some(weekly_limit)),
            QUOTA_FALLBACK_MAX_COOLDOWN,
            "an hours-long hint is bounded so the session can probe the main model again"
        );
    }
}
