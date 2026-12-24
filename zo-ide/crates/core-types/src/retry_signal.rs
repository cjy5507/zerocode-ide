//! Single source of truth for classifying a stringified provider error into a
//! retry signal.
//!
//! Several layers independently decide "is this a transient capacity failure?"
//! from a flattened error string:
//!
//! - the `runtime` retry layer picks a backoff *schedule* (longer for capacity
//!   stalls so an overload retry doesn't hammer the pool),
//! - the `runtime` conversation layer picks a live-UI *label* ("provider
//!   overloaded" / "rate limited" / "transient provider error" / "provider error"),
//! - the `runtime` Anthropic stream parser decides whether a `Transport` error
//!   is a *provider-emitted* frame (server already closed the turn — surface it
//!   for a fresh request) versus a recoverable connection drop.
//!
//! Before this module each site carried its own `contains("…")` predicate, so a
//! new provider wording (e.g. a different overload phrase) had to be added in
//! every place or one layer would silently disagree with the others. Keeping the
//! substring vocabulary here means every layer classifies from the *same* words
//! and only maps the resulting [`RetrySignal`] to its own concern.
//!
//! This is a deliberately text-based classifier for the flattened-display path.
//! Callers that hold the *structured* error (e.g. `api::ApiError` with an HTTP
//! status code) should classify from the status directly; this module is the
//! shared fallback for the many places that only see a `Display` string.

use std::time::Duration;

/// How a stringified provider error should be treated by a retry layer.
///
/// Ordering is by escalation, not severity: a capacity stall
/// ([`RateLimit`](Self::RateLimit) / [`Overloaded`](Self::Overloaded)) is "more
/// transient" than a generic [`Transient`](Self::Transient) blip in that it
/// wants a *longer* backoff, while [`Fatal`](Self::Fatal) must fail fast
/// (auth / validation errors that retrying can never fix).
///
/// The two capacity variants exist because **whose** capacity ran out decides
/// what actually recovers the turn, and the two answers are opposites:
///
/// * [`RateLimit`](Self::RateLimit) — *this account's* window is squeezed
///   (HTTP 429 / `rate_limit_error`). Only time helps; the same request on a
///   different model of the same provider hits the same wall, so the honest
///   move is to ride the window out.
/// * [`Overloaded`](Self::Overloaded) — *the provider* shed the request
///   (HTTP 529 / `overloaded_error`). The account's window is irrelevant — this
///   fires at 2 % utilization — the window is seconds-to-minutes rather than the
///   plan's hours, and a lighter model or another provider usually succeeds
///   immediately. Riding it out on the same model is the one thing that does
///   not work.
///
/// Collapsing them into one signal is what let a five-second provider hiccup
/// spend a five-minute account-throttle budget and then refuse the model swap
/// that would have worked (the "hi 쳤는데 Overloaded" turn death).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrySignal {
    /// This account's rate-limit window is exhausted — HTTP 429, a
    /// `rate_limit_error`, or "too many requests" / "rate limit" wording.
    /// Retryable on the *longer* schedule, and only time lifts it.
    RateLimit,
    /// The provider shed the request for its own capacity — HTTP 529 or an
    /// `overloaded_error`. Retryable on the *longer* schedule, but briefly:
    /// switching to a lighter model or another provider is the real recovery.
    Overloaded,
    /// A transient non-capacity failure — a 5xx or a connection/timeout drop.
    /// Retryable on the *standard* backoff schedule.
    Transient,
    /// Not retryable — an auth, validation, or otherwise permanent error.
    Fatal,
}

impl RetrySignal {
    /// True when the signal warrants a retry at all (capacity or transient).
    #[must_use]
    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::RateLimit | Self::Overloaded | Self::Transient)
    }

    /// True for any provider capacity signal (429 / 529 / overloaded / rate
    /// limit) — i.e. "back off on the longer schedule". Callers that must know
    /// *whose* capacity ran out use [`Self::is_rate_limit`] /
    /// [`Self::is_overloaded`] instead.
    #[must_use]
    pub const fn is_capacity(self) -> bool {
        matches!(self, Self::RateLimit | Self::Overloaded)
    }

    /// True only for an **account-window** stall (429). Deliberately false for
    /// [`Self::Overloaded`]: a provider overload must not stamp this account's
    /// throttle state or wait out its window.
    #[must_use]
    pub const fn is_rate_limit(self) -> bool {
        matches!(self, Self::RateLimit)
    }

    /// True only for a **provider-capacity** stall (529 / `overloaded_error`).
    #[must_use]
    pub const fn is_overloaded(self) -> bool {
        matches!(self, Self::Overloaded)
    }
}

/// Whether `text` holds `code` as a word of its own. The same digits inside a
/// request id or a longer number are no status.
fn names_status(text: &str, code: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == code)
}

/// True when the lowercased error text says **this account's** window is
/// squeezed: HTTP 429, or "rate limit" / "too many requests" wording.
///
/// Deliberately excludes 529 / "overloaded" — see [`is_overloaded_text`].
///
/// `lower` MUST already be ASCII-lowercased by the caller (see
/// [`classify_error_text`], which lowercases once and reuses the result).
#[must_use]
pub fn is_account_rate_limit_text(lower: &str) -> bool {
    names_status(lower, "429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("too many requests")
        || is_usage_limit_text(lower)
}

/// True when the lowercased error text names an exhausted **plan window** —
/// ChatGPT's `usage_limit_reached` / "The usage limit has been reached". A
/// usage limit is this account's window (see [`is_account_rate_limit_text`],
/// which includes it); it is singled out here because its wording carried no
/// status and none of the rate-limit words, so it read as a transient blip —
/// seven reconnects and a dead turn for a wall only the clock, or another
/// provider, lifts.
///
/// `lower` MUST already be ASCII-lowercased by the caller.
#[must_use]
pub fn is_usage_limit_text(lower: &str) -> bool {
    lower.contains("usage_limit") || lower.contains("usage limit")
}

/// True when the lowercased error text says **the provider** shed the request
/// for its own capacity: HTTP 529 or an `overloaded_error` / "overloaded".
///
/// `lower` MUST already be ASCII-lowercased by the caller.
#[must_use]
pub fn is_overloaded_text(lower: &str) -> bool {
    names_status(lower, "529") || lower.contains("overloaded")
}

/// True when the lowercased error text carries *either* capacity signal — the
/// umbrella predicate for "back off longer / this is not a hard failure".
///
/// Use this where only "is it capacity?" matters (backoff schedule, provider-
/// emitted-frame detection). Where the *scope* changes the recovery, classify
/// with [`classify_error_text`] and branch on the variant instead.
///
/// `lower` MUST already be ASCII-lowercased by the caller.
#[must_use]
pub fn is_capacity_text(lower: &str) -> bool {
    is_account_rate_limit_text(lower) || is_overloaded_text(lower)
}

/// True when a lowercased error says the request BODY was too big to accept —
/// the provider's own 413 (`request_too_large` / "Request exceeds the maximum
/// size"), a gateway's 413 ("payload too large", "request entity too large"),
/// or the 507 case where an upstream retry gateway could not buffer the body.
/// Re-sending that same body is deterministic; callers must reduce it before
/// retrying.
///
/// This is a BYTE-size signal, not a token-count one. A request can sit well
/// inside the model's context window and still be refused — many images, large
/// base64 attachments, or a few huge tool results blow the body limit long
/// before the token ceiling. It is nevertheless classified alongside the
/// token-overflow signals because both are answered by shrinking the request
/// and sending it again; the runtime tells them apart by this very predicate
/// (`conversation/overflow_recovery.rs`) and for bytes cuts the oldest pictures
/// out of the request first — a summary does not shrink a screenshot — before
/// it compacts.
#[must_use]
pub fn is_request_too_large_text(lower: &str) -> bool {
    (lower.contains("request buffer limit")
        && (lower.contains("exceeded") || lower.contains("exceeds")))
        || lower.contains("request_too_large")
        || lower.contains("request too large")
        || lower.contains("payload too large")
        || lower.contains("request entity too large")
        || lower.contains("exceeds the maximum size")
}

/// A gateway's content filter refused the request for its text — the relays
/// built on new-api (`AgentRouter` among them) answer `content-blocked` (400) or
/// `sensitive_words_detected` (500) when their filter scores the prompt as
/// unwanted. The same bytes are refused again, so it is never retried as is;
/// what can change the verdict is the text, which the runtime may trim of what
/// it attached on its own before asking once more. No first-party provider
/// answers with these words.
#[must_use]
pub fn is_content_refusal_text(lower: &str) -> bool {
    lower.contains("content-blocked")
        || lower.contains("content_blocked")
        || lower.contains("sensitive_words_detected")
}

/// Recovery advice appended to a model capability refusal when image inputs
/// are rejected by a text-only endpoint.
pub const UNSUPPORTED_VISION_HINT_BODY: &str =
    "This model does not accept image inputs. Switch to a vision-capable model with /model, or remove the image attachment.";

/// True when a lowercased error text indicates the model does not accept image
/// (vision) inputs.
///
/// `lower` MUST already be ASCII-lowercased by the caller.
#[must_use]
pub fn is_unsupported_vision_text(lower: &str) -> bool {
    lower.contains("does not support image inputs")
        || lower.contains("does not support image input")
        || lower.contains("does not accept image")
        || lower.contains("does not accept images")
        || lower.contains("unknown variant image_url")
}

/// The host a request never reached, when the error text says the NETWORK
/// failed rather than the provider: reqwest's `error sending request for url
/// (…)` and `error trying to connect`, a DNS failure, a route that is gone.
/// A refused connection is deliberately not one — the network carried the
/// SYN and the far side said no — and neither is a timeout, which a slow
/// backend produces as readily as a dead link.
///
/// `None` for everything else. The host is what a caller probes to learn the
/// link is back.
/// The token an error head carries when the provider named its reset:
/// `; retry-after: <seconds>`. Written by the `api` error display and read
/// back by [`reset_hint_in_text`], so the seconds survive the flattening every
/// retry layer classifies from.
pub const RESET_HINT_TOKEN: &str = "retry-after: ";

/// The reset a flattened error names, if any — the seconds after
/// [`RESET_HINT_TOKEN`] in the machine-readable head. A hint past the hint
/// separator is prose and is not read.
#[must_use]
pub fn reset_hint_in_text(error_message: &str) -> Option<Duration> {
    let head = machine_readable_head(error_message);
    let (_, rest) = head.split_once(RESET_HINT_TOKEN)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u64>().ok().map(Duration::from_secs)
}

/// A reset wait the way a person reads a clock: `2h 17m`, `17m`, `40s`.
/// Minutes round up so a wait never reads shorter than it is.
#[must_use]
pub fn human_reset_wait(wait: Duration) -> String {
    let secs = wait.as_secs();
    if secs < 60 {
        return format!("{}s", secs.max(1));
    }
    let minutes = secs.div_ceil(60);
    if minutes < 60 {
        return format!("{minutes}m");
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// The host and port a request that lost the network was going to: the port
/// its URL names, else its scheme's. The host is empty when `message` names
/// none; `None` when it does not say the network failed.
#[must_use]
pub fn network_outage_address(message: &str) -> Option<(String, u16)> {
    let lower = message.to_ascii_lowercase();
    let outage = lower.contains("error sending request")
        || lower.contains("error trying to connect")
        || lower.contains("dns error")
        || lower.contains("failed to lookup address")
        || lower.contains("network is unreachable")
        || lower.contains("no route to host")
        || lower.contains("network is down");
    if !outage {
        return None;
    }
    let (scheme, rest) = message.split_once("://").unwrap_or_default();
    let scheme_port = if scheme.ends_with("http") { 80 } else { 443 };
    let authority = rest.split(['/', ')', ' ', '?', '"']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = authority
        .rsplit_once(':')
        .and_then(|(host, port)| Some((host, port.parse().ok()?)))
        .unwrap_or((authority, scheme_port));
    Some((host.trim_matches(['[', ']']).to_string(), port))
}

/// True when the lowercased error text carries a *non-capacity* transient
/// signal: a retryable 5xx status or a connection/timeout/EOF drop.
///
/// The structured API layer treats every HTTP status `>= 500` as retryable.
/// This flattened-text fallback cannot safely parse arbitrary status tokens, so
/// keep the common provider/gateway server-error vocabulary explicit, including
/// Cloudflare-style 52x errors surfaced as `api returned 520 <unknown status code>`.
///
/// `lower` MUST already be ASCII-lowercased by the caller.
#[must_use]
pub fn is_transient_text(lower: &str) -> bool {
    ["500", "502", "503", "504", "520", "521", "522", "523", "524", "525", "526"]
        .iter()
        .any(|code| names_status(lower, code))
        || lower.contains("connection reset")
        || lower.contains("connection refused")
        || lower.contains("connection closed")
        || lower.contains("timed out")
        || lower.contains("timeout")
        // A silent stream: the provider sent no response event within its stall
        // window, or zo cut an attempt that made no progress for that window
        // (`stream_startup_no_progress`). Transient, like a timeout.
        || lower.contains("no response event within")
        || lower.contains(NO_PROGRESS_WORDS)
        || lower.contains("broken pipe")
        || lower.contains("eof")
        // reqwest/hyper mid-body drops. `error decoding response body` is
        // reqwest's Decode error — for a streaming SSE body it means the
        // connection died mid-transfer (truncated chunked/compressed stream),
        // the same class as `connection reset`, but its text matched nothing
        // here, so the turn failed fatally instead of retrying (the reported
        // "✘ turn: … error decoding response body"). `incomplete message` is
        // hyper's IncompleteMessage (server closed mid-response); `error
        // reading a body` covers hyper's body-read transport variant.
        || lower.contains("error decoding response body")
        || lower.contains("incomplete message")
        || lower.contains("error reading a body")
        // Some provider backends close an accepted streaming request with this
        // generic terminal marker and no structured status. A fresh request is
        // safe; treating it as fatal forced the user to submit `continue`.
        || lower.contains("backend reported a terminal stream failure")
}

/// True when the lowercased error text says **the provider's own server** failed
/// the request: an HTTP 5xx answer (`api returned 502 Bad Gateway: …`) or Anthropic's
/// `api_error` stream frame (`api stream error (api_error): …`). Not this account's
/// window ([`is_account_rate_limit_text`]), not the provider's capacity
/// ([`is_overloaded_text`]), and not the wire between the two — a dropped
/// connection, a silent stream or a timeout, which [`is_transient_text`] also
/// counts as retryable.
///
/// It answers a different question than [`is_transient_text`]. That one decides
/// whether to *retry*, so a loose match on any "500" costs at most one more
/// attempt. This one decides whether to *change the model* once the retries are
/// spent — a lighter tier answers a server that dropped this request and nothing
/// else — so it is anchored on the two shapes `api::ApiError` displays. An HTTP
/// answer reads `api returned <status>`; an SSE `error` event rides an HTTP 200
/// and so has no status to read, and its own `api_error` type is the evidence. A
/// token count ("5000 tokens"), an idle budget ("no stream data for 500s") or a
/// port ("…:5003") must not read as a server fault. A capacity signal wins, as it
/// does everywhere in this module.
///
/// `lower` MUST already be ASCII-lowercased by the caller; a raw message goes
/// through [`is_server_fault`].
#[must_use]
pub fn is_server_fault_text(lower: &str) -> bool {
    !is_capacity_text(lower)
        && (lower.contains("api stream error (api_error)") || answers_with_server_status(lower))
}

/// `api returned 5xx` — the status `ApiError::Api` displays, three digits and no
/// more (`api returned 5000` is somebody's count, not a status).
fn answers_with_server_status(lower: &str) -> bool {
    const ANSWER: &str = "api returned 5";
    lower.match_indices(ANSWER).any(|(at, answer)| {
        let mut rest = lower[at + answer.len()..].bytes();
        matches!(
            (rest.next(), rest.next(), rest.next()),
            (Some(tens), Some(ones), after)
                if tens.is_ascii_digit()
                    && ones.is_ascii_digit()
                    && !after.is_some_and(|byte| byte.is_ascii_digit())
        )
    })
}

/// [`is_server_fault_text`] for a raw provider error: classifies the machine-readable
/// head only ([`machine_readable_head`]) — a hint is prose written for a person and
/// carries vocabulary of its own — and lowercases once.
#[must_use]
pub fn is_server_fault(error_message: &str) -> bool {
    is_server_fault_text(&machine_readable_head(error_message).to_ascii_lowercase())
}

/// Marker that separates the machine-readable head of an error string from the
/// human-facing recovery hint appended after it: a blank line plus a two-space
/// indent.
///
/// Load-bearing in **both** directions. `api::ApiError`'s `Display` emits every
/// hint with this exact prefix, and [`classify_error_text`] classifies only the
/// text before the first occurrence — because a hint is prose written for a
/// person and inevitably contains the very vocabulary this module matches on.
/// That is not hypothetical: the 529 hint explains "this is NOT your account's
/// rate limit", and matching it re-read a provider overload as an account
/// throttle, restoring the 300 s budget and the 120 s account cool-down the
/// scope split exists to prevent (caught by live-firing the real binary, not by
/// the unit tests, which classified the bare head). The retry-exhaustion hint
/// ("Rate limited. …") carried the same hazard before that.
pub const HINT_SEPARATOR: &str = "\n\n  ";

/// The machine-readable head of an error string: everything before the first
/// [`HINT_SEPARATOR`]. Callers that match error *vocabulary* must classify this,
/// never the whole `Display` output.
#[must_use]
pub fn machine_readable_head(error_message: &str) -> &str {
    error_message
        .split_once(HINT_SEPARATOR)
        .map_or(error_message, |(head, _)| head)
}

/// Classify a raw (not yet lowercased) provider error string into a
/// [`RetrySignal`]. Strips any human-facing hint ([`HINT_SEPARATOR`]),
/// lowercases once, then applies the shared vocabulary: capacity signals win
/// over generic transient signals, and anything matching neither is
/// [`RetrySignal::Fatal`].
///
/// Within the capacity arms the **account** window wins over the overload
/// wording when a message somehow carries both. That direction is deliberate:
/// mis-reading a real 429 as an overload would swap models on an exhausted
/// account (the swap target shares the account and 429s too), whereas the
/// reverse mistake only costs one extra same-model retry.
#[must_use]
pub fn classify_error_text(error_message: &str) -> RetrySignal {
    let lower = machine_readable_head(error_message).to_ascii_lowercase();
    // A body that was refused for its SIZE — or for its TEXT by a gateway's
    // content filter — is deterministic: the same bytes will be refused again,
    // so this must never fall through to the transient or rate-limit arms and
    // burn a retry budget on an identical request, whatever status it came
    // with. The structured API layer classifies them
    // as `ContextOverflow` / `ContentRefused` and changes the request before
    // re-sending; this flattened-text path has no such lever, so `Fatal` is the
    // honest answer.
    if is_request_too_large_text(&lower) || is_content_refusal_text(&lower) {
        RetrySignal::Fatal
    } else if is_account_rate_limit_text(&lower) {
        RetrySignal::RateLimit
    } else if is_overloaded_text(&lower) {
        RetrySignal::Overloaded
    } else if is_transient_text(&lower) {
        RetrySignal::Transient
    } else {
        RetrySignal::Fatal
    }
}

/// A provider stream *mid-flight* retry, surfaced so a live UI can show the
/// otherwise-silent reconnect pause as "reconnecting", not a freeze.
///
/// Distinct from the establish-time retry the `runtime` retry layer already
/// renders: this fires when a stream that has already started reading restarts
/// its own upstream connection internally (the provider closed the HTTP body
/// pre-commit). That internal restart never returns an error to the runtime
/// retry layer, so without this notice the turn just stalls for the backoff
/// delay. Carries the already-classified [`retry_notice_label`] text plus the
/// attempt counter and backoff delay so the consumer can render a message
/// without re-parsing the error.
#[derive(Debug, Clone)]
pub struct StreamRetryNotice {
    /// What this notice describes; drives the consumer's wording.
    pub kind: StreamNoticeKind,
    /// Human-readable cause label from [`retry_notice_label`].
    pub label: &'static str,
    /// 1-based restart number: this reconnect sends the request for the
    /// `attempt + 1`th time.
    pub attempt: u32,
    /// Most restarts the stream makes before it surfaces the error, so the
    /// request goes out at most `max_attempts + 1` times.
    pub max_attempts: u32,
    /// Backoff delay before this attempt's reconnect — or, for a quiet
    /// stretch ([`StreamNoticeKind::QuietReasoning`],
    /// [`StreamNoticeKind::QuietWaiting`]), how long the stream has been quiet
    /// so far.
    pub delay: std::time::Duration,
    /// Set when zo cut the attempt itself because its model made no progress
    /// for the stall window: the row names the model and the wait instead of a
    /// cause label.
    pub no_progress: Option<NoProgressCut>,
}

/// An attempt zo cut because its model made no progress for the stall window,
/// and where the cut stands in the run of cuts after which zo stops sending the
/// request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoProgressCut {
    /// The model the request went to.
    pub model: String,
    /// How long zo waited without a response event before it cut the attempt.
    pub waited: std::time::Duration,
    /// This cut's number in the run of cuts in a row, 1-based.
    pub cut: u32,
    /// The cuts in a row after which zo stops sending the request.
    pub of: u32,
}

/// What a [`StreamRetryNotice`] describes: a reconnect backoff (the stream
/// stalled and is re-opening), or a quiet stretch — the connection is alive and
/// delivering keep-alive chunks, but the model has produced no visible event
/// yet. A quiet stretch is reasoning only while the model said it began to
/// think ([`QuietStretch::Reasoning`]); without that signal it is a wait
/// ([`QuietStretch::Waiting`]): a request the server accepted and holds, or a
/// summary the turn compacts on, is not the model thinking (t-71285).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamNoticeKind {
    #[default]
    Reconnect,
    QuietReasoning,
    QuietWaiting,
}

/// What a quiet stretch of a stream is, as far as its events tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietStretch {
    /// Inside a reasoning item the model opened and has not closed.
    Reasoning,
    /// No reasoning signal: keep-alives, or events that say only that the
    /// response is accepted and in progress.
    Waiting,
}

/// The words one quiet stretch is said in: `phrase` before a clock, `label` on
/// the stream's notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietWords {
    pub phrase: &'static str,
    pub label: &'static str,
}

impl QuietStretch {
    /// The one table of a quiet stretch's words: the status line's phrase
    /// and the notice's label, which a helper's manifest shows, are read here.
    #[must_use]
    pub const fn words(self) -> QuietWords {
        match self {
            Self::Reasoning => QuietWords {
                phrase: "model reasoning silently",
                label: "model reasoning silently — stream alive",
            },
            Self::Waiting => QuietWords {
                phrase: "waiting for the model",
                label: "waiting for the model — stream alive",
            },
        }
    }

    /// The notice a stream raises for this stretch.
    #[must_use]
    pub const fn notice_kind(self) -> StreamNoticeKind {
        match self {
            Self::Reasoning => StreamNoticeKind::QuietReasoning,
            Self::Waiting => StreamNoticeKind::QuietWaiting,
        }
    }
}

/// Label of the [`StreamNoticeKind::QuietReasoning`] notice, from
/// [`QuietStretch::words`]: the name the tests that pin the wording read it by.
/// Nothing matches on it at run time — a quiet stretch reaches the status line
/// as a phase, not as a row whose text is read (t-71285).
pub const QUIET_REASONING_LABEL: &str = QuietStretch::Reasoning.words().label;

/// Prefix of the quota-hold warning the runtime emits when a hard 429 parks
/// the turn on the same model until its quota window resets (the wait band).
/// Shared for the same reason as [`QUIET_REASONING_LABEL`]: the runtime stamps
/// it on the transcript warning, and the TUI matches the prefix to flip the
/// spinner into a "rate-limited · holding for quota reset" state — without it
/// the (up to 15-minute) sleep reads as a plain "no output" hang and users
/// Esc out of a turn that would have resumed on its own.
pub const QUOTA_HOLD_NOTICE_PREFIX: &str = "Main model rate-limited";

/// The receipt a turn the refusal ladder moved off the chosen model leaves
/// (t-6747): which category, the model it left, the one it continues on, and
/// for how long — a model a person chose is a binding, so leaving it is said
/// every time. A function, because both models are catalog facts handed in.
#[must_use]
pub fn refusal_route_warn(from: &str, to: &str, category: Option<&str>) -> String {
    let category = category.map_or_else(String::new, |word| format!(" ({word})"));
    format!(
        "The model's safety classifier declined this request{category} — this turn continues on \
         {to} instead of {from}, the category's route; the next turn starts on {from} again."
    )
}

/// The notice beside a refusal the ladder leaves standing because the
/// provider routes its category nowhere (t-6747): no model is switched to
/// answer what the provider declined.
#[must_use]
pub fn refusal_stands_notice(category: &str) -> String {
    format!(
        "The provider routes `{category}` declines to no other model, so this refusal stands — \
         nothing is retried on another model."
    )
}

/// What the ladder asks the person before leaving the model they chose
/// (t-6747, `smart.classifierFallback: ask`).
#[must_use]
pub fn refusal_switch_question(from: &str, to: &str, category: Option<&str>) -> String {
    let category = category.map_or_else(String::new, |word| format!(" ({word})"));
    format!(
        "The safety classifier declined {from}'s answer twice{category}. Continue this turn on \
         {to}, the category's route? Always: switch without asking for this model."
    )
}

/// What the ladder says when its switch question closed unanswered (t-7153):
/// the prompt ceiling bounds the wait and decides nothing, so the turn stays
/// on the chosen model — in the permission prompt's own words for the same
/// fact ("a timeout, not a decision").
#[must_use]
pub fn refusal_switch_unanswered_notice(from: &str, to: &str, ceiling_secs: u64) -> String {
    format!(
        "The switch question ({from} → {to}) expired after {ceiling_secs}s with no answer. This \
         is a timeout, not a decision: this turn stays on {from} and the decline stands. Answer \
         it next time, or set `smart.classifierFallback` to `auto` (`--classifier-fallback \
         auto`) to switch without asking."
    )
}

/// What the ladder says when nobody was at the keyboard to ask (t-7153):
/// `ask` cannot be answered by an absent person, so the turn stays; a session
/// that should switch unattended is run with `auto`.
#[must_use]
pub fn refusal_switch_unasked_notice(from: &str, to: &str) -> String {
    format!(
        "The category's route is {to}, but `smart.classifierFallback` is `ask` and nobody is at \
         the keyboard to answer — a question nobody can be asked is not a yes: this turn stays \
         on {from} and the decline stands. Run with `--classifier-fallback auto` (or set the \
         setting) to switch without asking."
    )
}

/// The topic word and the short title of the ladder's switch question
/// (t-17474): a question zo puts to the person itself carries them, so the pane
/// titles it and a window picks its own words for it by the topic — neither
/// dresses it as a tool permission.
pub const REFUSAL_SWITCH_TOPIC: &str = "model_switch";
/// See [`REFUSAL_SWITCH_TOPIC`].
pub const REFUSAL_SWITCH_TITLE: &str = "Switch models?";
/// The topic word of the declined-images question (t-17474).
pub const DECLINED_IMAGES_TOPIC: &str = "declined_images";
/// The short title of the declined-images question (t-17474).
pub const DECLINED_IMAGES_TITLE: &str = "Retry without the images?";

/// What the ladder asks when the declined request carried images (t-6747): a
/// picture of a declined screen re-declines whoever reads it, so they are
/// sent again only if the person keeps them.
#[must_use]
pub fn declined_images_question(count: usize) -> String {
    let what = if count == 1 { "an image" } else { "images" };
    format!(
        "The declined request carried {what} ({count}). A picture of a declined screen is \
         declined again by whoever reads it. Retry without the {count}? (the conversation keeps \
         a note where each was)"
    )
}

/// System warning when a refusal has been declined twice and the catalog's
/// refusal fallback is on another provider: this turn is handed to `target`
/// like a quota fallback, so the reply is not lost to a sticky classifier.
#[must_use]
pub fn refusal_cross_provider_warn(target: &str) -> String {
    format!(
        "The model's safety classifier declined this request twice — handing this turn to \
         {target} on another provider. The original model resumes automatically afterward."
    )
}

/// System notice for the P3 last resort: no fallback is available, so the turn
/// dropped the earlier declined exchange still in context and asked the same
/// model once more (the classifier reads the whole conversation).
pub const REFUSAL_CONTEXT_CLEANED_WARN: &str =
    "No provider fallback is available — asked the same model again with the earlier declined \
     exchange dropped from context.";

/// What the ladder says before its last rung (t-10956): a long conversation
/// the classifier keeps declining is compacted — its old context, pictures
/// and all, becomes a summary — and the same model is asked once more with
/// the person's last message as they wrote it. It is what the surfaced
/// notice told the person to do ("on a long session, /compact can too"),
/// done for them, once.
#[must_use]
pub fn refusal_compaction_notice(model: &str) -> String {
    format!(
        "The safety classifier declined this long conversation twice — compacting it and asking \
         {model} once more, your last message as you wrote it."
    )
}

/// What stands beside the surfaced decline when the compacted retry was
/// declined too (t-10956): nothing more is tried on its own.
pub const REFUSAL_COMPACTED_RETRY_DECLINED: &str =
    "The compacted conversation was declined too — nothing more is tried on its own.";

/// What a surfaced decline says when it is one this conversation already had
/// surfaced (t-15890): the provider routes the category nowhere, every
/// automatic step was spent on it last turn, and the conversation has not
/// changed materially since — so this turn asked once, with the person's words
/// as they wrote them, and stopped. Shown in the place of the ordinary
/// surfaced notice and recorded as the turn's answer, so it says what is true
/// of the person's next `continue`, and what helps instead.
pub const REFUSAL_STANDING_NOTICE: &str =
    "The safety classifier declined this again. The last turn's decline in this conversation \
     stood after every automatic step, and the conversation has not changed materially since, \
     so this turn asked once and stopped instead of running those steps again. Sending the \
     same request again — a bare \"continue\" — will be declined again. What helps: narrow or \
     rephrase the request, /model to another provider, or a fresh session (/new).";

/// What a turn says when it sends nothing (t-57512): its words are, to the
/// byte, the ones a decline stood on — the turn that recorded
/// [`REFUSAL_STANDING_NOTICE`] asked once with them — and the conversation has
/// not changed materially since, so the same request would meet the same
/// decline. Shown on the screen only: the standing notice stays the one record
/// of it, and what helps is that notice's own sentence.
pub const REFUSAL_STANDING_REPEAT_NOTICE: &str =
    "The safety classifier's decline still stands. These are the words it already declined, \
     and the conversation has not changed materially since, so this turn sent nothing. What \
     helps: narrow or rephrase the request, /model to another provider, or a fresh session \
     (/new).";

/// What stands beside a surfaced decline while pictures from earlier in the
/// conversation are still in it (t-10956): each rides every request, the
/// declined ones too — the declines of 2026-09-27 carried a screenshot from
/// the conversation's first question on every one of six requests.
#[must_use]
pub fn refusal_pictures_ride_notice(count: usize) -> String {
    let (what, ride, them) = if count == 1 {
        ("image", "rides", "it")
    } else {
        ("images", "ride", "them")
    };
    format!(
        "{count} {what} from earlier in this conversation {ride} every request, the declined \
         ones too — /compact or /new leaves {them} behind."
    )
}

/// System warning on the first turn pre-armed by the session-scoped refusal
/// cooldown, naming the model the session now continues on (a same-provider
/// Opus override or a cross-provider peer) — or "the refusal fallback" when
/// none is known yet. A function so the two emitters (sync eprintln,
/// streaming render block) share one wording, and so the threshold and the
/// cooldown are the runtime's own constants rather than numbers repeated in
/// prose: `turns` is the consecutive-refusal count that arms the cooldown and
/// `cooldown` its length.
#[must_use]
pub fn refusal_prearm_warn(model: Option<&str>, turns: u8, cooldown: std::time::Duration) -> String {
    let target = match model {
        Some(model) if !model.trim().is_empty() => model,
        _ => "the refusal fallback",
    };
    let minutes = cooldown.as_secs().div_ceil(60);
    format!(
        "Safety classifier declined {turns} consecutive turns — continuing this session on {target} \
         for ~{minutes}m; the original model retries automatically afterward."
    )
}

/// Prefix of both quota-fallback notices. The fallback model id follows this
/// prefix and ends at the first `;`, allowing renderers to distinguish an
/// active provider swap from [`QUOTA_HOLD_NOTICE_PREFIX`] without parsing the
/// rest of the human-readable explanation.
pub const QUOTA_FALLBACK_ACTIVE_NOTICE_PREFIX: &str = "Quota fallback active on ";

/// Extract the active fallback model from a quota-fallback system notice.
///
/// Returns `None` for quota-hold notices and malformed or empty fallback
/// markers. The returned slice borrows the model id directly from `text`.
#[must_use]
pub fn parse_quota_fallback_model(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(QUOTA_FALLBACK_ACTIVE_NOTICE_PREFIX)?;
    let (model, _) = rest.split_once(';')?;
    (!model.is_empty()).then_some(model)
}

/// A short, human-readable label for a stringified provider error, for a live
/// "retrying in Ns" notice. Distinguishes an explicit *overload* from a plain
/// rate limit so the user can see which capacity wall they hit, and keeps that
/// wording in the same file as the classifier so it never drifts out of sync.
#[must_use]
pub fn retry_notice_label(error_message: &str) -> &'static str {
    // zo cut the stream itself because the model made no progress in time;
    // calling that a provider error hid it behind seven reconnect rows (t-68710).
    let head = machine_readable_head(error_message).to_ascii_lowercase();
    if head.contains("no response event within") || head.contains(NO_PROGRESS_WORDS) {
        return "no progress from the model";
    }
    match classify_error_text(error_message) {
        RetrySignal::Overloaded => "provider overloaded",
        RetrySignal::RateLimit => "rate limited",
        RetrySignal::Transient => "transient provider error",
        // A fatal-by-text error still reaches a "retrying in Ns" row when the
        // stream restarts on its structured retryable flag (a `server_error`
        // frame), so it is named apart from a transient fault, not labelled as
        // one. Deriving every label from the one classifier keeps the notice
        // honest.
        RetrySignal::Fatal => "provider error",
    }
}

/// The longest cause a retry row carries. A provider's own sentence fits whole
/// — Google's quota and capacity answers run to about 300 characters — and only
/// a body dump past this is shortened.
pub const RETRY_REASON_MAX_CHARS: usize = 400;

/// An error's text as the cause on a retry row: one line with single spaces, and
/// text past [`RETRY_REASON_MAX_CHARS`] cut at the last word break before it,
/// with `…`. A fixed 120-character cut once hid the end of Google's
/// "Resource has been exhausted (e.g. check quota)." (2026-11-15).
#[must_use]
pub fn retry_notice_reason(error_message: &str) -> String {
    let line = error_message.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= RETRY_REASON_MAX_CHARS {
        return line;
    }
    let head: String = line.chars().take(RETRY_REASON_MAX_CHARS).collect();
    let kept = head.rfind(' ').map_or(head.as_str(), |at| &head[..at]);
    format!("{kept}…")
}

/// The words a stall cut is named by: zo cut an attempt because its model made
/// no progress for the stall window. [`is_transient_text`] reads them, so a
/// stall stays retryable.
const NO_PROGRESS_WORDS: &str = "made no progress for";

/// `<model> made no progress for <wait><after>`: how every surface names an
/// attempt zo cut because no response event came for the stall window, whether
/// or not the response had started. `after` names the failures before it in the
/// same run of restarts (` after server_error x7`), or is empty.
#[must_use]
pub fn no_progress_words(model: &str, waited: std::time::Duration, after: &str) -> String {
    format!("{model} {NO_PROGRESS_WORDS} {}{after}", wait_words(waited))
}

/// `so zo cut the request (<cut>/<of>)`: where a cut stands in the run of cuts
/// in a row after which zo stops sending the request.
#[must_use]
pub fn no_progress_cut_words(cut: u32, of: u32) -> String {
    format!("so zo cut the request ({cut}/{of})")
}

/// What the cut that ends a run adds to [`no_progress_cut_words`];
/// [`no_progress_stop`] finds a stopped request by it.
const NO_PROGRESS_STOP: &str = "and stopped sending it";

/// `so zo cut the request (<cuts>/<cuts>) and stopped sending it`: the cut that
/// ends a run, after which zo sends the request no more.
#[must_use]
pub fn no_progress_stop_words(cuts: u32) -> String {
    format!("{} {NO_PROGRESS_STOP}", no_progress_cut_words(cuts, cuts))
}

/// The clause that names a request zo stopped sending because its model made no
/// progress in time (`<model> made no progress for 240s, so zo cut the request
/// (2/2) and stopped sending it`), read out of a stringified error. `None` for
/// any other error, including a cut zo sent again and a run the restart ceiling
/// ended. The runtime continues such a turn one tier lighter and quotes the
/// clause (t-68710).
#[must_use]
pub fn no_progress_stop(error_message: &str) -> Option<&str> {
    const STALL_TYPE: &str = "(stream_startup_no_progress): ";
    let head = machine_readable_head(error_message);
    let start = head.find(STALL_TYPE)? + STALL_TYPE.len();
    let clause = head[start..].split(';').next()?.trim_end();
    clause.ends_with(NO_PROGRESS_STOP).then_some(clause)
}

/// A wait as the stall words give it: whole seconds, or tenths under a second.
fn wait_words(waited: std::time::Duration) -> String {
    if waited < std::time::Duration::from_secs(1) {
        format!("{:.1}s", waited.as_secs_f64())
    } else {
        format!("{}s", waited.as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        declined_images_question, refusal_cross_provider_warn, refusal_prearm_warn,
        refusal_route_warn, refusal_stands_notice, refusal_switch_question,
        refusal_switch_unanswered_notice, refusal_switch_unasked_notice,
        QUOTA_FALLBACK_ACTIVE_NOTICE_PREFIX, QUOTA_HOLD_NOTICE_PREFIX,
        RetrySignal, classify_error_text, network_outage_address,
        parse_quota_fallback_model,
    };
    use std::time::Duration;

    /// A gateway's content filter refuses the same bytes every time, so its
    /// refusal is never retried as is — whatever its status (`AgentRouter`
    /// answers 400 `content-blocked` and 500 `sensitive_words_detected`) and
    /// whatever digits its request id happens to carry. A plain 500 without
    /// that vocabulary is still the transient it always was.
    #[test]
    fn a_gateway_content_refusal_is_fatal_whatever_its_status_or_request_id() {
        for refusal in [
            "provider transport: api returned 400 Bad Request (agent_router_api_error): content-blocked (request id: 20260912095204573)",
            "api returned 500 Internal Server Error (new_api_error): sensitive_words_detected",
        ] {
            assert_eq!(classify_error_text(refusal), RetrySignal::Fatal, "{refusal}");
        }
        assert_eq!(
            classify_error_text("api returned 500 Internal Server Error (api_error): upstream failed"),
            RetrySignal::Transient
        );
    }

    /// A request that never left the machine names the host and port it was
    /// for; a provider that answered, a refusal, or a timeout is not an outage.
    #[test]
    fn a_network_outage_is_told_from_a_provider_fault_and_names_its_address() {
        for (url, host, port) in [
            ("https://chatgpt.com/backend-api/codex/responses", "chatgpt.com", 443),
            ("http://127.0.0.1:8080/v1/messages", "127.0.0.1", 8080),
            ("http://models.example.com/v1", "models.example.com", 80),
            ("https://key@models.example.com:8443/v1", "models.example.com", 8443),
            ("http://[::1]:11434/v1", "::1", 11434),
            ("https://[::1]/v1", "::1", 443),
        ] {
            let text = format!("provider stream: transport error sending request for url ({url}): client error");
            assert_eq!(network_outage_address(&text), Some((host.to_string(), port)), "{url}");
        }
        assert_eq!(
            network_outage_address("error trying to connect: dns error: failed to lookup address"),
            Some((String::new(), 443))
        );
        assert_eq!(network_outage_address("api returned 503 overloaded"), None);
        assert_eq!(network_outage_address("connection refused (os error 61)"), None);
        assert_eq!(network_outage_address("operation timed out"), None);
    }

    /// An **account-window** stall: only time lifts it, so it keeps the long
    /// ride-it-out budget and must never trigger a same-account model swap.
    #[test]
    fn account_window_signals_classify_as_rate_limit() {
        for msg in [
            "HTTP 429 Too Many Requests",
            "rate_limit_error: rate limit exceeded",
            "Too Many Requests",
            "api returned 429 Too Many Requests (rate_limit_error): This request would exceed your account's rate limit.",
            "api stream error (usage_limit_reached): The usage limit has been reached",
        ] {
            assert_eq!(
                classify_error_text(msg),
                RetrySignal::RateLimit,
                "{msg:?} must be an account rate-limit signal"
            );
            assert!(classify_error_text(msg).is_capacity());
        }
    }

    /// A **provider-capacity** stall: the account window is irrelevant (this
    /// fires at 2 % utilization), so it gets its own signal and, downstream, its
    /// own short budget plus an immediate escape to a lighter model.
    #[test]
    fn provider_capacity_signals_classify_as_overloaded() {
        for msg in [
            "overloaded_error: Overloaded",
            "upstream OVERLOADED",
            "api stream error (529)",
            "api stream error (overloaded_error): Overloaded",
            "api returned 529 <unknown status code> (overloaded_error): Overloaded",
        ] {
            assert_eq!(
                classify_error_text(msg),
                RetrySignal::Overloaded,
                "{msg:?} must be a provider-overload signal"
            );
            let signal = classify_error_text(msg);
            assert!(signal.is_capacity(), "{msg:?} must back off on the long schedule");
            assert!(
                !signal.is_rate_limit(),
                "{msg:?} must not be charged to this account's window"
            );
        }
    }

    /// A server's fault whose request id holds the digits of a status is still
    /// the server's fault, and a relay that names the status is still read.
    #[test]
    fn the_digits_of_a_request_id_are_no_status() {
        for id in ["req_4291", "8c429f", "req_5290"] {
            let text = format!("api returned 500 Internal Server Error: failed ({id})");
            assert_eq!(classify_error_text(&text), RetrySignal::Transient, "{text}");
        }
        for id in ["req_5001", "8c503f", "req_5201"] {
            let text = format!("api returned 400 Bad Request (invalid_request_error): failed ({id})");
            assert_eq!(classify_error_text(&text), RetrySignal::Fatal, "{text}");
        }
        for text in ["upstream answered: status: 503", r#"{"error":{"code":502,"message":"failed"}}"#] {
            assert_eq!(classify_error_text(text), RetrySignal::Transient, "{text}");
        }
        assert_eq!(classify_error_text("upstream answered: status 429"), RetrySignal::RateLimit);
        assert_eq!(classify_error_text("upstream error (529)"), RetrySignal::Overloaded);
    }

    /// Both vocabularies in one string resolves to the account window: swapping
    /// models on an exhausted account only moves the 429 to the swap target.
    #[test]
    fn account_window_wins_when_both_vocabularies_appear() {
        assert_eq!(
            classify_error_text("api returned 429 Too Many Requests: upstream overloaded"),
            RetrySignal::RateLimit
        );
    }

    /// A body refused for its SIZE is deterministic — the same bytes fail
    /// again — so it must never reach the rate-limit or transient arms and
    /// spend a retry budget on an identical request.
    #[test]
    fn oversized_request_bodies_classify_as_fatal() {
        for msg in [
            "api returned 413 Payload Too Large (request_too_large): Request exceeds the maximum size",
            "413 Request Entity Too Large",
            "507 Insufficient Storage: request buffer limit exceeded",
            "payload too large",
        ] {
            assert_eq!(
                classify_error_text(msg),
                RetrySignal::Fatal,
                "{msg:?} must not be retried unchanged"
            );
        }
    }

    #[test]
    fn non_capacity_transient_signals_classify_as_transient() {
        for msg in [
            "HTTP 500 Internal Server Error",
            "502 Bad Gateway",
            "503 Service Unavailable",
            "504 Gateway Timeout",
            "api returned 520 <unknown status code>: error code: 520",
            "Cloudflare 522 connection timed out",
            "request timed out",
            "connection reset by peer",
            "broken pipe",
            // A streaming body that dies mid-transfer surfaces through
            // reqwest/hyper as a decode/read failure, not a named
            // connection error — it must retry, not kill the turn.
            "transport error: http error: error decoding response body",
            "connection error: incomplete message",
            "error reading a body from connection",
            "turn: runtime: provider stream: transport error: api stream error: backend reported a terminal stream failure",
        ] {
            assert_eq!(
                classify_error_text(msg),
                RetrySignal::Transient,
                "{msg:?} must be a transient signal"
            );
        }
    }

    /// The provider's own server failing the request is told from a capacity wall, from
    /// the request being at fault, and from the wire failing — by the shapes `api`
    /// displays, not by digits, because this answer changes the model.
    #[test]
    fn a_server_fault_is_told_from_a_capacity_wall_the_request_and_the_wire() {
        use super::{is_server_fault, is_server_fault_text, HINT_SEPARATOR};

        for fault in [
            "runtime: provider stream: transport error: api stream error (api_error): Internal server error",
            "api returned 500 Internal Server Error (api_error): Internal server error",
            "provider transport: api failed after 6 attempts: api returned 502 Bad Gateway: <html>bad gateway</html>",
            "api returned 503 Service Unavailable: upstream connect error",
            "api returned 504 Gateway Timeout: upstream request timeout",
            "api returned 520 <unknown status code>: error code: 520",
            "api returned 500",
        ] {
            assert!(
                is_server_fault_text(&fault.to_ascii_lowercase()),
                "{fault:?} is the provider's server failing"
            );
            assert!(is_server_fault(fault), "{fault:?}");
        }

        for other in [
            // Capacity — the provider's, or this account's — has its own signal and wins.
            "api stream error (overloaded_error): Overloaded",
            "api returned 529 <unknown status code> (overloaded_error): Overloaded",
            "api returned 429 Too Many Requests (rate_limit_error): slow down",
            "api returned 503 Service Unavailable: upstream overloaded",
            // The request's own fault; and digits that are somebody's count, not a status.
            "api returned 400 Bad Request (invalid_request_error): prompt has 5000 tokens over the limit",
            "api returned 408 Request Timeout: upstream timed out",
            "api returned 5000 Whatever",
            // The wire's: a silent stream, a dropped connection, a timeout, a port.
            "api stream error (stream_idle_timeout): no stream data for 500s; backend went silent",
            "http error: error sending request for url (https://api.example.com:5003/v1/messages)",
            "connection reset by peer",
            "request timed out",
            "api stream error: backend reported a terminal stream failure",
            // Neither a status nor a frame type: nothing to anchor on.
            "internal server error",
        ] {
            assert!(!is_server_fault(other), "{other:?} is not the provider's server failing");
        }

        // A hint is prose for a person: it neither makes a fault nor hides one.
        assert!(!is_server_fault(&format!(
            "api returned 400 Bad Request (invalid_request_error): nope{HINT_SEPARATOR}The docs list api returned 500."
        )));
        assert!(is_server_fault(&format!(
            "api returned 500 Internal Server Error (api_error): boom{HINT_SEPARATOR}Try again."
        )));
    }

    #[test]
    fn permanent_errors_classify_as_fatal() {
        for msg in [
            "authentication_error: invalid API key",
            "invalid_request_error: messages too long",
            "401 Unauthorized",
            "507 Insufficient Storage: exceeded request buffer limit while retrying upstream",
        ] {
            assert_eq!(
                classify_error_text(msg),
                RetrySignal::Fatal,
                "{msg:?} must be fatal (fail fast)"
            );
        }
    }

    /// A human-facing hint appended after [`HINT_SEPARATOR`] must not reach the
    /// vocabulary match. The hint that broke this said "this is NOT your account's
    /// rate limit" — prose denying the account scope, from which the classifier
    /// derived the account scope.
    #[test]
    fn hints_after_the_separator_are_not_classified() {
        use super::{machine_readable_head, HINT_SEPARATOR};

        let head = "api stream error (overloaded_error): Overloaded";
        let rendered = format!(
            "{head}{HINT_SEPARATOR}Provider capacity issue — this is NOT your account's rate limit."
        );
        assert_eq!(machine_readable_head(&rendered), head);
        assert_eq!(classify_error_text(&rendered), RetrySignal::Overloaded);

        // A string with no hint is returned whole — the split must not eat a
        // machine-readable body that happens to contain blank lines elsewhere.
        let bodied = "api returned 400: {\n\n\"error\": \"bad\"}";
        assert_eq!(machine_readable_head(bodied), bodied);

        // And the separator does not hide a REAL signal that sits in the head.
        let throttled = format!("api returned 429 Too Many Requests{HINT_SEPARATOR}Rate limited.");
        assert_eq!(classify_error_text(&throttled), RetrySignal::RateLimit);
    }

    #[test]
    fn capacity_wins_over_transient_when_both_present() {
        // A 529 alongside a 503-looking body is still a capacity stall.
        assert_eq!(
            classify_error_text("api stream error 529 (503 backend)"),
            RetrySignal::Overloaded
        );
    }

    #[test]
    fn retryability_helpers_agree_with_variant() {
        assert!(RetrySignal::RateLimit.is_retryable());
        assert!(RetrySignal::RateLimit.is_capacity());
        assert!(RetrySignal::RateLimit.is_rate_limit());
        assert!(!RetrySignal::RateLimit.is_overloaded());
        assert!(RetrySignal::Overloaded.is_retryable());
        assert!(RetrySignal::Overloaded.is_capacity());
        assert!(RetrySignal::Overloaded.is_overloaded());
        // The load-bearing asymmetry: an overload is capacity pressure but is
        // NOT this account's throttle, so every account-scoped consequence
        // (window wait, cool-down stamp, 95 %-utilization swap gate) skips it.
        assert!(!RetrySignal::Overloaded.is_rate_limit());
        assert!(RetrySignal::Transient.is_retryable());
        assert!(!RetrySignal::Transient.is_capacity());
        assert!(!RetrySignal::Transient.is_rate_limit());
        assert!(!RetrySignal::Fatal.is_retryable());
        assert!(!RetrySignal::Fatal.is_capacity());
        assert!(!RetrySignal::Fatal.is_rate_limit());
    }

    /// The seconds a provider named ride the machine head as
    /// `retry-after: N`; prose after the hint separator is never read as one.
    #[test]
    fn a_reset_hint_is_read_from_the_machine_head_only() {
        use super::{HINT_SEPARATOR, RESET_HINT_TOKEN, reset_hint_in_text};
        assert_eq!(
            reset_hint_in_text(
                "api returned 429 Too Many Requests (usage_limit_reached): The usage limit \
                 has been reached; retry-after: 8220"
            ),
            Some(Duration::from_secs(8220))
        );
        assert_eq!(
            reset_hint_in_text(&format!(
                "api returned 429{HINT_SEPARATOR}wait, {RESET_HINT_TOKEN}30"
            )),
            None,
            "a hint is prose"
        );
        assert_eq!(reset_hint_in_text("api returned 429; retry-after: soon"), None);
        assert_eq!(reset_hint_in_text("connection reset"), None);
    }

    /// A reset wait reads like a clock, and minutes round up.
    #[test]
    fn a_reset_wait_reads_like_a_clock() {
        use super::human_reset_wait;
        assert_eq!(human_reset_wait(Duration::from_secs(8220)), "2h 17m");
        assert_eq!(human_reset_wait(Duration::from_secs(3600)), "1h 0m");
        assert_eq!(human_reset_wait(Duration::from_secs(61)), "2m");
        assert_eq!(human_reset_wait(Duration::from_secs(40)), "40s");
        assert_eq!(human_reset_wait(Duration::ZERO), "1s");
    }

    #[test]
    fn notice_label_distinguishes_overload_from_rate_limit() {
        use super::retry_notice_label;
        assert_eq!(
            retry_notice_label("api stream error (overloaded_error): Overloaded"),
            "provider overloaded"
        );
        assert_eq!(
            retry_notice_label("HTTP 429 Too Many Requests"),
            "rate limited"
        );
        assert_eq!(retry_notice_label("rate_limit exceeded"), "rate limited");
        assert_eq!(
            retry_notice_label("connection reset by peer"),
            "transient provider error"
        );
        assert_eq!(
            retry_notice_label("api stream error (server_error): retry"),
            "provider error",
            "a fatal-by-text server error is not named as transient"
        );
        let stall = "api stream error (stream_startup_no_progress): no response event within 120s after server_error x7; transport keep-alives are not progress";
        let cut = "api stream error (stream_startup_no_progress): gpt-6.1-sol made no progress for 240s, so zo cut the request (1/2); transport keep-alives are not progress";
        for text in [stall, cut] {
            assert_eq!(
                retry_notice_label(text),
                "no progress from the model",
                "zo's own cut of a stream with no progress says what happened, not a provider fault (t-68710): {text}"
            );
            assert_eq!(
                classify_error_text(text),
                RetrySignal::Transient,
                "a stall is still retried like an idle timeout: {text}"
            );
        }
    }

    #[test]
    fn fallback_notice_markers_are_stable_and_unambiguous() {
        let model = "openai:gpt-5.6-sol";
        let swap = format!(
            "{QUOTA_FALLBACK_ACTIVE_NOTICE_PREFIX}{model}; the main model is rate-limited"
        );
        let prearm = format!(
            "{QUOTA_FALLBACK_ACTIVE_NOTICE_PREFIX}{model}; the main model is still cooling down"
        );
        assert_eq!(parse_quota_fallback_model(&swap), Some(model));
        assert_eq!(parse_quota_fallback_model(&prearm), Some(model));

        let hold = format!("{QUOTA_HOLD_NOTICE_PREFIX} (claude-fable-5); holding this turn");
        assert_eq!(parse_quota_fallback_model(&hold), None);
        assert_eq!(parse_quota_fallback_model("Quota fallback active on ; malformed"), None);
        // The refusal notices name the models they left and swapped to, and
        // never a release id from code — both are catalog facts handed in.
        assert_eq!(
            refusal_route_warn("claude-fable-5-1", "claude-opus-4-8", Some("cyber")),
            "The model's safety classifier declined this request (cyber) — this turn continues \
             on claude-opus-4-8 instead of claude-fable-5-1, the category's route; the next turn \
             starts on claude-fable-5-1 again."
        );
        assert!(refusal_stands_notice("reasoning_extraction").contains("this refusal stands"));
        assert!(
            refusal_switch_question("claude-fable-5-1", "claude-opus-4-8", Some("cyber"))
                .contains("Continue this turn on claude-opus-4-8")
        );
        assert!(declined_images_question(1).contains("carried an image (1)"));
        // Silence is not consent (t-7153): both notices name the model the
        // turn stays on and say the question was not answered.
        let expired = refusal_switch_unanswered_notice("claude-fable-5-1", "claude-opus-4-8", 45);
        assert!(expired.contains("a timeout, not a decision") && expired.contains("45s"));
        assert!(expired.contains("stays on claude-fable-5-1"));
        let unasked = refusal_switch_unasked_notice("claude-fable-5-1", "claude-opus-4-8");
        assert!(unasked.contains("not a yes") && unasked.contains("stays on claude-fable-5-1"));
        assert!(refusal_cross_provider_warn("gpt-5.6-sol").contains("gpt-5.6-sol on another provider"));
        assert!(refusal_prearm_warn(Some("gpt-5.6-sol"), 2, std::time::Duration::from_secs(30 * 60)).contains("continuing this session on gpt-5.6-sol for ~30m"));
        // No model → the generic constant, which names no lineup.
        assert!(refusal_prearm_warn(None, 2, std::time::Duration::from_secs(90)).contains("2 consecutive turns — continuing this session on the refusal fallback for ~2m"));
        assert!(!refusal_prearm_warn(None, 2, std::time::Duration::from_secs(60)).contains("Fable"));
    }

    /// The words of a decline that stands (t-15890) say what the person's next
    /// `continue` will meet and what helps instead — and are the one place
    /// they are written.
    #[test]
    fn a_standing_decline_says_what_a_bare_continue_will_meet_and_what_helps() {
        use super::{REFUSAL_COMPACTED_RETRY_DECLINED, REFUSAL_STANDING_NOTICE};
        for said in [
            "declined this again",
            "\"continue\" — will be declined again",
            "narrow or rephrase the request",
            "/model to another provider",
            "a fresh session (/new)",
        ] {
            assert!(REFUSAL_STANDING_NOTICE.contains(said), "{said:?} is in: {REFUSAL_STANDING_NOTICE}");
        }
        // It is not the notice of a first surfaced decline, and does not
        // send the person to a `/compact` the ladder already made for them.
        assert!(!REFUSAL_STANDING_NOTICE.contains("/compact"));
        assert_ne!(REFUSAL_STANDING_NOTICE, REFUSAL_COMPACTED_RETRY_DECLINED);
    }

    /// The line of a turn that sent nothing because its words repeat the ones a
    /// decline stood on (t-57512): it says the decline stands and that nothing
    /// went out, and ends on the standing notice's own "What helps" sentence,
    /// so the two cannot come to say different things.
    #[test]
    fn a_turn_that_repeats_a_standing_decline_says_it_sent_nothing_and_what_helps() {
        use super::{REFUSAL_STANDING_NOTICE, REFUSAL_STANDING_REPEAT_NOTICE};
        let what_helps = REFUSAL_STANDING_NOTICE
            .find("What helps:")
            .map(|at| &REFUSAL_STANDING_NOTICE[at..])
            .expect("the standing notice says what helps");
        assert!(
            REFUSAL_STANDING_REPEAT_NOTICE.ends_with(what_helps),
            "{what_helps:?} ends: {REFUSAL_STANDING_REPEAT_NOTICE}"
        );
        for said in [
            "decline still stands",
            "the words it already declined",
            "has not changed materially",
            "this turn sent nothing",
        ] {
            assert!(
                REFUSAL_STANDING_REPEAT_NOTICE.contains(said),
                "{said:?} is in: {REFUSAL_STANDING_REPEAT_NOTICE}"
            );
        }
        assert!(!REFUSAL_STANDING_REPEAT_NOTICE.contains("asked once"), "this turn asked nothing");
    }

    /// A retry row carries the provider's whole sentence; only a body dump past
    /// the cap is cut, at a word break.
    #[test]
    fn a_retry_reason_keeps_the_providers_sentence_whole() {
        let google = "provider transport: api returned 429 Too Many Requests (RESOURCE_EXHAUSTED): \
             Google gave no quota, rate or capacity reason — Resource has been exhausted (e.g. check quota).";
        assert_eq!(super::retry_notice_reason(google), google);
        assert_eq!(
            super::retry_notice_reason("first line\n\n  second\r\nthird"),
            "first line second third"
        );
        let dump = "word ".repeat(200);
        let reason = super::retry_notice_reason(&dump);
        assert!(reason.ends_with("word…"), "{reason}");
        assert!(reason.chars().count() <= super::RETRY_REASON_MAX_CHARS + 1, "{reason}");
    }
}
