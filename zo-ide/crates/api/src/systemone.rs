//! TypeSafe System One — a typed judgment endpoint, not a message model.
//!
//! `POST /v1/systemone` takes a `state` (a string, object or array), a `model`
//! and named `questions`, and answers each question inside the answer space
//! the question declared: a choice from its named criteria or a position along
//! its ordered levels, a probability for every one of them, and a confidence.
//! It writes no prose, so it does not fit
//! [`crate::ProviderClient`]'s message contract and is not reached by putting
//! its address into a provider row
//! (`docs/design/jev-decision-shadow-20260917.md` §1, §2.3).
//!
//! This module is the wire and nothing else: which questions to ask and what
//! an answer means belong to `runtime::decision`. What it owns is the
//! transport's honesty — one closed table of failure tokens, retries only
//! where the contract says a retry can help (429 and 529), and a deadline that
//! bounds the whole call, backoff included. Without a key it does not touch the
//! network at all.
//!
//! It sends bytes, not a request: what leaves is what the Jev door
//! (`zerocode_core::jev::door`) cleared — consent, budget, withheld lines and
//! caps — and the one caller that holds such bytes is zo's door
//! (`tools::smart_router::jev_gate`). A typed request is serialized there,
//! after the door, never here.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use jev_socket::Socket;
use judgment_provider::{MAX_RESPONSE_BYTES, Prepared, Provider, ProviderKind};
use serde::{Deserialize, Serialize};

/// The public endpoint's origin.
pub const SYSTEMONE_BASE_URL: &str = "https://api.typesafe.ai";
/// The judgment route under the origin.
pub const SYSTEMONE_PATH: &str = "/v1/systemone";
/// The model the SDKs call by default.
pub const SYSTEMONE_MODEL: &str = "jev-latest";
/// Where the SDKs read the key from, and so where this client reads it.
pub const SYSTEMONE_API_KEY_ENV: &str = "TYPESAFE_API_KEY";
/// Test/diagnostic override for the origin (`http://host:port`), for the same
/// reason the routing probe has `ZO_PROBE_BASE_URL`: only a test that crosses a
/// real socket catches a wire-shaped failure. The key is still required.
pub const SYSTEMONE_BASE_URL_ENV: &str = "ZO_SYSTEMONE_BASE_URL";
/// The first backoff after a 429 or 529; each later one doubles.
pub const SYSTEMONE_RETRY_BASE_DELAY: Duration = Duration::from_millis(200);
/// How many times one call may be re-sent after a 429 or 529.
pub const SYSTEMONE_MAX_RETRIES: u32 = 3;

// The grid an answer's numbers arrive on is a fact about the WIRE, and it is
// spelled once for both programs in `zerocode_core::jev::ANSWER_STEP` — the
// window's screen judgments derive their tolerances from the same rounding,
// and a fact spelled twice is two facts that can disagree. Its reader here is
// `runtime::memory::rerank`, which already reads that crate.

/// The contract's "overloaded" status. It is not in the HTTP registry, so it
/// has no name there.
const OVERLOADED_STATUS: u16 = 529;

/// The most of a refused request's body read for the server's code
/// (t-55423): a managed server's refusal is a few dozen bytes, and a body
/// past this names no code — its status stands as it came.
pub const MAX_REFUSAL_BYTES: usize = 256;

/// The longest a refused request's body is waited on for the server's code
/// (t-55423), and never past the call's own deadline: a managed server writes
/// its refusal at once, and a body slower than this names no code.
pub const MAX_REFUSAL_WAIT: Duration = Duration::from_millis(300);

/// The statuses the contract names, and the failure each one is. Any other
/// non-success status is [`SystemOneFailure::Http`].
const NAMED_STATUSES: [(u16, SystemOneFailure); 4] = [
    (reqwest::StatusCode::UNAUTHORIZED.as_u16(), SystemOneFailure::Unauthorized),
    (reqwest::StatusCode::UNPROCESSABLE_ENTITY.as_u16(), SystemOneFailure::InvalidRequest),
    (reqwest::StatusCode::TOO_MANY_REQUESTS.as_u16(), SystemOneFailure::RateLimited),
    (OVERLOADED_STATUS, SystemOneFailure::Overloaded),
];

/// Every way one call can end without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemOneFailure {
    /// 401 — the key was refused.
    Unauthorized,
    /// 422 — the request body was refused.
    InvalidRequest,
    /// 429 — the account's rate limit, still standing after the retries.
    RateLimited,
    /// 529 — the service is overloaded, still after the retries.
    Overloaded,
    /// Any other non-success status.
    Http(u16),
    /// The request never completed at the socket.
    Transport,
    /// The deadline passed before an answer arrived.
    Timeout,
    /// An answer arrived that is not the contract's shape.
    Schema,
    /// No key is configured; nothing was sent.
    NoKey,
    RestartRequired,
    Configuration,
    ResponseTooLarge,
    ContextTruncated,
    NoTokenProbabilities,
    TooManyOptions,
    DeadlineBudget,
    SettingsChanged,
}

impl SystemOneFailure {
    /// The failure's token — the one table of these words, read verbatim by
    /// every counter and ledger that names a failure. `Http` reads `http` here;
    /// [`Self::ledger_token`] adds its status.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::InvalidRequest => "invalid_request",
            Self::RateLimited => "rate_limited",
            Self::Overloaded => "overloaded",
            Self::Http(_) => "http",
            Self::Transport => "transport",
            Self::Timeout => "timeout",
            Self::Schema => "schema",
            Self::NoKey => "no_key",
            Self::RestartRequired => "provider_restart_required",
            Self::Configuration => "provider_settings",
            Self::ResponseTooLarge => "provider_response_too_large",
            Self::ContextTruncated => "provider_context_truncated",
            Self::NoTokenProbabilities => judgment_provider::Refusal::NoTokenProbabilities.token(),
            Self::TooManyOptions => judgment_provider::Refusal::TooManyOptions.token(),
            Self::DeadlineBudget => judgment_provider::Refusal::DeadlineBudget.token(),
            Self::SettingsChanged => judgment_provider::Refusal::SettingsChanged.token(),
        }
    }

    /// The token a ledger row keeps: [`Self::token`], with the status after it
    /// for an unnamed one (`http_503`). A counter keeps the bare token, since a
    /// counter's reasons must stay a closed set.
    #[must_use]
    pub fn ledger_token(self) -> String {
        match self {
            Self::Http(status) => format!("{}_{status}", self.token()),
            other => other.token().to_string(),
        }
    }

    fn from_status(status: u16) -> Self {
        NAMED_STATUSES
            .iter()
            .find_map(|(named, failure)| (*named == status).then_some(*failure))
            .unwrap_or(Self::Http(status))
    }

    /// Whether the contract says waiting can help: a rate limit or an
    /// overload. A refused key, a refused body or a malformed answer is the
    /// same answer the second time.
    const fn retryable(self) -> bool {
        matches!(self, Self::RateLimited | Self::Overloaded)
    }

    /// Whether nothing came back from the server: the deadline passed, or the
    /// socket broke. A request that ends so lets go of the client it rode
    /// (t-13199); a status, any status, is a response and leaves it standing.
    const fn unanswered(self) -> bool {
        matches!(self, Self::Transport | Self::Timeout)
    }
}

/// What reading a refused request's body found (t-55423): the code its server
/// named, when it was one a managed server uses, the provider's refusal named
/// beside a 502's code (t-58193), and how many of the body's bytes were read
/// to find them.
#[derive(Debug, Default, PartialEq, Eq)]
struct RefusalRead {
    code: Option<&'static str>,
    refusal: Option<&'static str>,
    read: usize,
}

/// The wait a refusal's head names (t-58193): its `Retry-After` in whole
/// seconds, read as the chat providers read it; a date names none.
fn retry_after(answer: &reqwest::Response) -> Option<Duration> {
    answer
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// Reads `answer`, a refused request's response, for the code its server
/// named: at most [`MAX_REFUSAL_BYTES`] of its body, for no longer than
/// [`MAX_REFUSAL_WAIT`] or what is left until `deadline`, whichever ends
/// first. A deadline already passed reads nothing.
async fn refusal_read(mut answer: reqwest::Response, deadline: Instant) -> RefusalRead {
    let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()) else {
        return RefusalRead::default();
    };
    let status = answer.status();
    let mut body = Vec::new();
    let whole = tokio::time::timeout(left.min(MAX_REFUSAL_WAIT), async {
        while let Some(chunk) = answer.chunk().await.ok()? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_REFUSAL_BYTES { return None; }
        }
        Some(())
    })
    .await;
    let (code, refusal) = match whole.ok().flatten() {
        None => (None, None),
        Some(()) if status == reqwest::StatusCode::BAD_GATEWAY => decode_refusal(&body),
        Some(()) => (refusal_code(&body), None),
    };
    RefusalRead { code, refusal, read: body.len() }
}

/// The codes a managed server names a refused request with: local-judgment's
/// `Error::Busy`, `Error::ServerStopped` and `Error::Restarting`, which this
/// crate does not depend on. No other word a refused body says is kept
/// (t-55423, t-57772).
const REFUSAL_CODES: [&str; 3] = ["operation_busy", "server_stopped", "server_restarting"];

/// The code a refused body names, when it is one of [`REFUSAL_CODES`].
fn refusal_code(body: &[u8]) -> Option<&'static str> {
    let said = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    let word = said.get("error")?.as_str()?;
    REFUSAL_CODES.into_iter().find(|code| *code == word)
}

/// The code a managed server names a `502` with when its runtime answered and
/// the provider refused the answer: local-judgment's `Error::Protocol`, which
/// this crate does not depend on (t-58193).
const DECODE_REFUSAL_CODE: &str = "native_protocol_failed";

/// Every refusal a provider names, in `judgment_provider`'s own words.
const PROVIDER_REFUSALS: &[judgment_provider::Refusal] = &judgment_provider::Refusal::ALL;

/// The provider's refusal of a request longer than its model reads, as
/// [`SystemOneCall::server_refusal`] names it (t-58193): the one refusal a
/// seat answers by asking with less.
pub const SYSTEMONE_CUT_REFUSAL: &str = judgment_provider::Refusal::Truncated.token();

/// The code and the provider's refusal a refused `502` body names: the code
/// when it is [`DECODE_REFUSAL_CODE`], and beside it the refusal when it is
/// one of [`PROVIDER_REFUSALS`]. No other word the body says is kept.
fn decode_refusal(body: &[u8]) -> (Option<&'static str>, Option<&'static str>) {
    let Ok(said) = serde_json::from_slice::<serde_json::Value>(body) else { return (None, None) };
    if said.get("error").and_then(serde_json::Value::as_str) != Some(DECODE_REFUSAL_CODE) {
        return (None, None);
    }
    let word = said.get("refusal").and_then(serde_json::Value::as_str);
    let mut refusals = PROVIDER_REFUSALS.iter().copied().map(judgment_provider::Refusal::token);
    (Some(DECODE_REFUSAL_CODE), refusals.find(|token| Some(*token) == word))
}

/// The criteria key under which a Noul says what its yes means.
const NOUL_YES: &str = "true";

/// The criteria key under which a Noul says what its no means.
const NOUL_NO: &str = "false";

/// A question's answer space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SystemOneQuestionKind {
    Choice,
    Score,
    /// Whether a condition holds, answered as one probability of yes
    /// (docs.typesafe.ai/primitives/noul) — with no confidence beside it,
    /// because two outcomes and one number say all there is.
    Noul,
}

/// The answer space a question offers, in the shape the contract writes it.
///
/// Untagged because the wire already tells the two apart: a choice's criteria
/// is an object of named options, a score's is an array whose order IS the
/// level numbering. One field rather than two question types is what lets a
/// request mix both kinds in the single map the endpoint takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SystemOneCriteria {
    /// Option name → what it means, or `None` for an option offered by name.
    Named(BTreeMap<String, Option<String>>),
    /// Level descriptions, the low end of the scale first. A level's number is
    /// its place here, counted from zero.
    Ordered(Vec<String>),
    /// Option name → what it covers, what belongs to another option, and
    /// examples: a choice whose options are easily confused, each described
    /// by the same three keys so the model compares them directly
    /// (docs.typesafe.ai, how-to-build: "define contrastive Choice criteria").
    Contrastive(BTreeMap<String, SystemOneContrast>),
}

/// One option of a [`SystemOneCriteria::Contrastive`] choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemOneContrast {
    pub what: String,
    pub not_for: String,
    pub examples: Vec<String>,
}

impl SystemOneCriteria {
    /// The option names a choice offers, in name order — none for a score.
    /// One reading for both kinds of choice, so a reader of the answer never
    /// matches on how the options were described.
    pub fn options(&self) -> impl Iterator<Item = &str> + '_ {
        let (named, contrastive) = match self {
            Self::Named(options) => (Some(options), None),
            Self::Contrastive(options) => (None, Some(options)),
            Self::Ordered(_) => (None, None),
        };
        named
            .into_iter()
            .flat_map(BTreeMap::keys)
            .chain(contrastive.into_iter().flat_map(BTreeMap::keys))
            .map(String::as_str)
    }

    /// A score's levels, the low end first — `None` for a choice.
    #[must_use]
    pub fn levels(&self) -> Option<&[String]> {
        match self {
            Self::Ordered(levels) => Some(levels),
            Self::Named(_) | Self::Contrastive(_) => None,
        }
    }
}

/// One named question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemOneQuestion {
    #[serde(rename = "type")]
    pub kind: SystemOneQuestionKind,
    pub instructions: String,
    pub criteria: SystemOneCriteria,
}

impl SystemOneQuestion {
    /// A choice question over `criteria`.
    #[must_use]
    pub fn choice<'a>(
        instructions: &str,
        criteria: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Self {
        Self {
            kind: SystemOneQuestionKind::Choice,
            instructions: instructions.to_string(),
            criteria: SystemOneCriteria::Named(
                criteria
                    .into_iter()
                    .map(|(name, description)| (name.to_string(), description.map(str::to_string)))
                    .collect(),
            ),
        }
    }

    /// A Noul question: `instructions` say what the condition is, `yes` and
    /// `no` what each outcome means — the boundary cases a condition alone
    /// leaves open.
    ///
    /// The two criteria keys are the wire's own words for the outcomes. The
    /// window's wire builds the same object (`zerocode_core::jev::noul`),
    /// which this crate cannot read, so a contract in a crate that reads both
    /// holds the two builders to one shape.
    #[must_use]
    pub fn noul(instructions: &str, yes: &str, no: &str) -> Self {
        Self {
            kind: SystemOneQuestionKind::Noul,
            instructions: instructions.to_string(),
            criteria: SystemOneCriteria::Named(BTreeMap::from([
                (NOUL_YES.to_string(), Some(yes.to_string())),
                (NOUL_NO.to_string(), Some(no.to_string())),
            ])),
        }
    }

    /// A choice question whose options are described by contrast: each is
    /// `(name, what it covers, what it is not for, examples)`.
    #[must_use]
    pub fn contrastive_choice<'a>(
        instructions: &str,
        options: impl IntoIterator<Item = (&'a str, &'a str, &'a str, &'a [&'a str])>,
    ) -> Self {
        Self {
            kind: SystemOneQuestionKind::Choice,
            instructions: instructions.to_string(),
            criteria: SystemOneCriteria::Contrastive(
                options
                    .into_iter()
                    .map(|(name, what, not_for, examples)| {
                        (
                            name.to_string(),
                            SystemOneContrast {
                                what: what.to_string(),
                                not_for: not_for.to_string(),
                                examples: examples.iter().map(|example| (*example).to_string()).collect(),
                            },
                        )
                    })
                    .collect(),
            ),
        }
    }

    /// A score question over `levels`, the low end of the scale first.
    ///
    /// The contract takes between two and ten levels, and judges each on its
    /// own: the model is shown a level's words and never its number or its
    /// neighbours, so a level has to describe a situation rather than a degree.
    #[must_use]
    pub fn score<'a>(instructions: &str, levels: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            kind: SystemOneQuestionKind::Score,
            instructions: instructions.to_string(),
            criteria: SystemOneCriteria::Ordered(levels.into_iter().map(str::to_string).collect()),
        }
    }
}

/// One request: borrowed, since the questions are the same for every call and
/// the state is the caller's.
#[derive(Serialize)]
pub struct SystemOneRequest<'a, S: Serialize + ?Sized> {
    pub state: &'a S,
    pub model: &'a str,
    pub questions: &'a BTreeMap<String, SystemOneQuestion>,
}

/// What the contract bills: input tokens (output is free).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct SystemOneUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// A response in the contract's shape. The answers stay raw here: what makes
/// an answer valid depends on the question that was asked, which is the
/// caller's.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SystemOneResponse {
    pub model: String,
    pub answers: BTreeMap<String, serde_json::Value>,
    pub usage: SystemOneUsage,
}

/// A choice question's answer, as the contract shapes one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SystemOneChoiceAnswer {
    #[serde(rename = "type")]
    pub kind: SystemOneQuestionKind,
    pub choice: String,
    pub probabilities: BTreeMap<String, f64>,
    pub confidence: f64,
}

/// A score question's answer, as the contract shapes one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SystemOneScoreAnswer {
    #[serde(rename = "type")]
    pub kind: SystemOneQuestionKind,
    /// The position along the levels: every level number weighted by its
    /// probability, so it can land between two. Two different spreads can share
    /// one score, which is why [`Self::probabilities`] is read beside it.
    pub score: f64,
    /// Level number → the description the request gave it. A level may be
    /// described by an object or an array, so whatever was sent is kept.
    pub legend: BTreeMap<String, serde_json::Value>,
    /// Level number → probability. The values sum to one.
    pub probabilities: BTreeMap<String, f64>,
    pub confidence: f64,
}

impl SystemOneResponse {
    /// The answer to `question` read as a choice answer: `None` when there is
    /// no answer by that name, `Some(Err(_))` when there is one that is not
    /// choice-shaped.
    #[must_use]
    pub fn choice_answer(
        &self,
        question: &str,
    ) -> Option<Result<SystemOneChoiceAnswer, serde_json::Error>> {
        self.answers.get(question).map(SystemOneChoiceAnswer::deserialize)
    }

    /// The answer to `question` read as a score answer, on the same terms as
    /// [`Self::choice_answer`].
    #[must_use]
    pub fn score_answer(
        &self,
        question: &str,
    ) -> Option<Result<SystemOneScoreAnswer, serde_json::Error>> {
        self.answers.get(question).map(SystemOneScoreAnswer::deserialize)
    }
}

/// How one call went: the answer or the failure, how many times it was
/// re-sent, how long it took end to end, and what it really cost.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemOneCall {
    /// Local decision wording identity; never sent as a provider parameter.
    pub decision_rubric: Option<u32>,
    /// The winning attempt's outcome, and the winner's own re-sends.
    pub outcome: Result<SystemOneResponse, SystemOneFailure>,
    pub retries: u32,
    /// The code the server named in the body it refused the winning attempt
    /// with (t-55423): behind a `503`, one of a managed server's
    /// `REFUSAL_CODES`; behind a `502`, its `native_protocol_failed`
    /// (`DECODE_REFUSAL_CODE`, t-58193); and nothing else — never the body's
    /// own words. `None` when the body named none of them or could not be read
    /// within `MAX_REFUSAL_BYTES` and the call's deadline, and for every
    /// outcome but a refusal.
    pub server_error_code: Option<&'static str>,
    /// The provider's refusal a managed server named beside a `502` (t-58193):
    /// its runtime answered and the provider refused the answer —
    /// `provider_context_truncated` for a request longer than the model reads.
    /// One of the provider's own refusal words, never the body's; `None` for
    /// every other outcome.
    pub server_refusal: Option<&'static str>,
    /// How long the server asked to be left alone (t-58193): the
    /// `Retry-After` beside a stopped or busy server's `503`, a rate limit's
    /// `429` or the contract's overloaded `529`, in the whole seconds the
    /// header gives. `None` for every other outcome, and for a header that
    /// names no number of seconds.
    pub retry_after: Option<Duration>,
    /// The whole call, first byte to the answer that was used.
    pub elapsed: Duration,
    /// Requests that actually left, across every attempt this call made —
    /// re-sends and a hedge's second copy alike, including one a dropped
    /// loser had already sent.
    ///
    /// The client is the only thing that knows this number, so it says it.
    /// A caller must not derive it from [`Self::retries`]: with a hedge, one
    /// plus the winner's re-sends is no longer what the day was billed for.
    pub requests: u32,
    /// Present only when a second request actually left.
    pub hedge: Option<HedgeRan>,
}

/// A hedge that fired: when its second request left, whether that copy won,
/// and what the losing copy's own latency turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HedgeRan {
    /// How long after the first request the second one was planned to leave,
    /// which is also when it did.
    pub delay: Duration,
    /// Whether the second copy is the one that answered.
    pub won: bool,
    /// The loser's own latency, when it had already answered by the time the
    /// winner was read; `None` when it was dropped still waiting, which is
    /// the ordinary case — nothing waits on a loser.
    ///
    /// Every published hedge rests on the two copies being independent draws,
    /// and the same literature warns they are not when one back-end is slow
    /// for both. Nobody measures it, because nobody writes the loser down.
    /// This is that column: winner and loser latencies side by side, so the
    /// correlation can be read off a real ledger instead of assumed.
    pub loser_ms: Option<u64>,
}

/// One attempt sequence: an outcome, its own re-sends, and its own latency —
/// measured from its own first byte, not the call's, because a hedge's two
/// copies are only comparable that way.
struct Attempted {
    outcome: Result<SystemOneResponse, SystemOneFailure>,
    retries: u32,
    /// The code a managed server named its 503 or 502 with, when that refusal
    /// was the outcome ([`refusal_read`], t-55423), and the provider's refusal
    /// beside a 502's (t-58193).
    server_error_code: Option<&'static str>,
    server_refusal: Option<&'static str>,
    /// The wait the refusal that ended the sequence named (t-58193).
    retry_after: Option<Duration>,
    elapsed: Duration,
}

/// A latency as the whole milliseconds a ledger column holds.
fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// The one socket every System One request zo makes goes through: a client of
/// its own rather than the providers' shared pool, since the origin is Jev's
/// alone and when its client is kept or let go is Jev's rule (`jev_socket`),
/// not a chat stream's. Built with the shared pool's tuning; a client that
/// cannot be built is `transport`, and the next request tries again.
static SOCKET: Socket<reqwest::Client> = Socket::new(built);
static LOCAL_SOCKET: Socket<reqwest::Client> = Socket::new(local_built);

fn built() -> Option<reqwest::Client> {
    crate::providers::tuned_http_builder().redirect(reqwest::redirect::Policy::none()).build().ok()
}

fn local_built() -> Option<reqwest::Client> {
    crate::providers::tuned_http_builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().ok()
}

/// A System One client bound to one origin and one key.
#[derive(Clone)]
pub struct SystemOneClient {
    /// The process's one System One socket ([`SOCKET`]); a test points a
    /// client at a socket of its own.
    socket: &'static Socket<reqwest::Client>,
    endpoint: String,
    api_key: String,
    provider: Provider,
    expected_model: Option<String>,
}

impl std::fmt::Debug for SystemOneClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SystemOneClient")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

/// Where and with which key this environment says to call System One, read
/// from the environment alone: knowing whether a call could be made builds no
/// client, and an unkeyed environment never gets one.
#[derive(Clone, PartialEq, Eq)]
pub struct SystemOneConfig {
    base_url: String,
    api_key: String,
    key_source: Option<crate::providers::KeySource>,
    provider: Provider,
}

impl std::fmt::Debug for SystemOneConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SystemOneConfig")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl SystemOneConfig {
    /// The key from [`SYSTEMONE_API_KEY_ENV`], and the origin from
    /// [`SYSTEMONE_BASE_URL_ENV`] when set.
    ///
    /// Three rungs answer for the key, in this order
    /// (`providers::read_env_key`, whose enum names them — a code span, not a
    /// link: rustdoc will not link a public page to a private item):
    ///
    /// | # | source | the zo it answers for |
    /// |---|---|---|
    /// | ① | the process environment | a shell, a harness or a CI leg that exported `TYPESAFE_API_KEY` |
    /// | ② | this process's adopted table | one the window launched, keys handed over under a prefix of ours |
    /// | ③ | the window's own keychain item | one the window did NOT launch — typed into a pane, or run from a terminal |
    ///
    /// The third rung is why a zo outside the window answers at all. This key
    /// is a SERVICE key: its name is the vendor's, no prefix of ours marks it,
    /// and no launch hands it over — so before that road every judgment a
    /// terminal zo made was `no_key`. `zo decision-shadow check` walks this
    /// ladder once and prints which rung answered.
    ///
    /// # Errors
    /// [`SystemOneFailure::NoKey`] when no rung has one.
    pub fn from_env() -> Result<Self, SystemOneFailure> {
        Self::from_env_for(None)
    }

    pub fn from_env_for(expected: Option<&str>) -> Result<Self, SystemOneFailure> {
        let settings_path = core_types::paths::default_config_home().join("settings.json");
        let provider = Provider::read(&settings_path).map_err(|_| SystemOneFailure::Configuration)?;
        Self::from_provider(provider, expected, Some(&settings_path))
    }

    #[cfg(test)]
    fn from_root(root: &serde_json::Value) -> Result<Self, SystemOneFailure> {
        let provider = Provider::from_root(root).map_err(|_| SystemOneFailure::Configuration)?;
        Self::from_provider(provider, None, None)
    }

    fn from_provider(mut provider: Provider, expected: Option<&str>, settings_path: Option<&std::path::Path>) -> Result<Self, SystemOneFailure> {
        if expected.is_some_and(|identity| identity != provider.identity()) {
            return Err(SystemOneFailure::Configuration);
        }
        let credential = if provider.requires_auth {
            let credential = if provider.connection.is_some() {
                crate::connection_keys::judgment_credential(settings_path.ok_or(SystemOneFailure::Configuration)?, &provider)
                    .map_err(|error| match error { crate::ApiError::ConnectionRestartRequired => SystemOneFailure::RestartRequired, _ => SystemOneFailure::Configuration })?
            } else {
                crate::providers::read_env_key(&provider.key_env()).ok().flatten()
            };
            Some(credential.ok_or(SystemOneFailure::NoKey)?)
        } else {
            None
        };
        if provider.kind == ProviderKind::Jev {
            provider.base_url = std::env::var(SYSTEMONE_BASE_URL_ENV)
                .ok()
                .map(|url| url.trim().to_string())
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| SYSTEMONE_BASE_URL.to_string());
        }
        let (api_key, key_source) = credential.map_or((String::new(), None), |(key, source)| (key, Some(source)));
        Ok(Self { base_url: provider.base_url.clone(), api_key, key_source, provider })
    }

    #[cfg(test)]
    pub(crate) fn test_key_matches(&self, expected: &str) -> bool { self.api_key == expected }

    /// Which rung of that ladder this configuration's key came from.
    #[must_use]
    pub const fn key_source(&self) -> Option<crate::providers::KeySource> {
        self.key_source
    }

    /// The client this configuration names.
    #[must_use]
    pub fn into_client(self) -> SystemOneClient {
        let expected_model = Some(self.provider.identity());
        SystemOneClient {
            socket: if self.provider.kind == ProviderKind::Local { &LOCAL_SOCKET } else { &SOCKET },
            endpoint: self.provider.request_url(),
            api_key: self.api_key,
            provider: self.provider,
            expected_model,
        }
    }
}

impl SystemOneClient {
    /// A client for `base_url` speaking with `api_key`, on the process's one
    /// System One socket.
    #[must_use]
    pub fn new(base_url: &str, api_key: impl Into<String>) -> Self {
        let mut provider = Provider::jev(SYSTEMONE_MODEL);
        provider.base_url = base_url.trim_end_matches('/').to_string();
        Self {
            socket: &SOCKET,
            endpoint: format!("{}{SYSTEMONE_PATH}", base_url.trim_end_matches('/')),
            api_key: api_key.into(),
            provider,
            expected_model: None,
        }
    }

    /// The route fingerprint of the provider this client calls.
    #[must_use]
    pub fn route_fingerprint(&self) -> String {
        self.provider.route_fingerprint()
    }

    /// Whether this client talks to a local provider.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.provider.kind == ProviderKind::Local
    }

    /// This client, riding `socket` rather than the process's: how a test
    /// watches which connection its own requests ride without another test's
    /// requests moving the socket under it.
    #[cfg(test)]
    #[must_use]
    fn on(mut self, socket: &'static Socket<reqwest::Client>) -> Self {
        self.socket = socket;
        self
    }

    /// Send a request body the door cleared, re-sending only after a 429 or
    /// 529, never past `deadline`; with `hedge`, send a second copy of the
    /// same bytes once that long has passed with no answer, and use whichever
    /// answer comes first.
    ///
    /// The deadline bounds the whole call — every attempt and every wait. A
    /// backoff that would end past it is not taken: the call ends on the
    /// failure that asked for it, which is the truer account than a timeout
    /// nobody waited for. A retry re-sends these same bytes, and no sooner
    /// than a refusal's `Retry-After` asked: a server that names its wait is
    /// left alone that long, and a wait past the deadline ends the call on
    /// it at once, kept as its `retry_after` (t-58193).
    ///
    /// A hedge is not a retry, and the two are kept apart here because they
    /// answer different questions. A retry waits for a failure and asks again
    /// because the first answer said to; a hedge waits for nothing and asks
    /// again because no answer came, which on this wire is its own condition
    /// — the slowest routing judgment this machine has recorded, 6,798 ms,
    /// carried the smallest body of them all. So each copy is a whole attempt
    /// sequence, retries included, and `hedge` adds at most one such copy —
    /// the rule's own `MAX_ATTEMPTS` is two, and there is no third.
    ///
    /// `None` is the road as it was: one attempt sequence, awaited.
    ///
    /// The loser is dropped where it stands. `reqwest` cancels a request its
    /// future is dropped on, so the wire is released and only what the server
    /// already did is billed — and nothing waits for it, which is the point.
    ///
    /// What finishes first is the call's, a failure included. The two copies
    /// are the same bytes to the same endpoint, so a refusal of one is a
    /// refusal of both, and where it is not — a connection that breaks under
    /// one copy alone — the failure is the answer a single request would have
    /// given anyway. A hedge is never worse than asking once.
    pub async fn decide_body(
        &self,
        body: Vec<u8>,
        deadline: Duration,
        hedge: Option<Duration>,
    ) -> SystemOneCall {
        self.decide_body_with_retries(body, deadline, hedge, SYSTEMONE_MAX_RETRIES).await
    }

    /// The research harness reserves exactly one wire attempt before sending.
    /// A 429 or 529 is returned to it without an unreserved resend.
    pub async fn decide_body_once(&self, body: Vec<u8>, deadline: Duration) -> SystemOneCall {
        self.decide_body_with_retries(body, deadline, None, 0).await
    }

    async fn decide_body_with_retries(
        &self,
        body: Vec<u8>,
        deadline: Duration,
        hedge: Option<Duration>,
        max_retries: u32,
    ) -> SystemOneCall {
        let opened = Instant::now();
        let refused = |failure| SystemOneCall {
            decision_rubric: None,
            outcome: Err(failure),
            retries: 0,
            server_error_code: None,
            server_refusal: None,
            retry_after: None,
            elapsed: opened.elapsed(),
            requests: 0,
            hedge: None,
        };
        if body.len() > MAX_RESPONSE_BYTES {
            return refused(SystemOneFailure::ResponseTooLarge);
        }
        if let Some(expected) = self.expected_model.as_ref().filter(|_| self.provider.kind == ProviderKind::Jev) {
            let matches = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|body| body.get("model").and_then(serde_json::Value::as_str).map(str::to_string))
                .is_some_and(|model| model == *expected);
            if !matches {
                return refused(SystemOneFailure::Configuration);
            }
        }
        let prepared = match self.provider.prepare(body) {
            Ok(prepared) => prepared,
            Err(judgment_provider::Refusal::TooManyOptions) => {
                return refused(SystemOneFailure::TooManyOptions);
            }
            Err(judgment_provider::Refusal::TooLarge) => {
                return refused(SystemOneFailure::ResponseTooLarge);
            }
            Err(judgment_provider::Refusal::SettingsChanged) => {
                return refused(SystemOneFailure::SettingsChanged);
            }
            Err(judgment_provider::Refusal::DeadlineBudget) => {
                return refused(SystemOneFailure::DeadlineBudget);
            }
            Err(_) => return refused(SystemOneFailure::Configuration),
        };
        // Shared, because a loser is dropped without being read: a copy that
        // is thrown away has still spent what it sent, and the count of what
        // left has to say so.
        let requests = AtomicU32::new(0);
        let done = |run: Attempted, ran: Option<HedgeRan>| SystemOneCall {
            decision_rubric: None,
            outcome: run.outcome,
            retries: run.retries,
            server_error_code: run.server_error_code,
            server_refusal: run.server_refusal,
            retry_after: run.retry_after,
            elapsed: opened.elapsed(),
            requests: requests.load(Ordering::Relaxed),
            hedge: ran,
        };
        let first = self.attempts(&prepared, deadline, opened, &requests, max_retries);
        tokio::pin!(first);
        let hedge = if self.provider.kind == ProviderKind::Local { None } else { hedge };
        let Some(delay) = hedge else {
            return done(first.await, None);
        };
        // An answer before the hedge's moment is one request, exactly as if
        // no hedge had been planned. Biased so that an answer already in hand
        // beats the delay it arrived on: at a tie, no second request leaves.
        if let Some(run) = tokio::select! {
            biased;
            run = first.as_mut() => Some(run),
            () = tokio::time::sleep(delay) => None,
        } {
            return done(run, None);
        }
        let second = self.attempts(&prepared, deadline, opened, &requests, max_retries);
        tokio::pin!(second);
        // Whichever answers first is the call's answer. The loser is then
        // read once without waiting: already finished, its latency is worth a
        // column; still in flight, it is dropped here.
        //
        // Biased towards the copy that left first, so that two answers ready
        // in the same breath name a winner the same way every time.
        let (run, loser, won) = tokio::select! {
            biased;
            run = first.as_mut() => (run, second.as_mut().now_or_never(), false),
            run = second.as_mut() => (run, first.as_mut().now_or_never(), true),
        };
        let ran = HedgeRan {
            delay,
            won,
            loser_ms: loser.map(|loser| millis(loser.elapsed)),
        };
        done(run, Some(ran))
    }

    /// One attempt sequence: send `body`, re-send it after a 429 or 529, and
    /// stop at `deadline` measured from `opened` — the whole call's origin, so
    /// a second copy of a judgment is bounded by the same wall as the first
    /// rather than given a fresh one.
    ///
    /// Every request that leaves is counted in `requests` before it is sent,
    /// so the number holds even for a sequence nobody ever reads.
    async fn attempts(
        &self,
        prepared: &Prepared,
        deadline: Duration,
        opened: Instant,
        requests: &AtomicU32,
        max_retries: u32,
    ) -> Attempted {
        let began = Instant::now();
        let finish = |outcome, retries, read: RefusalRead| Attempted {
            outcome,
            retries,
            server_error_code: read.code,
            server_refusal: read.refusal,
            retry_after: None,
            elapsed: began.elapsed(),
        };
        let mut retries = 0;
        loop {
            let Some(remaining) = deadline.checked_sub(opened.elapsed()) else {
                return finish(Err(SystemOneFailure::Timeout), retries, RefusalRead::default());
            };
            let Some(lent) = self.socket.lend() else {
                return finish(Err(SystemOneFailure::Transport), retries, RefusalRead::default());
            };
            requests.fetch_add(1, Ordering::Relaxed);
            let mut refused = None;
            let mut wait = None;
            let asked = self.send_once(&lent.client, prepared, opened + deadline, &mut refused, &mut wait);
            let sent = tokio::time::timeout(remaining, asked).await;
            let failure = match sent {
                Ok(Ok(response)) => return finish(Ok(response), retries, RefusalRead::default()),
                Ok(Err(failure)) => failure,
                Err(_) => SystemOneFailure::Timeout,
            };
            // Over HTTP/2 the pool would hand the connection that went quiet
            // to every request behind this one; the next opens its own.
            if failure.unanswered() {
                self.socket.unanswered(&lent);
            }
            let backoff = SYSTEMONE_RETRY_BASE_DELAY.saturating_mul(2u32.saturating_pow(retries));
            // A server that named how long to leave it alone is asked again
            // no sooner (t-58193).
            let pause = wait.map_or(backoff, |wait| wait.max(backoff));
            if !failure.retryable()
                || retries >= max_retries
                || opened.elapsed().saturating_add(pause) >= deadline
            {
                // Read past the deadline's wrap above, so a slow body leaves a
                // server's refusal its status and never makes it a timeout.
                let read = match refused {
                    Some(answer) => refusal_read(answer, opened + deadline).await,
                    None => RefusalRead::default(),
                };
                return Attempted { retry_after: wait, ..finish(Err(failure), retries, read) };
            }
            tokio::time::sleep(pause).await;
            retries += 1;
        }
    }

    async fn send_once(
        &self,
        http: &reqwest::Client,
        prepared: &Prepared,
        deadline: Instant,
        refused: &mut Option<reqwest::Response>,
        wait: &mut Option<Duration>,
    ) -> Result<SystemOneResponse, SystemOneFailure> {
        let mut request = http
            .post(&self.endpoint)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(prepared.body.clone());
        if self.provider.kind == ProviderKind::Local {
            let remaining_ms = deadline.saturating_duration_since(Instant::now()).as_millis().max(1);
            request = request.header(judgment_provider::DEADLINE_HEADER, remaining_ms.to_string());
        }
        let request = if let Some(connection) = &self.provider.connection {
            if !connection.headers.keys().any(|name| name.eq_ignore_ascii_case("User-Agent")) {
                if let Some(agent) = connection.user_agent.as_deref().or_else(|| connection.client_fingerprint.as_deref()
                    .and_then(crate::providers::openai_compat::client_fingerprint_user_agent)) {
                    request = request.header("User-Agent", agent);
                }
            }
            for (name, value) in &connection.headers {
                request = request.header(name, value);
            }
            if self.provider.requires_auth {
                let (header, value) = self.provider.auth_header_for(&self.api_key);
                request = request.header(header, value);
            }
            request
        } else if self.provider.requires_auth {
            let (header, value) = self.provider.auth_header_for(&self.api_key);
            request.header(header, value)
        } else {
            request
        };
        let mut response = request
            .send()
            .await
            .map_err(|_| SystemOneFailure::Transport)?;
        let status = response.status();
        if !status.is_success() {
            // A server that asks to be left alone says for how long (t-58193).
            let waits = status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                || status.as_u16() == OVERLOADED_STATUS;
            if waits { *wait = retry_after(&response); }
            // A managed server says in the body why it refused; the caller reads
            // it once the outcome stands, past this request's deadline (t-55423).
            let named = status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                || status == reqwest::StatusCode::BAD_GATEWAY;
            if named { *refused = Some(response); }
            return Err(SystemOneFailure::from_status(status.as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| SystemOneFailure::Transport)? {
            if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
                return Err(SystemOneFailure::ResponseTooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        let decoded = self.provider.decode(prepared, bytes).map_err(|reason| match reason {
            judgment_provider::Refusal::TooLarge => SystemOneFailure::ResponseTooLarge,
            judgment_provider::Refusal::Truncated => SystemOneFailure::ContextTruncated,
            judgment_provider::Refusal::NoTokenProbabilities => SystemOneFailure::NoTokenProbabilities,
            judgment_provider::Refusal::DeadlineBudget => SystemOneFailure::DeadlineBudget,
            _ => SystemOneFailure::Schema,
        })?;
        serde_json::from_str(&decoded).map_err(|_| SystemOneFailure::Schema)
    }
}

#[cfg(test)]
mod tests {
    mod openai_json {
        use super::*;

        fn configured(base: &str) -> SystemOneConfig {
            let candidate = SystemOneConfig::from_root(&serde_json::json!({"smart":{"judgmentProvider":{
                "kind":"local","protocol":"openai_json","baseUrl":base,
                "model":"acme/decision","requiresAuth":false
            }}}));
            assert!(candidate.is_ok(), "structured provider was refused: {candidate:?}");
            candidate.expect("asserted candidate")
        }

        fn request(config: &SystemOneConfig) -> Vec<u8> {
            serde_json::json!({"model":config.provider.identity(),"state":"Ready",
                "questions":{"ready":{"type":"noul","instructions":"Is it ready?"}}}).to_string().into_bytes()
        }

        fn response() -> String {
            serde_json::json!({"model":"acme/decision","choices":[{"index":0,"finish_reason":"stop",
                "message":{"role":"assistant","content":"{\"answers\":{\"ready\":{\"type\":\"noul\",\"noul\":0.95}}}"}}],
                "usage":{"prompt_tokens":10,"completion_tokens":8}}).to_string()
        }

        #[tokio::test]
        async fn structured_decisions_use_the_same_cli_client_without_a_cloud_key() {
            let mock = MockSystemOne::serving(vec![Reply::now(200, response())]).await;
            let config = configured(&mock.base_url);
            let body = request(&config);
            assert_eq!(config.key_source(), None);
            let call = config.into_client().decide_body_once(body, UNHURRIED).await;
            assert!(call.outcome.is_ok(), "{:?}", call.outcome);
            assert_eq!(call.requests, 1);
            let seen = mock.seen();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].head.starts_with("POST /v1/chat/completions "));
            assert!(!seen[0].head.to_ascii_lowercase().contains("authorization:"));
            let sent: serde_json::Value = serde_json::from_str(&seen[0].body).expect("JSON");
            assert_eq!(sent["response_format"]["type"], "json_schema");
        }

        #[tokio::test]
        async fn a_schema_unsupported_server_is_not_retried_as_free_text() {
            let mock = MockSystemOne::serving(vec![Reply::now(400, "{\"error\":\"unsupported response_format\"}")]).await;
            let config = configured(&mock.base_url);
            let body = request(&config);
            let call = config.into_client().decide_body_once(body, UNHURRIED).await;
            assert!(call.outcome.is_err());
            assert_eq!(call.requests, 1);
            assert_eq!(mock.seen().len(), 1);
        }

        #[tokio::test]
        async fn structured_json_that_is_not_a_decision_remains_a_schema_refusal() {
            let mock = MockSystemOne::serving(vec![Reply::now(200, "{\"choices\":[]}")]).await;
            let config = configured(&mock.base_url);
            let body = request(&config);
            let call = config.into_client().decide_body_once(body, UNHURRIED).await;
            assert_eq!(call.outcome, Err(SystemOneFailure::Schema));
            assert_eq!(call.requests, 1);
        }
    }
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    #[tokio::test]
    async fn a_local_decision_model_is_called_without_a_cloud_key() {
        let answer = serde_json::json!({
            "model":"fixture-decider",
            "answers":{"ready":{"type":"noul","noul":0.99}},
            "usage":{"input_tokens":10,"output_tokens":0}
        }).to_string();
        let mock = MockSystemOne::serving(vec![Reply::now(200, answer)]).await;
        let root = serde_json::json!({"smart":{"judgmentProvider":{
            "kind":"local","protocol":"system_one","baseUrl":mock.base_url,
            "model":"fixture-decider","requiresAuth":false
        }}});
        let config = SystemOneConfig::from_root(&root).expect("anonymous local provider");
        assert_eq!(config.key_source(), None);
        let model = config.provider.identity();
        let client = config.into_client();
        let body = serde_json::json!({
            "model":model,"state":"The page is ready.",
            "questions":{"ready":{"type":"noul","instructions":"Is the page ready?"}}
        }).to_string().into_bytes();
        let call = client.decide_body_once(body, UNHURRIED).await;
        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        assert_eq!(call.requests, 1);
        let seen = mock.seen();
        assert_eq!(seen.len(), 1);
        assert!(!seen[0].head.to_ascii_lowercase().contains("authorization:"));
        let sent: serde_json::Value = serde_json::from_str(&seen[0].body).expect("native request");
        assert_eq!(sent["model"], "fixture-decider");
        assert!(sent.get("messages").is_none());
    }

    #[tokio::test]
    async fn a_stale_cloud_client_cannot_send_a_new_local_goal_to_jev() {
        let mock = MockSystemOne::serving(vec![Reply::now(200, contract_answer())]).await;
        let mut client = SystemOneClient::new(&mock.base_url, "test-key");
        client.expected_model = Some(SYSTEMONE_MODEL.to_string());
        let provider = Provider {
            kind: ProviderKind::Local,
            protocol: judgment_provider::Protocol::SystemOne,
            base_url: mock.base_url.clone(),
            model: "fixture-decider".to_string(),
            requires_auth: false,
            connection: None,
        };
        let body = serde_json::json!({
            "model":provider.identity(),"state":"The page is ready.",
            "questions":{"ready":{"type":"noul","instructions":"Is it ready?"}}
        }).to_string().into_bytes();
        let call = client.decide_body_once(body, UNHURRIED).await;
        assert_eq!(call.outcome, Err(SystemOneFailure::Configuration));
        assert_eq!(call.requests, 0);
        assert!(mock.seen().is_empty());
    }

    #[test]
    fn a_local_profile_cannot_silently_become_a_remote_request() {
        let root = serde_json::json!({"smart":{"judgmentProvider":{
            "kind":"local","protocol":"system_one","baseUrl":"https://example.com",
            "model":"fixture-decider","requiresAuth":false
        }}});
        assert_eq!(SystemOneConfig::from_root(&root), Err(SystemOneFailure::Configuration));
    }

    #[test]
    fn a_provider_mismatch_is_refused_before_any_credentials_are_read() {
        assert_eq!(SystemOneConfig::from_provider(Provider::jev(SYSTEMONE_MODEL), Some("another-provider"), None),
            Err(SystemOneFailure::Configuration));
    }

    #[tokio::test]
    async fn a_local_inference_is_not_duplicated_by_a_network_hedge() {
        let response = serde_json::json!({"model":"fixture-decider",
            "answers":{"ready":{"type":"noul","noul":0.99}},
            "usage":{"input_tokens":10,"output_tokens":0}}).to_string();
        let answer = Reply { delay: Duration::from_millis(80), ..Reply::now(200, response) };
        let mock = MockSystemOne::serving(vec![answer]).await;
        let config = SystemOneConfig::from_root(&serde_json::json!({"smart":{"judgmentProvider":{
            "kind":"local","protocol":"system_one","baseUrl":mock.base_url,
            "model":"fixture-decider","requiresAuth":false
        }}})).expect("local provider");
        let body = serde_json::json!({"model":config.provider.identity(),"state":"Ready",
            "questions":{"ready":{"type":"noul","instructions":"Is the page ready?"}}}).to_string().into_bytes();
        let call = config.into_client().decide_body(body, UNHURRIED, Some(Duration::from_millis(1))).await;
        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        assert_eq!(call.requests, 1);
        assert_eq!(call.hedge, None);
        assert_eq!(mock.seen().len(), 1);
    }

    /// A deadline far past any scripted delay, for the cases that are not
    /// about time.
    const UNHURRIED: Duration = Duration::from_secs(10);

    /// One scripted reply: a status, a body, how long to wait first, and the
    /// `Retry-After` its head names, if any.
    #[derive(Clone)]
    struct Reply {
        status: u16,
        body: String,
        delay: Duration,
        wait: Option<&'static str>,
    }

    impl Reply {
        fn now(status: u16, body: impl Into<String>) -> Self {
            Self { status, body: body.into(), delay: Duration::ZERO, wait: None }
        }

        /// This reply, its head naming `wait` as its `Retry-After`.
        fn waiting(self, wait: &'static str) -> Self {
            Self { wait: Some(wait), ..self }
        }
    }

    /// What the mock saw of one request.
    #[derive(Debug, Clone)]
    struct Seen {
        head: String,
        body: String,
    }

    /// An HTTP/1.1 endpoint that speaks the documented contract: the n-th
    /// connection gets the n-th scripted reply (the last one repeats), and
    /// every request is recorded — the count is how a test proves "no
    /// request" and "exactly one retry".
    struct MockSystemOne {
        base_url: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl MockSystemOne {
        async fn serving(script: Vec<Reply>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the mock");
            let base_url = format!("http://{}", listener.local_addr().expect("mock address"));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let recorder = Arc::clone(&seen);
            tokio::spawn(async move {
                let mut served = 0usize;
                while let Ok((stream, _)) = listener.accept().await {
                    let reply = script
                        .get(served)
                        .or_else(|| script.last())
                        .cloned()
                        .expect("a scripted reply");
                    served += 1;
                    tokio::spawn(answer(stream, reply, Arc::clone(&recorder)));
                }
            });
            Self { base_url, seen }
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().map(|seen| seen.clone()).unwrap_or_default()
        }
    }

    async fn answer(mut stream: TcpStream, reply: Reply, recorder: Arc<Mutex<Vec<Seen>>>) {
        let Some(seen) = heard(&mut stream).await else { return };
        if let Ok(mut record) = recorder.lock() {
            record.push(seen);
        }
        tokio::time::sleep(reply.delay).await;
        let wait = reply.wait.map(|wait| format!("retry-after: {wait}\r\n")).unwrap_or_default();
        let response = format!(
            "HTTP/1.1 {} Scripted\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             {wait}connection: close\r\n\r\n{}",
            reply.status,
            reply.body.len(),
            reply.body
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    /// One whole request off `stream`: its head, then as many body bytes as
    /// its `content-length` names. `None` when the client left before its
    /// head was whole.
    async fn heard(stream: &mut TcpStream) -> Option<Seen> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            let read = stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        while buffer.len() < head_end + length {
            let read = stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        let body = String::from_utf8_lossy(&buffer[head_end..]).to_string();
        Some(Seen { head, body })
    }

    fn questions() -> BTreeMap<String, SystemOneQuestion> {
        BTreeMap::from([(
            "risk".to_string(),
            SystemOneQuestion::choice(
                "blast radius of a wrong edit",
                [("low", None), ("high", Some("credentials, deletion, security"))],
            ),
        )])
    }

    /// A success exactly as the contract documents one.
    fn contract_answer() -> String {
        serde_json::json!({
            "model": "jev-latest",
            "answers": {
                "risk": {
                    "type": "choice",
                    "choice": "high",
                    "probabilities": { "low": 0.2, "high": 0.8 },
                    "confidence": 0.61,
                },
            },
            "usage": { "input_tokens": 212, "output_tokens": 0 },
        })
        .to_string()
    }

    async fn ask(mock: &MockSystemOne, deadline: Duration) -> SystemOneCall {
        asking(mock, deadline, None).await
    }

    /// One call to `mock`, hedged as `hedge` says.
    async fn asking(mock: &MockSystemOne, deadline: Duration, hedge: Option<Duration>) -> SystemOneCall {
        let questions = questions();
        let request = SystemOneRequest {
            state: "rotate the deploy credentials",
            model: SYSTEMONE_MODEL,
            questions: &questions,
        };
        SystemOneClient::new(&mock.base_url, "test-key")
            .decide_body(body_of(&request), deadline, hedge)
            .await
    }

    /// A reply `delay` from now.
    fn slow(delay: Duration) -> Reply {
        Reply { status: 200, body: contract_answer(), delay, wait: None }
    }

    /// A typed request as the bytes the door would hand the wire.
    fn body_of<S: Serialize + ?Sized>(request: &SystemOneRequest<'_, S>) -> Vec<u8> {
        serde_json::to_vec(request).expect("a request serializes")
    }

    #[tokio::test]
    async fn a_documented_success_is_one_request_with_the_contracts_body_and_bearer() {
        let mock = MockSystemOne::serving(vec![Reply::now(200, contract_answer())]).await;
        let call = ask(&mock, UNHURRIED).await;

        let response = call.outcome.expect("the documented success parses");
        assert_eq!(call.retries, 0);
        assert_eq!(call.requests, 1, "one call, one request — the client says so itself");
        assert_eq!(call.hedge, None, "an unhedged call has nothing to say about a second copy");
        assert_eq!(response.model, "jev-latest");
        assert_eq!(response.usage, SystemOneUsage { input_tokens: 212, output_tokens: 0 });
        let risk = response.choice_answer("risk").expect("answered").expect("choice-shaped");
        assert_eq!(risk.kind, SystemOneQuestionKind::Choice);
        assert_eq!(risk.choice, "high");
        assert_eq!(risk.probabilities.get("high"), Some(&0.8));
        assert!(response.choice_answer("intent").is_none());

        let seen = mock.seen();
        assert_eq!(seen.len(), 1, "one call, one request");
        let head = seen[0].head.to_ascii_lowercase();
        assert!(head.starts_with(&format!("post {SYSTEMONE_PATH} http/1.1")), "{head}");
        assert!(head.contains("authorization: bearer test-key"), "{head}");
        assert!(head.contains("content-type: application/json"), "{head}");
        let body: serde_json::Value = serde_json::from_str(&seen[0].body).expect("a JSON body");
        assert_eq!(body["state"], "rotate the deploy credentials");
        assert_eq!(body["model"], SYSTEMONE_MODEL);
        assert_eq!(body["questions"]["risk"]["type"], "choice");
        assert_eq!(body["questions"]["risk"]["criteria"]["low"], serde_json::Value::Null);
        assert_eq!(
            body["questions"]["risk"]["criteria"]["high"],
            "credentials, deletion, security"
        );
    }

    #[test]
    fn a_score_question_writes_its_levels_as_the_array_that_numbers_them() {
        let questions = BTreeMap::from([(
            "relevance".to_string(),
            SystemOneQuestion::score(
                "How much does `notes[0]` help with `request`?",
                ["nothing to do with it", "same background only", "answers it"],
            ),
        )]);

        let body = serde_json::to_value(SystemOneRequest {
            state: "a recalled note",
            model: SYSTEMONE_MODEL,
            questions: &questions,
        })
        .expect("a serialisable request");

        assert_eq!(body["questions"]["relevance"]["type"], "score");
        assert_eq!(
            body["questions"]["relevance"]["criteria"],
            serde_json::json!(["nothing to do with it", "same background only", "answers it"]),
            "a level's number is its place in the array, so the order IS the question"
        );
    }

    /// A contrastive choice writes each option as an object — what it covers,
    /// what belongs to another option, examples — under the same three keys
    /// on every option, the shape the vendor's guide gives for options that
    /// are easily confused (how-to-build, "define contrastive Choice
    /// criteria"). Its answer is an ordinary choice answer.
    #[test]
    fn a_contrastive_choice_writes_what_each_option_covers_is_not_for_and_shows() {
        let questions = BTreeMap::from([(
            "intent".to_string(),
            SystemOneQuestion::contrastive_choice(
                "What does `task` mainly ask the agent to produce or do?",
                [
                    ("debugging", "Finding and fixing a failure.", "A new feature.", &["Fix the flaky test"][..]),
                    ("other", "Anything else.", "Anything the others describe.", &["Thanks"][..]),
                ],
            ),
        )]);

        let body = serde_json::to_value(SystemOneRequest {
            state: "a task",
            model: SYSTEMONE_MODEL,
            questions: &questions,
        })
        .expect("a serialisable request");

        assert_eq!(body["questions"]["intent"]["type"], "choice");
        assert_eq!(
            body["questions"]["intent"]["criteria"],
            serde_json::json!({
                "debugging": {"what": "Finding and fixing a failure.", "not_for": "A new feature.", "examples": ["Fix the flaky test"]},
                "other": {"what": "Anything else.", "not_for": "Anything the others describe.", "examples": ["Thanks"]},
            })
        );
        assert_eq!(
            questions["intent"].criteria.options().collect::<Vec<_>>(),
            vec!["debugging", "other"],
            "a contrastive choice offers its option names like any choice"
        );
    }

    #[test]
    fn a_score_answer_reads_back_its_position_its_legend_and_its_spread() {
        let response: SystemOneResponse = serde_json::from_value(serde_json::json!({
            "model": "jev-1.13.0",
            "answers": {
                "relevance": {
                    "type": "score",
                    "score": 1.3,
                    "confidence": 0.54,
                    "legend": {"0": "nothing", "1": "some", "2": "directly"},
                    "probabilities": {"0": 0.0, "1": 0.7, "2": 0.3}
                }
            },
            "usage": {"input_tokens": 332, "output_tokens": 18}
        }))
        .expect("a response in the contract's shape");

        let answer = response
            .score_answer("relevance")
            .expect("an answer by that name")
            .expect("score-shaped");
        assert_eq!(answer.kind, SystemOneQuestionKind::Score);
        assert!((answer.score - 1.3).abs() < f64::EPSILON);
        assert_eq!(answer.probabilities.get("2"), Some(&0.3));
        assert_eq!(answer.legend["1"], "some");
        assert!(response.score_answer("intent").is_none());
        assert!(
            response.choice_answer("relevance").expect("an answer").is_err(),
            "the two answer shapes are told apart by more than their type token"
        );
    }

    #[tokio::test]
    async fn a_refused_key_or_body_is_final_after_one_request() {
        for (status, failure) in [
            (401, SystemOneFailure::Unauthorized),
            (422, SystemOneFailure::InvalidRequest),
            (503, SystemOneFailure::Http(503)),
        ] {
            let mock = MockSystemOne::serving(vec![
                Reply::now(status, "{\"error\":\"refused\"}"),
                Reply::now(200, contract_answer()),
            ])
            .await;
            let call = ask(&mock, UNHURRIED).await;
            assert_eq!(call.outcome, Err(failure), "{status}");
            assert_eq!(call.retries, 0, "{status}");
            assert_eq!(mock.seen().len(), 1, "{status} is not retried");
        }
        assert_eq!(SystemOneFailure::Http(503).ledger_token(), "http_503");
        assert_eq!(SystemOneFailure::Unauthorized.ledger_token(), "unauthorized");
    }

    /// A managed server refuses with one status for two reasons — busy and
    /// stopped both come back `503` — and says which in its body. The call
    /// keeps the status as its failure and, beside it, the server's code: one
    /// of those two, never the body's own words. Anything else leaves the code
    /// unsaid, the status as it came and no second request — a word outside the
    /// two, a sentence, HTML, a body past [`MAX_REFUSAL_BYTES`], a body that
    /// broke off or is held back — and a request no server answered, a stopped
    /// server's own case, names no server's code. How long a body is waited on
    /// is [`refusal_read`]'s, tried on its own below.
    #[tokio::test]
    async fn a_503_names_whether_the_server_was_busy_or_stopped() {
        // local-judgment's `Error::Busy`, `Error::ServerStopped` and
        // `Error::ServerChanged`, which this crate does not depend on.
        let (busy, stopped, changed) = ("operation_busy", "server_stopped", "server_changed");
        for (said, code) in [
            (serde_json::json!({"error": busy}).to_string(), Some(busy)),
            (serde_json::json!({"error": stopped}).to_string(), Some(stopped)),
            (serde_json::json!({"error": changed}).to_string(), None),
            (serde_json::json!({"error": "Service Unavailable"}).to_string(), None),
            ("<html><body>503 Service Unavailable</body></html>".to_string(), None),
            (serde_json::json!({"error": busy, "pad": "x".repeat(MAX_REFUSAL_BYTES)}).to_string(), None),
        ] {
            let mock = MockSystemOne::serving(vec![Reply::now(503, said.clone())]).await;
            let call = ask(&mock, UNHURRIED).await;
            assert_eq!(call.outcome, Err(SystemOneFailure::Http(503)), "{said}");
            assert_eq!(call.server_error_code, code, "{said}");
            assert_eq!(mock.seen().len(), 1, "{said}: one request, no second");
        }

        let held = MAX_REFUSAL_WAIT * 10;
        for (hold, within) in [(Duration::ZERO, None), (held, Some(held / 2))] {
            let started = Instant::now();
            let call = ask(&refusing_brokenly(busy, hold).await, UNHURRIED).await;
            assert_eq!(
                call.outcome,
                Err(SystemOneFailure::Http(503)),
                "a body held {hold:?} and broken off keeps its status"
            );
            assert_eq!(call.server_error_code, None, "held {hold:?}");
            if let Some(within) = within {
                assert!(started.elapsed() < within, "a refusal's body held {hold:?} is not waited out");
            }
        }

        let gone = TcpListener::bind("127.0.0.1:0")
            .await
            .and_then(|seat| seat.local_addr())
            .expect("a loopback address nobody holds");
        let nobody = MockSystemOne { base_url: format!("http://{gone}"), seen: Arc::default() };
        let call = ask(&nobody, UNHURRIED).await;
        assert_eq!(call.outcome, Err(SystemOneFailure::Transport));
        assert_eq!(call.server_error_code, None, "no server spoke");
    }

    /// A managed server whose runtime answered but whose provider refused the
    /// answer says so with a `502` naming local-judgment's `Error::Protocol`
    /// and the provider's refusal (t-58193) — `provider_context_truncated` is
    /// a request longer than the model reads. The call keeps the status as its
    /// failure and, beside it, the code and the refusal: words from those two
    /// closed lists, never the body's own, and no second request. A `503`'s
    /// words stay the `503`'s.
    #[tokio::test]
    async fn a_502_names_the_providers_refusal_beside_the_servers_code() {
        // local-judgment's `Error::Protocol`, which this crate does not depend on.
        let decode = "native_protocol_failed";
        let truncated = "provider_context_truncated";
        let refused = |refusal: &str| serde_json::json!({"error": decode, "refusal": refusal});
        for (said, words) in [
            (refused(truncated), (Some(decode), Some(truncated))),
            (refused("schema"), (Some(decode), Some("schema"))),
            (refused("the answer ran long"), (Some(decode), None)),
            (serde_json::json!({"error": decode}), (Some(decode), None)),
            (serde_json::json!({"error": "operation_busy", "refusal": truncated}), (None, None)),
            (serde_json::json!({"error": "Bad Gateway"}), (None, None)),
        ] {
            let said = said.to_string();
            let mock = MockSystemOne::serving(vec![Reply::now(502, said.clone())]).await;
            let call = ask(&mock, UNHURRIED).await;
            assert_eq!(call.outcome, Err(SystemOneFailure::Http(502)), "{said}");
            assert_eq!((call.server_error_code, call.server_refusal), words, "{said}");
            assert_eq!(mock.seen().len(), 1, "{said}: one request, no second");
        }
        let said = refused(truncated).to_string();
        let mock = MockSystemOne::serving(vec![Reply::now(503, said)]).await;
        let call = ask(&mock, UNHURRIED).await;
        let words = (call.server_error_code, call.server_refusal);
        assert_eq!(words, (None, None), "a 503 keeps its own words");
    }

    /// A loopback server that answers its one request with a `503` whose body
    /// breaks off: the head promises a refusal naming `code`, half of it is
    /// sent, and the connection is held for `hold` and then dropped.
    async fn refusing_brokenly(code: &str, hold: Duration) -> MockSystemOne {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the server");
        let base_url = format!("http://{}", listener.local_addr().expect("server address"));
        let body = serde_json::json!({"error": code}).to_string();
        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            if heard(&mut stream).await.is_none() {
                return;
            }
            let opening = format!(
                "HTTP/1.1 503 Scripted\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                &body[..body.len() / 2]
            );
            let _ = stream.write_all(opening.as_bytes()).await;
            tokio::time::sleep(hold).await;
        });
        MockSystemOne { base_url, seen: Arc::default() }
    }

    /// A refusal's body is read only while its call's deadline lasts: with
    /// time left the whole of a managed server's refusal is read and its code
    /// named; with the deadline already passed not a byte is read and no code
    /// is named — however promptly the body came.
    #[tokio::test]
    async fn a_refused_body_is_read_only_while_the_deadline_lasts() {
        // local-judgment's `Error::Busy`, which this crate does not depend on.
        let busy = "operation_busy";
        let said = serde_json::json!({"error": busy}).to_string();
        for (left, read) in [
            (Some(UNHURRIED), RefusalRead { code: Some(busy), refusal: None, read: said.len() }),
            (None, RefusalRead::default()),
        ] {
            let mock = MockSystemOne::serving(vec![Reply::now(503, said.clone())]).await;
            let answer = reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("a loopback client")
                .post(&mock.base_url)
                .body("{}")
                .send()
                .await
                .expect("the mock answers");
            assert_eq!(answer.status().as_u16(), 503);
            let deadline = Instant::now() + left.unwrap_or_default();
            assert_eq!(refusal_read(answer, deadline).await, read, "{left:?} left");
        }
    }

    /// A refusal whose head names a wait — a stopped or busy server's `503`,
    /// a rate limit's `429`, the contract's overloaded `529` — is kept as that
    /// wait, and the call sends nothing more before it has passed (t-58193):
    /// a wait past the deadline ends the call at once, and a shorter one is
    /// waited out in the back-off's place. A date, or a wait beside any other
    /// status, names none.
    #[tokio::test]
    async fn a_refusal_that_names_a_wait_is_kept_and_nothing_is_sent_before_it() {
        for status in [503, 429, 529] {
            let mock = MockSystemOne::serving(vec![
                Reply::now(status, "{}").waiting("60"),
                Reply::now(200, contract_answer()),
            ])
            .await;
            let call = ask(&mock, UNHURRIED).await;
            assert_eq!(call.retry_after, Some(Duration::from_secs(60)), "{status}");
            assert_eq!(mock.seen().len(), 1, "{status}: nothing more before the wait passed");
        }
        let mock = MockSystemOne::serving(vec![
            Reply::now(429, "{}").waiting("1"),
            Reply::now(200, contract_answer()),
        ])
        .await;
        let call = ask(&mock, UNHURRIED).await;
        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        assert!(call.elapsed >= Duration::from_secs(1), "the wait was kept: {:?}", call.elapsed);
        assert_eq!(call.retry_after, None, "an answered call was asked for no wait");
        for (status, wait) in [(429, "Fri, 16 Oct 2026 07:28:00 GMT"), (500, "60")] {
            let mock = MockSystemOne::serving(vec![Reply::now(status, "{}").waiting(wait)]).await;
            let call = ask(&mock, UNHURRIED).await;
            assert_eq!(call.retry_after, None, "{status} {wait}");
        }
    }

    #[tokio::test]
    async fn a_rate_limit_is_retried_once_and_then_answers() {
        let mock = MockSystemOne::serving(vec![
            Reply::now(429, "{\"error\":\"rate limited\"}"),
            Reply::now(200, contract_answer()),
        ])
        .await;
        let call = ask(&mock, UNHURRIED).await;
        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        assert_eq!(call.retries, 1);
        assert_eq!(call.requests, 2, "a re-send is a request that left");
        assert_eq!(mock.seen().len(), 2);
        assert!(call.elapsed >= SYSTEMONE_RETRY_BASE_DELAY, "the retry waited: {:?}", call.elapsed);
    }

    #[tokio::test]
    async fn a_reserved_single_attempt_never_retries_and_counts_a_lost_response() {
        for (status, failure) in [(429, SystemOneFailure::RateLimited), (529, SystemOneFailure::Overloaded)] {
            let mock = MockSystemOne::serving(vec![Reply::now(status, "{}"), Reply::now(200, contract_answer())]).await;
            let call = SystemOneClient::new(&mock.base_url, "test-key")
                .decide_body_once(b"{}".to_vec(), UNHURRIED)
                .await;
            assert_eq!(call.outcome, Err(failure));
            assert_eq!((call.requests, call.retries, mock.seen().len()), (1, 0, 1));
        }
        let mock = MockSystemOne::serving(vec![slow(Duration::from_millis(200))]).await;
        let call = SystemOneClient::new(&mock.base_url, "test-key")
            .decide_body_once(b"{}".to_vec(), Duration::from_millis(50))
            .await;
        assert_eq!(call.outcome, Err(SystemOneFailure::Timeout));
        assert_eq!((call.requests, call.retries, mock.seen().len()), (1, 0, 1));
    }

    #[tokio::test]
    async fn an_overload_that_never_clears_spends_every_retry_and_says_so() {
        let mock = MockSystemOne::serving(vec![Reply::now(529, "{\"error\":\"overloaded\"}")]).await;
        let call = ask(&mock, UNHURRIED).await;
        assert_eq!(call.outcome, Err(SystemOneFailure::Overloaded));
        assert_eq!(call.retries, SYSTEMONE_MAX_RETRIES);
        assert_eq!(call.requests, SYSTEMONE_MAX_RETRIES + 1);
        assert_eq!(mock.seen().len(), usize::try_from(SYSTEMONE_MAX_RETRIES).unwrap() + 1);
        // Exponential: base, 2×base, 4×base, … — the sum of every wait.
        let waited: Duration = (0..SYSTEMONE_MAX_RETRIES)
            .map(|retry| SYSTEMONE_RETRY_BASE_DELAY * 2u32.pow(retry))
            .sum();
        assert!(call.elapsed >= waited, "{:?} < {waited:?}", call.elapsed);
    }

    #[tokio::test]
    async fn a_backoff_never_sleeps_past_the_deadline() {
        let mock = MockSystemOne::serving(vec![Reply::now(529, "{}")]).await;
        // Room for the first retry's wait, not the second's.
        let deadline = SYSTEMONE_RETRY_BASE_DELAY * 2;
        let call = ask(&mock, deadline).await;
        assert_eq!(call.outcome, Err(SystemOneFailure::Overloaded));
        assert_eq!(call.retries, 1);
        assert!(call.elapsed < deadline, "{:?}", call.elapsed);
    }

    #[tokio::test]
    async fn an_answer_slower_than_the_deadline_is_a_timeout() {
        let deadline = Duration::from_millis(300);
        let mock = MockSystemOne::serving(vec![slow(deadline * 5)]).await;
        let call = ask(&mock, deadline).await;
        assert_eq!(call.outcome, Err(SystemOneFailure::Timeout));
        assert!(call.elapsed < deadline * 3, "the wall held: {:?}", call.elapsed);
    }

    #[tokio::test]
    async fn broken_json_and_a_violated_shape_are_schema_failures() {
        let violated = serde_json::json!({
            "model": "jev-latest",
            "answers": ["high"],
            "usage": { "input_tokens": 12, "output_tokens": 0 },
        })
        .to_string();
        let no_usage = serde_json::json!({ "model": "jev-latest", "answers": {} }).to_string();
        for body in ["{\"model\": \"jev-latest\", \"answers\": {", violated.as_str(), no_usage.as_str()] {
            let mock = MockSystemOne::serving(vec![Reply::now(200, body)]).await;
            let call = ask(&mock, UNHURRIED).await;
            assert_eq!(call.outcome, Err(SystemOneFailure::Schema), "{body}");
            assert_eq!(mock.seen().len(), 1, "a malformed answer is not retried: {body}");
        }
    }

    #[tokio::test]
    async fn without_a_key_nothing_is_sent() {
        let mock = MockSystemOne::serving(vec![Reply::now(200, contract_answer())]).await;
        // The environment is process-wide: every read and write of it happens
        // under the crate's lock, and the lock is released before any await.
        let (without, empty, with) = {
            let _env = crate::test_env_lock();
            // zo's settings name the provider, and the person's machine may
            // have chosen one that needs no key: read a config home nobody set.
            let unset = tempfile::tempdir().expect("a zo home nobody set");
            let previous_home = std::env::var_os(core_types::paths::ZO_CONFIG_HOME_ENV);
            std::env::set_var(core_types::paths::ZO_CONFIG_HOME_ENV, unset.path());
            let previous_key = std::env::var_os(SYSTEMONE_API_KEY_ENV);
            let previous_base = std::env::var_os(SYSTEMONE_BASE_URL_ENV);
            std::env::remove_var(SYSTEMONE_API_KEY_ENV);
            std::env::set_var(SYSTEMONE_BASE_URL_ENV, &mock.base_url);
            let without = SystemOneConfig::from_env();
            std::env::set_var(SYSTEMONE_API_KEY_ENV, "");
            let empty = SystemOneConfig::from_env();
            std::env::set_var(SYSTEMONE_API_KEY_ENV, "test-key");
            let with = SystemOneConfig::from_env();
            match previous_key {
                Some(value) => std::env::set_var(SYSTEMONE_API_KEY_ENV, value),
                None => std::env::remove_var(SYSTEMONE_API_KEY_ENV),
            }
            match previous_base {
                Some(value) => std::env::set_var(SYSTEMONE_BASE_URL_ENV, value),
                None => std::env::remove_var(SYSTEMONE_BASE_URL_ENV),
            }
            match previous_home {
                Some(value) => std::env::set_var(core_types::paths::ZO_CONFIG_HOME_ENV, value),
                None => std::env::remove_var(core_types::paths::ZO_CONFIG_HOME_ENV),
            }
            (without, empty, with)
        };

        assert_eq!(without.map(|_| ()), Err(SystemOneFailure::NoKey));
        assert_eq!(empty.map(|_| ()), Err(SystemOneFailure::NoKey), "an empty key is no key");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(mock.seen().len(), 0, "no key, no request");

        // The override moves the address, and only the address.
        let config = with.expect("a key is configured");
        assert!(!format!("{config:?}").contains("test-key"), "the key never prints");
        let client = config.into_client();
        let questions = questions();
        let request = SystemOneRequest { state: "x", model: SYSTEMONE_MODEL, questions: &questions };
        assert!(client.decide_body(body_of(&request), UNHURRIED, None).await.outcome.is_ok());
        assert_eq!(mock.seen().len(), 1);
        assert!(!format!("{client:?}").contains("test-key"), "the key never prints");
    }

    /// A hedge planned but never reached is one request, and says so: an
    /// answer inside the delay ends the call before the second copy's moment.
    #[tokio::test]
    async fn an_answer_before_the_hedges_moment_leaves_once() {
        let hedge = Duration::from_millis(400);
        let mock = MockSystemOne::serving(vec![Reply::now(200, contract_answer())]).await;
        let call = asking(&mock, UNHURRIED, Some(hedge)).await;

        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        assert_eq!(call.requests, 1, "the second copy never left");
        assert_eq!(call.hedge, None, "nothing to record about a hedge that did not fire");
        assert_eq!(mock.seen().len(), 1);
        assert!(call.elapsed < hedge, "the answer did not wait for the delay: {:?}", call.elapsed);
    }

    /// The bytes a hedge sends are the first request's, to the letter — the
    /// same body, the same bearer, the same route. A second copy of a judgment
    /// is a second copy, not a second question.
    #[tokio::test]
    async fn a_hedge_sends_the_same_bytes_and_the_first_answer_wins() {
        let mock =
            MockSystemOne::serving(vec![slow(Duration::from_millis(300)), slow(Duration::from_secs(3))])
                .await;
        let call = asking(&mock, UNHURRIED, Some(Duration::from_millis(60))).await;

        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        assert_eq!(call.requests, 2, "the first answer was late, so a second copy left");
        let ran = call.hedge.expect("a hedge fired");
        assert_eq!(ran.delay, Duration::from_millis(60));
        assert!(!ran.won, "the first copy still answered first");
        assert_eq!(ran.loser_ms, None, "a copy still in flight is dropped, not read");

        let seen = mock.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].body, seen[1].body, "the same bytes");
        let heads: Vec<String> = seen.iter().map(|seen| seen.head.to_ascii_lowercase()).collect();
        for head in &heads {
            assert!(head.starts_with(&format!("post {SYSTEMONE_PATH} http/1.1")), "{head}");
            assert!(head.contains("authorization: bearer test-key"), "{head}");
        }
        assert_eq!(call.retries, 0, "a hedge is not a retry");
    }

    /// The second copy wins, and the loser is dropped where it stands: the
    /// call ends on the wall clock long before the first copy's own reply was
    /// due. This is the whole point — 36.4% of this machine's routing
    /// judgments were being thrown away for want of it.
    #[tokio::test]
    async fn a_second_copy_that_wins_does_not_wait_for_the_loser() {
        let unanswerable = Duration::from_secs(5);
        let mock = MockSystemOne::serving(vec![slow(unanswerable), Reply::now(200, contract_answer())])
            .await;
        let hedge = Duration::from_millis(60);
        let call = asking(&mock, UNHURRIED, Some(hedge)).await;

        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        assert_eq!(call.requests, 2);
        let ran = call.hedge.expect("a hedge fired");
        assert!(ran.won, "the second copy answered first");
        assert!(
            call.elapsed < unanswerable / 2,
            "the loser was dropped, not waited for: {:?} of {unanswerable:?}",
            call.elapsed
        );
        assert!(call.elapsed >= hedge, "the second copy did leave at the delay: {:?}", call.elapsed);
    }

    /// The wall bounds both copies, not each of them: a second copy gets what
    /// is left of the deadline, never a fresh one.
    #[tokio::test]
    async fn both_copies_end_at_the_one_deadline() {
        let deadline = Duration::from_millis(400);
        let mock = MockSystemOne::serving(vec![slow(deadline * 10)]).await;
        let call = asking(&mock, deadline, Some(deadline / 4)).await;

        assert_eq!(call.outcome, Err(SystemOneFailure::Timeout));
        assert_eq!(call.requests, 2, "the second copy left and timed out too");
        let ran = call.hedge.expect("a hedge fired");
        assert!(
            call.elapsed < deadline * 2,
            "one wall for the pair, not one each: {:?}",
            call.elapsed
        );
        // Both copies time out at the same instant, so the loser has often
        // finished by the time the winner is read — which is exactly the
        // column's case: a latency, never a wait.
        if let Some(loser_ms) = ran.loser_ms {
            assert!(loser_ms <= millis(deadline * 2), "the loser's own latency: {loser_ms} ms");
        }
    }

    #[test]
    fn every_failure_has_its_own_token() {
        let failures = [
            SystemOneFailure::Unauthorized,
            SystemOneFailure::InvalidRequest,
            SystemOneFailure::RateLimited,
            SystemOneFailure::Overloaded,
            SystemOneFailure::Http(500),
            SystemOneFailure::Transport,
            SystemOneFailure::Timeout,
            SystemOneFailure::Schema,
            SystemOneFailure::NoKey,
            SystemOneFailure::Configuration,
            SystemOneFailure::ResponseTooLarge,
            SystemOneFailure::ContextTruncated,
        ];
        let mut tokens: Vec<&str> = failures.iter().map(|failure| failure.token()).collect();
        tokens.sort_unstable();
        tokens.dedup();
        assert_eq!(tokens.len(), failures.len());
        assert_eq!(SystemOneFailure::from_status(529), SystemOneFailure::Overloaded);
        assert_eq!(SystemOneFailure::from_status(418), SystemOneFailure::Http(418));
        assert!(SystemOneFailure::RateLimited.retryable() && SystemOneFailure::Overloaded.retryable());
        assert!(!SystemOneFailure::Unauthorized.retryable() && !SystemOneFailure::Schema.retryable());
        assert!(SystemOneFailure::Timeout.unanswered() && SystemOneFailure::Transport.unanswered());
        assert!(
            [SystemOneFailure::Http(503), SystemOneFailure::Overloaded, SystemOneFailure::Schema]
                .iter()
                .all(|failure| !failure.unanswered()),
            "a status or a malformed answer is a response"
        );
    }

    /// Which connection a request rides (t-13199): the one the request before
    /// it was answered on, and never one that went quiet under a request
    /// nobody answered.
    ///
    /// The stage keeps its connections open — the mock above closes each one
    /// after its reply, so nothing is ever reused on it — and speaks HTTP/1.1
    /// or HTTP/2, answering on some connections and holding the rest silent:
    /// the connection stays up and nothing comes back on it, which is what a
    /// server that has stopped answering looks like from the client. It
    /// records which connection carried each request, counted from zero in
    /// the order the connections were accepted. HTTP/2 is spoken with prior
    /// knowledge, since a loopback stage has no TLS to negotiate it over; the
    /// pool keeps the connection the same way however it was chosen.
    mod socket {
        use std::hash::{DefaultHasher, Hash, Hasher};
        use std::sync::atomic::AtomicUsize;

        use bytes::Bytes;

        use super::*;

        #[derive(Debug, Clone, Copy)]
        enum Speaks {
            Http1,
            Http2,
        }

        /// The wall a request on a silent connection runs into: many loopback
        /// answers long, and short enough to wait out.
        const QUIET: Duration = Duration::from_millis(300);

        struct Stage {
            base_url: String,
            /// The connection each request arrived on, in the order they arrived.
            rode: Arc<Mutex<Vec<usize>>>,
            /// Connections accepted so far.
            opened: Arc<AtomicUsize>,
        }

        impl Stage {
            /// A stage speaking `speaks` that answers `status` with the
            /// contract's answer on every connection but those `silent` names
            /// by ordinal — which hear their requests and say nothing.
            async fn open(speaks: Speaks, status: u16, silent: impl Fn(usize) -> bool + Send + 'static) -> Self {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the stage");
                let base_url = format!("http://{}", listener.local_addr().expect("stage address"));
                let rode = Arc::new(Mutex::new(Vec::new()));
                let opened = Arc::new(AtomicUsize::new(0));
                let (heard, counted) = (Arc::clone(&rode), Arc::clone(&opened));
                let answer = Bytes::from(contract_answer());
                tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        let ordinal = counted.fetch_add(1, Ordering::SeqCst);
                        let spoken = (!silent(ordinal)).then(|| (status, answer.clone()));
                        let heard = Arc::clone(&heard);
                        match speaks {
                            Speaks::Http1 => tokio::spawn(http1(stream, ordinal, spoken, heard)),
                            Speaks::Http2 => tokio::spawn(http2(stream, ordinal, spoken, heard)),
                        };
                    }
                });
                Self { base_url, rode, opened }
            }

            fn rode(&self) -> Vec<usize> {
                self.rode.lock().map(|rode| rode.clone()).unwrap_or_default()
            }

            fn opened(&self) -> usize {
                self.opened.load(Ordering::SeqCst)
            }
        }

        /// One HTTP/1.1 connection: each whole request recorded, then answered
        /// with the connection kept open for the next — or, on a silent
        /// connection, heard and left without a word until the client goes.
        async fn http1(mut stream: TcpStream, ordinal: usize, spoken: Option<(u16, Bytes)>, heard: Arc<Mutex<Vec<usize>>>) {
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                while let Some(end) = request_end(&raw) {
                    raw.drain(..end);
                    if let Ok(mut heard) = heard.lock() {
                        heard.push(ordinal);
                    }
                    let Some((status, answer)) = &spoken else { continue };
                    let opening = format!(
                        "HTTP/1.1 {status} Scripted\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                        answer.len()
                    );
                    if stream.write_all(opening.as_bytes()).await.is_err() || stream.write_all(answer).await.is_err() {
                        return;
                    }
                }
                match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(read) => raw.extend_from_slice(&chunk[..read]),
                }
            }
        }

        /// Where the first whole request in `raw` ends — its head, then the
        /// body its content-length names — or `None` while it has not all
        /// arrived.
        fn request_end(raw: &[u8]) -> Option<usize> {
            let head_end = raw.windows(4).position(|four| four == b"\r\n\r\n")? + 4;
            let length = String::from_utf8_lossy(&raw[..head_end])
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            (raw.len() >= head_end + length).then_some(head_end + length)
        }

        /// One HTTP/2 connection: each stream recorded and answered on a task
        /// of its own, the connection kept for the next — or, on a silent
        /// connection, each stream held without a word until the client
        /// resets it.
        async fn http2(stream: TcpStream, ordinal: usize, spoken: Option<(u16, Bytes)>, heard: Arc<Mutex<Vec<usize>>>) {
            let Ok(mut connection) = h2::server::handshake(stream).await else { return };
            while let Some(Ok((request, respond))) = connection.accept().await {
                if let Ok(mut heard) = heard.lock() {
                    heard.push(ordinal);
                }
                tokio::spawn(answer_stream(request, respond, spoken.clone()));
            }
        }

        async fn answer_stream(
            request: http::Request<h2::RecvStream>,
            mut respond: h2::server::SendResponse<Bytes>,
            spoken: Option<(u16, Bytes)>,
        ) {
            // The body is read whole and its window given back, so a
            // connection that carries a hundred requests never stalls on flow
            // control.
            let mut body = request.into_body();
            while let Some(Ok(chunk)) = body.data().await {
                let _ = body.flow_control().release_capacity(chunk.len());
            }
            let Some((status, answer)) = spoken else {
                let _ = std::future::poll_fn(|context| respond.poll_reset(context)).await;
                return;
            };
            let Ok(head) = http::Response::builder().status(status).header("content-type", "application/json").body(())
            else {
                return;
            };
            if let Ok(mut sending) = respond.send_response(head, false) {
                let _ = sending.send_data(answer, true);
            }
        }

        /// A socket of the test's own, building its clients the way zo's does
        /// — the same tuning, told to speak HTTP/2 when the stage does.
        fn socket_for(speaks: Speaks) -> &'static Socket<reqwest::Client> {
            fn speaking_http2() -> Option<reqwest::Client> {
                crate::providers::tuned_http_builder().http2_prior_knowledge().build().ok()
            }
            let build: fn() -> Option<reqwest::Client> = match speaks {
                Speaks::Http1 => built,
                Speaks::Http2 => speaking_http2,
            };
            Box::leak(Box::new(Socket::new(build)))
        }

        async fn ask(client: &SystemOneClient, wall: Duration) -> SystemOneCall {
            client.decide_body(b"{}".to_vec(), wall, None).await
        }

        /// Before t-13199 a request that ran out of time left its client
        /// standing, and over HTTP/2 the next request rode the very connection
        /// that had gone quiet. The request after an unanswered one opens a
        /// connection of its own, and is answered there.
        async fn the_request_after_an_unanswered_one_opens_a_connection_of_its_own(speaks: Speaks) {
            // The first connection hears and says nothing; every later one answers.
            let stage = Stage::open(speaks, 200, |ordinal| ordinal == 0).await;
            let client = SystemOneClient::new(&stage.base_url, "test-key").on(socket_for(speaks));
            assert_eq!(ask(&client, QUIET).await.outcome, Err(SystemOneFailure::Timeout), "the first connection says nothing");
            let next = ask(&client, UNHURRIED).await;
            assert_eq!(
                stage.rode(),
                [0, 1],
                "over {speaks:?} the request after an unanswered one rode the connection that had gone quiet"
            );
            assert!(next.outcome.is_ok(), "a connection of its own answered it: {:?}", next.outcome);
        }

        #[tokio::test]
        async fn over_http2_the_request_after_an_unanswered_one_opens_a_connection_of_its_own() {
            the_request_after_an_unanswered_one_opens_a_connection_of_its_own(Speaks::Http2).await;
        }

        /// HTTP/1.1 closes a connection whose request was dropped, so this
        /// held before t-13199 as well — the fact the HTTP/2 case is measured
        /// against.
        #[tokio::test]
        async fn over_http1_the_request_after_an_unanswered_one_opens_a_connection_of_its_own() {
            the_request_after_an_unanswered_one_opens_a_connection_of_its_own(Speaks::Http1).await;
        }

        /// A request the server answered leaves its connection for the next:
        /// two answered requests ride one connection.
        async fn an_answered_request_leaves_its_connection_for_the_next(speaks: Speaks) {
            let stage = Stage::open(speaks, 200, |_| false).await;
            let client = SystemOneClient::new(&stage.base_url, "test-key").on(socket_for(speaks));
            for _ in 0..2 {
                let call = ask(&client, UNHURRIED).await;
                assert!(call.outcome.is_ok(), "{:?}", call.outcome);
            }
            assert_eq!(stage.rode(), [0, 0], "over {speaks:?} an answered request's connection was not ridden again");
        }

        #[tokio::test]
        async fn over_http2_an_answered_request_leaves_its_connection_for_the_next() {
            an_answered_request_leaves_its_connection_for_the_next(Speaks::Http2).await;
        }

        #[tokio::test]
        async fn over_http1_an_answered_request_leaves_its_connection_for_the_next() {
            an_answered_request_leaves_its_connection_for_the_next(Speaks::Http1).await;
        }

        /// A status is a response, and a response proves the socket carries:
        /// a request refused with one leaves its connection for the next.
        /// Asked over HTTP/2, where the pool keeps a connection whatever
        /// becomes of one stream, so only the wire letting its client go could
        /// move the next request.
        #[tokio::test]
        async fn a_request_refused_with_a_status_leaves_its_connection_for_the_next() {
            let stage = Stage::open(Speaks::Http2, 503, |_| false).await;
            let client = SystemOneClient::new(&stage.base_url, "test-key").on(socket_for(Speaks::Http2));
            for _ in 0..2 {
                assert_eq!(ask(&client, UNHURRIED).await.outcome, Err(SystemOneFailure::Http(503)));
            }
            assert_eq!(stage.rode(), [0, 0], "a request refused with a status let its connection go");
        }

        /// A fair coin for one connection of one trial, the same on every run:
        /// the standard library's fixed-key hasher over the pair, its low bit.
        fn coin(trial: u64, ordinal: usize) -> bool {
            let mut hasher = DefaultHasher::new();
            (trial, ordinal).hash(&mut hasher);
            hasher.finish() & 1 == 1
        }

        /// The value at `share` of the way up `sorted`.
        fn at(sorted: &[u64], share: usize) -> Option<u64> {
            sorted.get(sorted.len().checked_sub(1)? * share / 100).copied()
        }

        /// What the rule buys and what it costs, printed one line a measure —
        /// the window's measure of its own wire, on zo's (t-13199): answers
        /// out of a hundred on stages that hold half their connections silent,
        /// latency and connections on a stage that answers them all, time and
        /// connections on a stage that answers none, and what building one
        /// client costs. Run on the commit before the rule and on the rule's
        /// own.
        #[tokio::test]
        #[ignore = "measurement, not a rule: run with --ignored --nocapture"]
        async fn measure_the_rule_on_stages_that_answer_all_half_and_none() {
            const QUESTIONS: usize = 100;
            const TRIALS: u64 = 10;
            const WALL: Duration = Duration::from_millis(150);
            async fn asked(stage: &Stage, speaks: Speaks) -> (usize, Vec<u64>, u64) {
                let client = SystemOneClient::new(&stage.base_url, "test-key").on(socket_for(speaks));
                let began = Instant::now();
                let mut spans = Vec::with_capacity(QUESTIONS);
                let mut answered = 0;
                for _ in 0..QUESTIONS {
                    let one = Instant::now();
                    if ask(&client, WALL).await.outcome.is_ok() {
                        answered += 1;
                    }
                    spans.push(u64::try_from(one.elapsed().as_micros()).unwrap_or(u64::MAX));
                }
                spans.sort_unstable();
                (answered, spans, millis(began.elapsed()))
            }
            for speaks in [Speaks::Http1, Speaks::Http2] {
                let mut trials = Vec::new();
                for trial in 0..TRIALS {
                    let stage = Stage::open(speaks, 200, move |ordinal| coin(trial, ordinal)).await;
                    let (answered, _, _) = asked(&stage, speaks).await;
                    trials.push(serde_json::json!({"trial": trial, "firstSilent": coin(trial, 0),
                                                   "answered": answered, "opened": stage.opened()}));
                }
                let total: u64 = trials.iter().filter_map(|row| row["answered"].as_u64()).sum();
                println!(
                    "zo_jev_socket {}",
                    serde_json::json!({"speaks": format!("{speaks:?}"), "stage": "half_silent",
                                       "questionsPerTrial": QUESTIONS, "wallMs": millis(WALL),
                                       "answered": total, "of": QUESTIONS * trials.len(), "trials": trials})
                );
                let stage = Stage::open(speaks, 200, |_| false).await;
                let (answered, spans, _) = asked(&stage, speaks).await;
                println!(
                    "zo_jev_socket {}",
                    serde_json::json!({"speaks": format!("{speaks:?}"), "stage": "healthy",
                                       "answered": answered, "of": QUESTIONS, "opened": stage.opened(),
                                       "p50Us": at(&spans, 50), "p95Us": at(&spans, 95), "maxUs": spans.last()})
                );
                let stage = Stage::open(speaks, 200, |_| true).await;
                let (answered, _, total_ms) = asked(&stage, speaks).await;
                println!(
                    "zo_jev_socket {}",
                    serde_json::json!({"speaks": format!("{speaks:?}"), "stage": "all_silent",
                                       "wallMs": millis(WALL), "answered": answered, "of": QUESTIONS,
                                       "totalMs": total_ms, "opened": stage.opened()})
                );
            }
            let mut builds: Vec<u64> = (0..200)
                .map(|_| {
                    let began = Instant::now();
                    let client = built();
                    let spent = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX);
                    assert!(client.is_some(), "a client is built");
                    spent
                })
                .collect();
            builds.sort_unstable();
            println!(
                "zo_jev_socket {}",
                serde_json::json!({"measure": "build_client", "n": builds.len(),
                                   "p50Us": at(&builds, 50), "p95Us": at(&builds, 95), "maxUs": builds.last()})
            );
        }
    }

    #[tokio::test]
    async fn gemini_decisions_uses_x_goog_api_key_and_usage_metadata() {
        let body = serde_json::json!({
            "model": "gemini-decision-2",
            "answers": {
                "ready": {"type": "noul", "noul": 0.91}
            },
            "usageMetadata": {"promptTokenCount": 19, "candidatesTokenCount": 0}
        })
        .to_string();
        let mock = MockSystemOne::serving(vec![Reply::now(200, body)]).await;
        let provider = Provider {
            kind: ProviderKind::Remote,
            protocol: judgment_provider::Protocol::GeminiDecisions,
            base_url: format!("{}/v1beta", mock.base_url),
            model: "gemini-decision-2".to_string(),
            requires_auth: true,
            connection: None,
        };
        let model_id = provider.identity();
        let client = SystemOneConfig {
            base_url: provider.base_url.clone(),
            api_key: "gemini-zo-key".to_string(),
            key_source: None,
            provider,
        }
        .into_client();
        let req = serde_json::json!({
            "model": model_id,
            "state": "Is the build ready?",
            "questions": {"ready": {"type": "noul", "instructions": "Is the build ready?"}}
        });
        let call = client
            .decide_body(serde_json::to_vec(&req).expect("req"), UNHURRIED, None)
            .await;
        let response = call.outcome.expect("gemini response ok");
        assert_eq!(response.usage.input_tokens, 19);
        let seen = mock.seen();
        assert_eq!(seen.len(), 1);
        let head = seen[0].head.to_ascii_lowercase();
        assert!(head.starts_with("post /v1beta/decisions "), "{}", seen[0].head);
        assert!(head.contains("x-goog-api-key: gemini-zo-key"), "{}", seen[0].head);
        assert!(!head.contains("authorization:"), "{}", seen[0].head);
        let sent_body: serde_json::Value = serde_json::from_str(&seen[0].body).expect("sent body");
        assert_eq!(sent_body["model"], "gemini-decision-2");
        assert_eq!(sent_body["input"], "Is the build ready?");
    }

    #[tokio::test]
    async fn local_provider_sends_deadline_header() {
        let answer = serde_json::json!({
            "model": "local-decision",
            "answers": {
                "ready": {"type": "noul", "noul": 0.99}
            },
            "usage": {"input_tokens": 10, "output_tokens": 0}
        })
        .to_string();
        let mock = MockSystemOne::serving(vec![Reply::now(200, answer)]).await;
        let provider = Provider {
            kind: ProviderKind::Local,
            protocol: judgment_provider::Protocol::SystemOne,
            base_url: mock.base_url.clone(),
            model: "local-decision".to_string(),
            requires_auth: false,
            connection: None,
        };
        let model_id = provider.identity();
        let client = SystemOneConfig {
            base_url: provider.base_url.clone(),
            api_key: String::new(),
            key_source: None,
            provider,
        }
        .into_client();
        assert!(client.is_local());
        let req = serde_json::json!({
            "model": model_id,
            "state": "Ready?",
            "questions": {"ready": {"type": "noul", "instructions": "Ready?"}}
        });
        let call = client
            .decide_body(serde_json::to_vec(&req).expect("req"), Duration::from_secs(4), None)
            .await;
        assert!(call.outcome.is_ok(), "{:?}", call.outcome);
        let seen = mock.seen();
        assert_eq!(seen.len(), 1);
        let head = seen[0].head.to_ascii_lowercase();
        assert!(head.contains(judgment_provider::DEADLINE_HEADER), "{}", seen[0].head);
    }
}
