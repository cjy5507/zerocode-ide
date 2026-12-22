//! The window's System One wire: the one socket every question the window
//! asks Jev goes through — which control a walk presses next, on a page or on
//! the desktop (`computer_use::errand::live`), and a quiet worker's cause
//! (`orchestration::stall_cause`).
//!
//! zo has a System One client of its own (`zo-ide/crates/api/src/systemone.rs`)
//! and this is deliberately NOT that one. The two Cargo workspaces depend one
//! way — zo-ide reads this repository's crates, never the reverse — so the
//! window cannot call it, and moving it down here would put a second `reqwest`
//! major in zo-ide's lock (docs/design/jev-browser-action-20260917.md §1.4).
//! What must not fork is the CONTRACT, and it does not: each question, its
//! answer space and every validation rule come from `zerocode_core`, which
//! both sides read. This file holds a socket, a deadline and a table of
//! failure words, and nothing else.
//!
//! The key is the one the settings pane already keeps
//! (`crate::typesafe_settings::typesafe_keychain_service`). Without it nothing
//! is sent: no key is an answer (`no_key`), not an error.
//!
//! Every request passes the Jev door zo's requests pass
//! (`zerocode_core::jev::door`) — a key, the switch, the person's consent for
//! the workspace the words come from, the day's budget — and what is POSTed is
//! the door's bytes: the words with every line that may carry a credential
//! withheld, cut to the use's caps. The door's facts are read from zo's own
//! settings file, the one the settings pane writes, whose folder also keeps
//! the day's count.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jev_socket::{Lent, Socket};
use judgment_provider::{MAX_RESPONSE_BYTES, Prepared, Provider, ProviderKind, Refusal};
use serde_json::{Value, json};
use zerocode_core::jev::door::{
    self, JevSettings, Memo, Memoed, Passed, REDACTED_LINES_KEY, REQUESTS_KEY, Refused,
};
use zerocode_core::jev::summary::{
    CLIENT_ROUTE, HTTP_VERSION, INPUT_TOKENS, MODEL, QUOTA_MET, SERVER_ERROR_CODE,
};
use zerocode_core::jev::{JevUse, count, memo, rest};

use crate::api_routers::{Keychain, RouterKeys};

/// The public endpoint, its route and the model the SDKs call by default —
/// the same three words zo's client holds, because they are the vendor's.
/// The model is the pin's default (`smart.jevModel`, t-6187): a body is
/// built with it, and the door writes the person's pin over it
/// ([`door::may_send`]).
pub const SYSTEMONE_BASE_URL: &str = "https://api.typesafe.ai";
#[cfg(test)]
pub const SYSTEMONE_PATH: &str = "/v1/systemone";
pub const SYSTEMONE_MODEL: &str = zerocode_core::jev::DEFAULT_MODEL;

/// Test and diagnostic origin override, for the same reason zo's client has
/// one: only a call that crosses a real socket catches a wire-shaped failure.
/// The key is still required.
pub const SYSTEMONE_BASE_URL_ENV: &str = "ZO_SYSTEMONE_BASE_URL";

/// The wire's failure words, the whole closed table. `http` grows its status
/// only in a ledger row (`http_503`), never in a counter. A request that never
/// reached the wire — no key among them — is the Jev door's to name
/// (`door::Refused`).
pub const UNAUTHORIZED: &str = "unauthorized";
pub const INVALID_REQUEST: &str = "invalid_request";
pub const RATE_LIMITED: &str = "rate_limited";
pub const OVERLOADED: &str = "overloaded";
pub const TRANSPORT: &str = "transport";
pub const TIMEOUT: &str = "timeout";
pub const SCHEMA: &str = "schema";

/// The contract's "overloaded" status; it is not in the HTTP registry.
const OVERLOADED_STATUS: u16 = 529;

/// The most of a refused request's body read for the server's code
/// (t-55423): a managed server's refusal is a few dozen bytes, and a body
/// past this names no code — its status stands as it came.
pub const MAX_REFUSAL_BYTES: usize = 256;

/// The longest a refused request's body is waited on for the server's code
/// (t-55423), and never past the request's own deadline: a managed server
/// writes its refusal at once, and a body slower than this names no code.
pub const MAX_REFUSAL_WAIT: Duration = Duration::from_millis(300);

/// The most of a rate-limited request's body read for the delay its provider
/// asks (t-198466): Google names it among the error's details, a few hundred
/// bytes of a body of a kilobyte or two, and a body past this names none.
const MAX_RETRY_HINT_BYTES: usize = 8 * 1024;

/// How long a warm-up connect may take before it is abandoned — the cold
/// first ask the bench timed, rounded up; a warm-up that outlives a walk's
/// first question was no help and is not worth a socket.
const ACTION_WARM_TIMEOUT: Duration = Duration::from_millis(2_000);

/// How long the pool keeps a socket nobody is using — reqwest's own default,
/// but named and set on the client below rather than inherited, so the window
/// a door skips a warm-up inside and the window the socket actually survives
/// are one number and cannot drift apart.
const POOL_IDLE: Duration = Duration::from_secs(90);

/// The word a status is refused with. Unlike zo's client this wire does not
/// retry: a browser recovery is already inside a stopped walk's budget, and a
/// quiet worker's question is asked once per silence and recorded either way.
#[must_use]
pub fn token_for(status: u16) -> String {
    match status {
        401 => UNAUTHORIZED.to_string(),
        422 => INVALID_REQUEST.to_string(),
        429 => RATE_LIMITED.to_string(),
        OVERLOADED_STATUS => OVERLOADED.to_string(),
        other => format!("http_{other}"),
    }
}

/// What reading a refused request's body found (t-55423): the code its server
/// named, when it was one a managed server uses; the refusal it named, when it
/// was local-judgment's protocol error naming one judgment-provider names; and
/// how many of the body's bytes were read to find them.
#[derive(Debug, Default, PartialEq, Eq)]
struct RefusalRead {
    code: Option<&'static str>,
    refusal: Option<&'static str>,
    read: usize,
}

/// Reads `answer`, a refused request's response, for the code or the refusal
/// its server named: at most [`MAX_REFUSAL_BYTES`] of its body, for no longer
/// than [`MAX_REFUSAL_WAIT`] or what is left until `deadline`, whichever ends
/// first. A deadline already passed reads nothing.
async fn refusal_read(mut answer: reqwest::Response, deadline: Instant) -> RefusalRead {
    let Some(left) = deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
    else {
        return RefusalRead::default();
    };
    let mut body = Vec::new();
    let whole = tokio::time::timeout(left.min(MAX_REFUSAL_WAIT), async {
        while let Some(chunk) = answer.chunk().await.ok()? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_REFUSAL_BYTES {
                return None;
            }
        }
        Some(())
    })
    .await;
    let said = whole
        .ok()
        .flatten()
        .and_then(|()| serde_json::from_slice::<Value>(&body).ok());
    RefusalRead {
        code: said.as_ref().and_then(refusal_code),
        refusal: said.as_ref().and_then(provider_refusal),
        read: body.len(),
    }
}

/// What a rate-limited request's refusal says of the limit it met.
#[derive(Debug, Default, PartialEq, Eq)]
struct LimitRead {
    /// The wait its provider asked for, in milliseconds.
    retry_after_ms: Option<u64>,
    /// The quotas that were met ([`quotas_met_in`]).
    quota_met: Option<String>,
}

/// The wait a rate-limited request's provider asked for (t-198466), in
/// milliseconds, as `answer`, its response, says it: `Retry-After` in
/// delta-seconds, else `retry-after-ms`, else the `retryDelay` of the
/// `google.rpc.RetryInfo` among its error's details. Anything else is no hint:
/// an HTTP-date names an instant this wire has no clock to measure against, and
/// a zero, a malformed number and a delay too long to count are none either.
///
/// The headers are read as they stand. The body is read only when they gave no
/// hint: at most [`MAX_RETRY_HINT_BYTES`] of it, for no longer than
/// [`MAX_REFUSAL_WAIT`] or what is left until `deadline`, whichever ends first;
/// a deadline already passed reads none. Only the duration leaves it, and the
/// ids of the quotas it says were met — no other word of the body is kept.
async fn limit_read(mut answer: reqwest::Response, deadline: Instant) -> LimitRead {
    if let Some(ms) = retry_hint_in(answer.headers()) {
        return LimitRead {
            retry_after_ms: Some(ms),
            quota_met: None,
        };
    }
    let Some(left) = deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
    else {
        return LimitRead::default();
    };
    let mut body = Vec::new();
    let whole = tokio::time::timeout(left.min(MAX_REFUSAL_WAIT), async {
        while let Some(chunk) = answer.chunk().await.ok()? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_RETRY_HINT_BYTES {
                return None;
            }
        }
        Some(())
    })
    .await;
    let said = whole
        .ok()
        .flatten()
        .and_then(|()| serde_json::from_slice::<Value>(&body).ok());
    LimitRead {
        retry_after_ms: said.as_ref().and_then(retry_delay_in),
        quota_met: said.as_ref().and_then(quotas_met_in),
    }
}

/// The hint a refused response's headers carry: `Retry-After` in
/// delta-seconds, else `retry-after-ms`.
fn retry_hint_in(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let named = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
    named("retry-after")
        .and_then(whole_number)
        .and_then(|seconds| seconds.checked_mul(1_000))
        .filter(|ms| *ms > 0)
        .or_else(|| {
            named("retry-after-ms")
                .and_then(whole_number)
                .filter(|ms| *ms > 0)
        })
}

/// The `retryDelay` of the `google.rpc.RetryInfo` among the `error.details` a
/// refusal's body names.
fn retry_delay_in(said: &Value) -> Option<u64> {
    said.pointer("/error/details")?
        .as_array()?
        .iter()
        .find_map(|detail| {
            detail
                .get("@type")?
                .as_str()?
                .ends_with("google.rpc.RetryInfo")
                .then_some(())?;
            proto_seconds(detail.get("retryDelay")?.as_str()?)
        })
}

/// The quotas the `google.rpc.QuotaFailure` among a refusal's `error.details`
/// says were met, each by its id and its limit ([`QUOTA_MET`]). An id is one
/// word of letters, digits, `-` and `_`, and a limit is digits: anything else
/// there is the body's own words, and left out.
fn quotas_met_in(said: &Value) -> Option<String> {
    let word = |text: &&str| {
        (1..=128).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    };
    let met: Vec<String> = said
        .pointer("/error/details")?
        .as_array()?
        .iter()
        .filter(|detail| {
            detail
                .get("@type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.ends_with("google.rpc.QuotaFailure"))
        })
        .filter_map(|detail| detail.get("violations")?.as_array())
        .flatten()
        .filter_map(|met| {
            let id = met.get("quotaId")?.as_str().filter(word)?;
            let limit = met
                .get("quotaValue")
                .and_then(Value::as_str)
                .and_then(whole_number);
            Some(limit.map_or_else(|| id.to_string(), |limit| format!("{id}={limit}")))
        })
        .take(4)
        .collect();
    (!met.is_empty()).then(|| met.join(","))
}

/// A protobuf JSON duration (`"17s"`, `"0.5s"`) in milliseconds, a part of a
/// millisecond counted as a whole one: the wait it names is never made shorter.
fn proto_seconds(text: &str) -> Option<u64> {
    let seconds = text.strip_suffix('s')?;
    let (whole, fraction) = match seconds.split_once('.') {
        Some((whole, fraction)) if (1..=9).contains(&fraction.len()) => (whole, fraction),
        Some(_) => return None,
        None => (seconds, ""),
    };
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let nanos: u64 = format!("{fraction:0<9}").parse().ok()?;
    whole_number(whole)?
        .checked_mul(1_000)?
        .checked_add(nanos.div_ceil(1_000_000))
        .filter(|ms| *ms > 0)
}

/// `text` when it is nothing but digits — no sign, no fraction, no unit.
fn whole_number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The codes a managed server names a refused request with — local-judgment's
/// `Error::Busy` and `Error::ServerStopped` (t-55423), and `Error::Restarting`
/// while an ended server waits for its restart (t-57772); no other word a
/// refused body says is kept.
const REFUSAL_CODES: [&str; 3] = [
    local_judgment::Error::Busy.token(),
    local_judgment::Error::ServerStopped.token(),
    local_judgment::Error::Restarting.token(),
];

/// The code a refused body names, when it is one of [`REFUSAL_CODES`].
fn refusal_code(said: &Value) -> Option<&'static str> {
    let word = said.get("error")?.as_str()?;
    REFUSAL_CODES.into_iter().find(|code| *code == word)
}

/// The refusals judgment-provider names (`Refusal::token`): a local server's
/// `502` that says local-judgment's protocol error beside one of them is told
/// by that word, and no other word a refused body says is kept.
const PROVIDER_REFUSALS: [Refusal; 13] = Refusal::ALL;

/// The refusal a refused body names, when it is local-judgment's protocol
/// error naming one of [`PROVIDER_REFUSALS`].
fn provider_refusal(said: &Value) -> Option<&'static str> {
    if said.get("error")?.as_str()? != local_judgment::Error::Protocol.token() {
        return None;
    }
    let word = said.get("refusal")?.as_str()?;
    PROVIDER_REFUSALS
        .into_iter()
        .map(Refusal::token)
        .find(|refusal| *refusal == word)
}

/// A question's request body, as the endpoint takes it.
#[must_use]
pub fn request_body(state: &Value, questions: &Value) -> Value {
    json!({
        "state": state,
        (door::WIRE_MODEL_KEY): SYSTEMONE_MODEL,
        "questions": questions,
    })
}

/// The version an answer's body says answered it — its own `model`
/// (`jev-1.13.0` for a request that asked `jev-latest`) — or `None` for a
/// body that is not an answer or names none. Read by the wire and by the
/// memo's rows alike, so a remembered answer names the version that gave it.
#[must_use]
pub fn answered_by(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body)
        .ok()?
        .get(door::WIRE_MODEL_KEY)?
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
}

/// Where one use's rows live: under zo's config home, in the folder the Jev
/// door counts the day in — beside the settings that switch them on.
///
/// One producer for every use the WINDOW asks, so the folder a reader looks
/// in and the folder the door counts in cannot drift apart per seat.
#[must_use]
pub fn ledger_of(wire: &Wire, row: &JevUse) -> Option<PathBuf> {
    requests_file(wire, row.ledger)
}

/// A file `name` in the folder the door counts the day in, beside the seats'
/// ledgers — where a count that is no seat's (a pane turn's ruler, t-14869)
/// is kept.
#[must_use]
pub fn requests_file(wire: &Wire, name: &str) -> Option<PathBuf> {
    Some(
        wire.provider()
            .ok()?
            .evidence_dir(&wire.config_home()?.join(count::REQUESTS_DIR))
            .join(name),
    )
}

/// Where zo keeps one project's rows of a seat it keeps per project — the
/// completion claim and file pick seats (t-11349): under zo's config home,
/// the project's own state folder by the name zo gives `workspace`
/// ([`zerocode_core::zo_project::project_slug`]), in the folder every zo
/// seat appends its ledger in. `workspace` is the folder as zo's own
/// process sees it — its physical path, symlinks resolved — so a pane's
/// rows land in the file zo writes from the same folder.
#[must_use]
pub fn project_ledger_of(wire: &Wire, row: &JevUse, workspace: &Path) -> Option<PathBuf> {
    let base = wire
        .config_home()?
        .join(crate::jev_scope::ZO_PROJECTS_DIR)
        .join(zerocode_core::zo_project::project_slug(workspace))
        .join(crate::jev_scope::ZO_PROJECT_STATE_DIR)
        .join(crate::jev_scope::JEV_LEDGER_DIR);
    Some(wire.provider().ok()?.evidence_dir(&base).join(row.ledger))
}

/// Where the judgment memo lives: one file beside the seats' ledgers and the
/// day's count, so a reader finds every Jev artifact in one folder and a
/// memo written by one walk is read by the next, restart or not
/// ([`zerocode_core::jev::memo`], t-6132).
#[must_use]
pub fn memo_path(wire: &Wire) -> Option<PathBuf> {
    Some(
        wire.config_home()?
            .join(count::REQUESTS_DIR)
            .join(memo::MEMO_FILE),
    )
}

/// Append `rows` to one use's ledger, and judge the seat on them when a
/// judgment is due (§4): every twenty requests, or at once for an acting seat
/// that has fallen back three times running. A rise or a fall is written
/// beside the rows it was decided on, so the seat's standing and the rows it
/// was earned on cannot be found apart — the same road zo's routing seat
/// walks (`decision_shadow::judge_ledger`).
///
/// This is the one road a window seat's rows take: the writer that appended
/// is the one that judges, so a seat that only ever recorded could not have
/// been left at `auto` with nothing deciding (2026-09-20, "전부 자동 기록하며
/// 실제 적용되어야").
pub fn record_rows(seat: &JevUse, ledger: &Path, rows: &[Value], now_ms: i64) {
    record(seat, ledger, rows, now_ms, None);
}

/// [`record_rows`] into a ledger zo appends to as well, kept within the one
/// bound zo keeps on it ([`zerocode_core::jev::journal::LEDGER_MAX_BYTES`]):
/// past it, the ledger keeps its newer half before the rows go in — whoever
/// writes, the ledger is cut the same.
pub(crate) fn record_bounded_rows(seat: &JevUse, ledger: &Path, rows: &[Value], now_ms: i64) {
    record(
        seat,
        ledger,
        rows,
        now_ms,
        Some(zerocode_core::jev::journal::LEDGER_MAX_BYTES),
    );
}

fn record(seat: &JevUse, ledger: &Path, rows: &[Value], now_ms: i64, bound: Option<u64>) {
    if let Err(why) = append_rows_inner(ledger, rows, false, bound) {
        said_unwritten(ledger, &why);
    }
    if !seat.promotes {
        return;
    }
    let mut held = read_rows(ledger);
    seat.marked_now(&mut held);
    let version = zerocode_core::jev::promote::on_the_newest_version(seat, &held);
    if !zerocode_core::jev::promote::judgment_due_on(seat, &version, &held) {
        return;
    }
    // A seat acting from the act line its labels drew is judged on the
    // answers that line lets act (t-9468).
    let line = zerocode_core::jev::threshold::line_beside(seat, ledger);
    let Some(judged) = zerocode_core::jev::promote::judge_seat_at(seat, &version, &held, line)
    else {
        return;
    };
    if let Some(row) =
        zerocode_core::jev::promote::transition_row(seat, now_ms, judged.verdict, &judged.window)
    {
        append_rows(ledger, std::slice::from_ref(&row));
    }
}

/// The act line `seat`'s graded answers drew, as the product reads it: the
/// row of the table beside the seat's ledger (t-9468,
/// [`zerocode_core::jev::threshold::line_beside`]). `None` — the seat acts
/// from its own line, as it always has — for a seat with no such row, a
/// stage that reads no line, or no zo home to look in. Read where the seat
/// is about to act, off the wire the question went down, like [`applies`].
#[must_use]
pub fn act_line(wire: &Wire, seat: &JevUse) -> Option<u16> {
    zerocode_core::jev::threshold::line_beside(seat, &ledger_of(wire, seat)?)
}

/// Every row of one use's ledger, newest last — the same reader zo's counter
/// uses, so a judgment here and a number on the screen read one file one way.
#[must_use]
pub fn read_rows(ledger: &Path) -> Vec<Value> {
    observed(
        ledger,
        zerocode_core::jev::journal::read(ledger).unwrap_or_default(),
    )
}

/// `rows` of `ledger` as every counter reads them: the project rules seat's
/// one logical request per delivered advisory
/// ([`zerocode_core::jev::project_rules::observed_rows`]), any other seat's
/// as written.
fn observed(ledger: &Path, rows: Vec<Value>) -> Vec<Value> {
    if ledger
        .file_name()
        .is_some_and(|name| name == zerocode_core::jev::PROJECT_RULES.ledger)
    {
        zerocode_core::jev::project_rules::observed_rows(rows)
    } else {
        rows
    }
}

/// Whether a seat acts right now: a person's `on`, or `auto` raised by the
/// judge its own ledger recorded (§4) under the words the seat asks now
/// (`zerocode_core::jev::promote::standing`, t-6877). Read where the seat is
/// about to act, so the answer and the standing come from the same file.
#[must_use]
pub fn applies(wire: &Wire, seat: &JevUse) -> bool {
    applies_in(wire, seat, zerocode_core::jev::Run::Fresh)
}

/// [`applies`], for an errand that acts under `auto` only once the judge
/// raised the seat ([`zerocode_core::jev::promote::risen`], t-13091): a
/// person's `on`, or a rise its own ledger recorded under the words the
/// seat asks now — never where the seat's row says `auto` starts. A stopped
/// recorded walk's clearing reads this: it shares the screen seats with the
/// goal walk, which starts pressing, and it did not.
#[must_use]
pub fn applies_once_risen(wire: &Wire, seat: &JevUse) -> bool {
    let root = wire.settings_root();
    if !JevSettings::from_root(&root).enabled {
        return false;
    }
    let raised = ledger_of(wire, seat)
        .is_some_and(|ledger| zerocode_core::jev::promote::risen(seat, &read_rows(&ledger)));
    seat.mode_in(&root).applies_with(raised)
}

/// [`applies`], in a run that may repeat one before it (t-6385): a use its
/// person left `auto` stands at its row's repeat mode in a repeated run
/// ([`JevUse::mode_in_run`]).
#[must_use]
pub fn applies_in(wire: &Wire, seat: &JevUse, run: zerocode_core::jev::Run) -> bool {
    standing_in(wire, seat, run).1
}

/// [`applies_in`], with the mode it was read under: one reading of the
/// person's settings and one of the seat's ledger, so a row that names the
/// mode it was judged under and whether its answer was carried out cannot
/// have read the two from different moments (t-10223).
#[must_use]
pub fn standing_in(
    wire: &Wire,
    seat: &JevUse,
    run: zerocode_core::jev::Run,
) -> (zerocode_core::jev::JevMode, bool) {
    standing_at(wire, seat, run, ledger_of(wire, seat).as_deref())
}

/// [`standing_in`], for a seat zo keeps per project ([`project_ledger_of`]):
/// the mode the person set, and whether the seat acts for `workspace` — a
/// person's `on`, or `auto` its project's own ledger raised (t-14869).
#[must_use]
pub fn applies_in_project(wire: &Wire, seat: &JevUse, workspace: &Path) -> bool {
    wire.permits_workspace_now(Some(workspace))
        && standing_at(
            wire,
            seat,
            zerocode_core::jev::Run::Fresh,
            project_ledger_of(wire, seat, workspace).as_deref(),
        )
        .1
}

/// The mode `seat` is read under in `run`, and whether it acts given the
/// standing the rows of `ledger` record.
fn standing_at(
    wire: &Wire,
    seat: &JevUse,
    run: zerocode_core::jev::Run,
    ledger: Option<&Path>,
) -> (zerocode_core::jev::JevMode, bool) {
    let root = wire.settings_root();
    let mode = seat.mode_in_run(&root, run);
    if !JevSettings::from_root(&root).enabled {
        return (mode, false);
    }
    let raised = ledger.is_some_and(|ledger| {
        standing::standing_of(seat, ledger) == zerocode_core::jev::promote::Stand::Applying
    });
    (mode, mode.applies_with(raised))
}

/// Append `rows` to one use's ledger.
///
/// A ledger that will not take them is said once on stderr and never raised:
/// a record of a decision is not worth failing the decision. Which record is
/// named by the ledger file's own stem, so the sentence cannot name one use
/// while the bytes go to another.
pub fn append_rows(ledger: &Path, rows: &[Value]) {
    if let Err(why) = append_rows_inner(ledger, rows, false, None) {
        said_unwritten(ledger, &why);
    }
}

/// Say once on stderr that `ledger` would not take its rows.
fn said_unwritten(ledger: &Path, why: &std::io::Error) {
    let what = ledger.file_stem().map_or_else(
        || ledger.to_string_lossy(),
        std::ffi::OsStr::to_string_lossy,
    );
    eprintln!("orchestration: the {what} record was not written: {why}");
}

/// Append a receipt whose successful write is part of acknowledging an effect.
///
/// # Errors
/// The ledger could not be created or written.
pub fn append_rows_checked(ledger: &Path, rows: &[Value]) -> std::io::Result<()> {
    append_rows_inner(ledger, rows, true, None)
}

/// Append `rows` under the ledger's lock — past `bound`, when one is kept,
/// cutting it to its newer half first.
fn append_rows_inner(
    ledger: &Path,
    rows: &[Value],
    durable: bool,
    bound: Option<u64>,
) -> std::io::Result<()> {
    if rows.is_empty() || !zerocode_core::jev::erase::may_write(ledger) {
        return Ok(());
    }
    if let Some(folder) = ledger.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let _shared = zerocode_core::jev::erase::shared_ledger_lock(ledger)?;
    if let Some(bound) = bound {
        zerocode_core::jev::journal::keep_within(ledger, bound)?;
    }
    let mut said = String::new();
    for row in rows {
        if zerocode_core::jev::provenance::needs_source(row) {
            let mut stamped = row.clone();
            zerocode_core::jev::provenance::stamp_for_ledger(ledger, &mut stamped);
            said.push_str(&stamped.to_string());
        } else {
            said.push_str(&row.to_string());
        }
        said.push('\n');
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ledger)?;
    std::io::Write::write_all(&mut file, said.as_bytes())?;
    if durable { file.sync_all() } else { Ok(()) }
}

/// The origin to ask, honouring the test override — also the pane guard's
/// measurement's (`pane_guard::replay`).
pub(crate) fn base_url() -> String {
    std::env::var(SYSTEMONE_BASE_URL_ENV)
        .ok()
        .map(|given| given.trim().to_string())
        .filter(|given| !given.is_empty())
        .unwrap_or_else(|| SYSTEMONE_BASE_URL.to_string())
}

/// What asking came to at the Jev door: the requests it sent, the lines the
/// door withheld from them, the version that answered and the HTTP version
/// it answered over — what every Jev ledger row the window writes carries.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Spent {
    /// The edited question rubric carried by this request.
    pub decision_rubric: Option<u32>,
    pub requests: u32,
    pub redacted_lines: usize,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// The version the answer named ([`answered_by`], t-6187); `None` when
    /// nothing answered — a refusal at the door, a failure, a wall.
    pub model: Option<String>,
    /// The HTTP version the response came back on ([`version_word`],
    /// t-13199); `None` when nothing came back, and for the memo's answer,
    /// which crossed no wire.
    pub version: Option<String>,
    /// The judgment client the request this ask sent was put to
    /// ([`Provider::route_fingerprint`], t-53792), read with the provider
    /// before it left; `None` when nothing was sent: a refusal at the door,
    /// the memo's answer.
    pub route: Option<String>,
    /// The code a managed server named its 503 with ([`SERVER_ERROR_CODE`],
    /// t-55423), read from at most [`MAX_REFUSAL_BYTES`] of the body within
    /// [`MAX_REFUSAL_WAIT`]; `None` for every other answer and refusal.
    pub server_error_code: Option<&'static str>,
    /// The wait a rate-limited request's provider asked for, in milliseconds
    /// ([`limit_read`], t-198466): only the duration it parsed, never a word of
    /// the body or a header, and not written onto any row by [`Self::stamp`];
    /// `None` for every other answer and refusal.
    pub retry_after_ms: Option<u64>,
    /// The quotas a rate-limited request's refusal says were met
    /// ([`QUOTA_MET`]); `None` for every other answer and refusal.
    pub quota_met: Option<String>,
}

impl Spent {
    /// Write this ask's account onto `row`: the door's two counts and, when
    /// an answer named one, the version that answered, under the key table's
    /// spelling ([`MODEL`]); and, when a response came back, the HTTP version
    /// it came over ([`HTTP_VERSION`]).
    ///
    /// The one writer of those keys for every seat the window asks — each
    /// seat writes its own words and hands its row here — so a seat cannot
    /// forget the version, and a row nothing answered carries none.
    pub fn stamp(&self, row: &mut Value) {
        stamp_decision_rubric(row, self.decision_rubric);
        let Some(fields) = row.as_object_mut() else {
            return;
        };

        fields.insert(REQUESTS_KEY.to_string(), json!(self.requests));
        fields.insert(REDACTED_LINES_KEY.to_string(), json!(self.redacted_lines));
        fields.insert(
            INPUT_TOKENS.canonical.to_string(),
            json!(if self.requests == 0 {
                Some(0)
            } else {
                self.input_tokens
            }),
        );
        fields.insert(
            "outputTokens".to_string(),
            json!(if self.requests == 0 {
                Some(0)
            } else {
                self.output_tokens
            }),
        );
        if let Some(model) = self.model.as_deref() {
            fields.insert(MODEL.canonical.to_string(), json!(model));
        }
        if let Some(version) = self.version.as_deref() {
            fields.insert(HTTP_VERSION.canonical.to_string(), json!(version));
        }
        if let Some(code) = self.server_error_code {
            fields.insert(SERVER_ERROR_CODE.canonical.to_string(), json!(code));
        }
        if let Some(met) = self.quota_met.as_deref() {
            fields.insert(QUOTA_MET.canonical.to_string(), json!(met));
        }
        stamp_route(row, self.route.as_deref());
    }
}

/// Preserve the evaluation wording identity on every ledger writer.
pub fn stamp_decision_rubric(row: &mut Value, rubric: Option<u32>) {
    if let (Some(fields), Some(rubric)) = (row.as_object_mut(), rubric) {
        fields.insert(
            zerocode_core::jev::builtin::RUBRIC_KEY.to_string(),
            json!(rubric),
        );
    }
}

/// Write the judgment client a request was put to onto `row`, under the key
/// table's spelling ([`CLIENT_ROUTE`], t-53792) — the one writer of that key,
/// for [`Spent::stamp`] and for a seat that copies its account onto its row
/// field by field (`pane_guard`'s guards). A row nothing was sent for names
/// none.
pub fn stamp_route(row: &mut Value, route: Option<&str>) {
    if let (Some(fields), Some(route)) = (row.as_object_mut(), route) {
        fields.insert(CLIENT_ROUTE.canonical.to_string(), json!(route));
    }
}

/// What one question came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// The endpoint's body, or the token of why there is none — a door's
    /// refusal or one of this wire's failure words.
    pub answer: Result<String, String>,
    pub spent: Spent,
    /// The bytes the request carried, `0` when the door refused it.
    pub request_bytes: usize,
    /// What the memo said, when one was asked ([`Wire::ask_remembering`]):
    /// `None` for a question asked without one, or one the door refused
    /// before the memo was reached. When `memo.answered`, `answer` is the
    /// memo's and `spent.requests` is `0`: nothing left the machine.
    pub memo: Option<Memoed>,
    /// How long this call took, from the door to the answer.
    pub waited: Duration,
}

/// Where the key is read from.
#[derive(Clone)]
enum KeySource {
    /// Read already, when the wire was made.
    Read {
        name: String,
        identity: String,
        key: Option<String>,
    },
    /// This machine's keychain, read only when a question is asked — a beat
    /// that builds a wire and asks nothing never touches the keychain.
    Keychain,
}

/// The wire: where the key comes from, the origin, the person's settings
/// file the door reads, and the socket its questions ride.
#[derive(Clone)]
pub struct Wire {
    keys: KeySource,
    base: String,
    /// zo's settings file — the person's own, which the settings pane writes.
    /// Its folder keeps the day's count. `None` when no home resolves, which
    /// consents to nothing.
    settings: Option<PathBuf>,
    /// The window's one socket ([`SOCKET`]); a test points a wire at a socket
    /// of its own (`Wire::on`).
    socket: &'static Socket<reqwest::Client>,
    review_origin: Option<(String, String)>,
}

/// A person's decision's hour files, as the wire hands them to the door
/// ([`door::Hour`]): the bound every decision shares is read from the
/// settings the door reads, as zo's door reads it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DecisionHour<'a> {
    /// The decision's own hour file ([`count::hour_path`] under its id).
    pub(crate) decision: &'a Path,
    /// The most it sends in an hour.
    pub(crate) decision_most: u64,
    /// The hour file every decision shares
    /// ([`zerocode_core::jev::custom::EVERY_DECISION`]).
    pub(crate) every: &'a Path,
}

impl<'a> DecisionHour<'a> {
    /// The hours as the door counts them, with the bound every decision
    /// shares read from `root`, the settings the door reads.
    fn of_the_door(self, root: &Value) -> door::Hour<'a> {
        door::Hour {
            decision: self.decision,
            decision_most: self.decision_most,
            every: self.every,
            every_most: door::custom_hourly_requests(root),
        }
    }
}

/// A key as the wire keeps it: trimmed, and empty is none.
fn trimmed(key: Option<String>) -> Option<String> {
    key.map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
}

impl Wire {
    /// Carry a local session/task name to opted-in review evidence only.
    #[must_use]
    pub(crate) fn for_origin(&self, namespace: &str, origin: &str) -> Self {
        let mut wire = self.clone();
        wire.review_origin = Some((namespace.to_string(), origin.to_string()));
        wire
    }
    /// A wire holding the key `keys` has now. An unreadable keychain and an
    /// empty item are both "no key": nothing is sent either way.
    #[must_use]
    pub fn new(keys: &dyn RouterKeys) -> Self {
        Self::reading(keys, crate::api_routers::zo_settings_path())
    }

    /// The same wire over the settings file `settings` names: the window's is
    /// zo's own ([`Self::new`]); a test names a file of its own, so the
    /// provider the person chose — a local one needs no key — never decides
    /// what the case sees.
    #[must_use]
    pub(crate) fn reading(keys: &dyn RouterKeys, settings: Option<PathBuf>) -> Self {
        let mut wire = Self {
            keys: KeySource::Read {
                name: String::new(),
                identity: String::new(),
                key: None,
            },
            base: base_url(),
            settings,
            socket: &SOCKET,
            review_origin: None,
        };
        if let Ok(provider) = wire.provider() {
            let name = provider.key_env().into_owned();
            let key = if provider.requires_auth {
                trimmed(
                    wire.settings
                        .as_deref()
                        .map_or_else(
                            || crate::typesafe_settings::provider_key(&provider, keys),
                            |path| crate::typesafe_settings::provider_key_at(path, &provider, keys),
                        )
                        .ok()
                        .flatten(),
                )
            } else {
                None
            };
            wire.keys = KeySource::Read {
                name,
                identity: provider.identity(),
                key,
            };
        }
        wire
    }

    /// This machine's wire, reading nothing yet: the keychain when a question
    /// is asked, the settings file when the door or a switch is read.
    /// Unit tests have an empty implicit machine. Cases that ask a server
    /// supply their own keys, settings and socket through `reading` or `at`;
    /// a developer's keyless local provider must never answer a test's turn.
    #[must_use]
    pub fn of_this_machine() -> Self {
        if cfg!(test) {
            Self {
                keys: KeySource::Read {
                    name: String::new(),
                    identity: String::new(),
                    key: None,
                },
                base: base_url(),
                settings: None,
                socket: &SOCKET,
                review_origin: None,
            }
        } else {
            Self {
                keys: KeySource::Keychain,
                base: base_url(),
                settings: crate::api_routers::zo_settings_path(),
                socket: &SOCKET,
                review_origin: None,
            }
        }
    }

    /// A wire pointed at one origin with one key and one settings file — how a
    /// test crosses a real socket, with the origin and the settings passed
    /// rather than read from the environment so two tests never race over it.
    #[cfg(test)]
    #[must_use]
    pub fn at(base: &str, key: &str, settings: Option<PathBuf>) -> Self {
        let mut wire = Self {
            keys: KeySource::Read {
                name: String::new(),
                identity: String::new(),
                key: None,
            },
            base: base.trim().to_string(),
            settings,
            socket: &SOCKET,
            review_origin: None,
        };
        if let Ok(provider) = wire.provider() {
            wire.keys = KeySource::Read {
                name: provider.key_env().into_owned(),
                identity: provider.identity(),
                key: trimmed(Some(key.to_string())),
            };
        }
        wire
    }

    /// This wire, riding `socket` rather than the window's: how a test
    /// watches which connection its own questions ride without another
    /// test's questions moving the socket under it.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn on(mut self, socket: &'static Socket<reqwest::Client>) -> Self {
        self.socket = socket;
        self
    }

    fn socket_for(&self, provider: &Provider) -> &'static Socket<reqwest::Client> {
        if provider.kind == ProviderKind::Local && std::ptr::eq(self.socket, &SOCKET) {
            &LOCAL_SOCKET
        } else {
            self.socket
        }
    }

    fn provider(&self) -> Result<Provider, judgment_provider::Refusal> {
        let provider = self
            .settings
            .as_deref()
            .map_or_else(|| Provider::from_root(&Value::Null), Provider::read)?;
        Ok(self.routed_provider(provider))
    }

    fn routed_provider(&self, mut provider: Provider) -> Provider {
        if provider.kind == ProviderKind::Jev {
            provider.base_url.clone_from(&self.base);
        }
        provider
    }

    fn key_for(&self, provider: &Provider) -> Option<String> {
        if !provider.requires_auth {
            return None;
        }
        let wanted = provider.key_env();
        match &self.keys {
            KeySource::Read {
                name,
                identity,
                key,
            } => (name == wanted.as_ref() && identity == &provider.identity())
                .then(|| key.clone())
                .flatten(),
            KeySource::Keychain => trimmed(
                self.settings
                    .as_deref()
                    .map_or_else(
                        || {
                            crate::typesafe_settings::provider_key(
                                provider,
                                &Keychain::of_this_machine(),
                            )
                        },
                        |path| {
                            crate::typesafe_settings::provider_key_at(
                                path,
                                provider,
                                &Keychain::of_this_machine(),
                            )
                        },
                    )
                    .ok()
                    .flatten(),
            ),
        }
    }

    /// Whether this wire can ask at all.
    #[must_use]
    pub fn armed(&self) -> bool {
        self.provider()
            .is_ok_and(|provider| provider.ready_with_key(self.key_for(&provider).as_deref()))
    }

    /// The person's settings document, read now — `Null` when there is no
    /// file or it does not read, which switches every use off and consents
    /// to nothing.
    #[must_use]
    pub fn settings_root(&self) -> Value {
        self.settings
            .as_deref()
            .and_then(|path| crate::api_routers::read_zo_settings_root(path).ok())
            .map_or(Value::Null, Value::Object)
    }

    /// Whether current global settings still authorize effects in this workspace.
    #[must_use]
    pub(crate) fn permits_workspace_now(&self, workspace: Option<&Path>) -> bool {
        workspace.is_some_and(self.permits_workspaces_now())
    }

    /// [`Self::permits_workspace_now`] for any number of folders, the settings
    /// read once now.
    pub(crate) fn permits_workspaces_now(&self) -> impl Fn(&Path) -> bool {
        let settings = JevSettings::from_root(&self.settings_root()).resolved();
        move |path| settings.enabled && settings.consents(&door::resolved_path(path))
    }

    fn response_is_current(
        &self,
        row: &JevUse,
        workspace: Option<&Path>,
        allowed: &JevSettings,
        mode: zerocode_core::jev::JevMode,
    ) -> bool {
        let root = self.settings_root();
        let settings = JevSettings::from_root(&root).resolved();
        settings.enabled
            && settings.model == allowed.model
            && settings.decisions == allowed.decisions
            && row.mode_in(&root) == mode
            && workspace.is_some_and(|path| settings.consents(&door::resolved_path(path)))
    }

    /// zo's config home: the folder the settings file sits in, where the door
    /// counts the day and a use the window asks keeps its ledger.
    #[must_use]
    pub fn config_home(&self) -> Option<&Path> {
        self.settings.as_deref().and_then(Path::parent)
    }

    /// The file `provider`'s rest is kept in ([`rest`]): in the folder its
    /// ledgers and the day's count live in, which zo reads and writes too.
    fn rest_file(&self, provider: &Provider) -> Option<PathBuf> {
        Some(
            provider
                .evidence_dir(&self.config_home()?.join(count::REQUESTS_DIR))
                .join(rest::FILE),
        )
    }

    /// Whether the provider `root`, the settings the door has read, selects
    /// asked for quiet that has not passed, and `row` is a seat it holds:
    /// every seat but the walk's ([`rest::held_until`]).
    fn rest_holds(&self, row: &JevUse, root: &Value) -> bool {
        Provider::from_root(root)
            .ok()
            .map(|provider| self.routed_provider(provider))
            .and_then(|provider| self.rest_file(&provider))
            .is_some_and(|file| {
                rest::held_until(&file, row, crate::usage_runtime::epoch_ms_now()).is_some()
            })
    }

    /// Ask the door about one request of `row`'s, its facts read now: the
    /// person's settings, the workspace, the day's count — and, for a
    /// person's decision, its two hours ([`door::pass_within_the_hour`]),
    /// which keep no memo: a decision's every answer is a request its hours
    /// count. A seat the provider's rest holds is refused `resting` after the
    /// door's own questions and before anything is counted.
    fn pass(
        &self,
        row: &JevUse,
        key: bool,
        workspace: Option<&Path>,
        body: Value,
        memo: Option<Memo<'_>>,
        hour: Option<DecisionHour<'_>>,
    ) -> Result<(Passed, JevSettings, zerocode_core::jev::JevMode), Refused> {
        let root = self.settings_root();
        let settings = JevSettings::from_root(&root).resolved();
        let workspace = workspace.map(door::resolved_path);
        let requests = self
            .config_home()
            .map(|home| count::requests_path(home, &today()))
            .unwrap_or_default();
        let ask = |asking: &door::Asking<'_>| {
            let cleared = door::may_send(row, asking, body)?;
            if !row.mode_in(&root).asks() {
                Err(Refused::Off)
            } else if self.rest_holds(row, &root) {
                Err(Refused::Resting)
            } else {
                Ok(cleared)
            }
        };
        match hour {
            None => {
                door::pass_remembering(ask, key, &settings, workspace.as_deref(), &requests, memo)
            }
            Some(hour) => door::pass_within_the_hour(
                ask,
                key,
                &settings,
                workspace.as_deref(),
                &requests,
                hour.of_the_door(&root),
            )
            .map(|cleared| Passed {
                cleared,
                memo: None,
            }),
        }
        .map(|mut passed| {
            if zerocode_core::jev::promote::label_drafts_wanted(&root)
                && let (Some(home), Some(workspace)) = (self.config_home(), workspace.as_deref())
            {
                passed.cleared = passed.cleared.with_review(home, row, workspace);
                if let Some((namespace, origin)) = &self.review_origin {
                    passed.cleared = passed.cleared.with_review_origin(namespace, origin);
                }
            }
            (passed, settings, row.mode_in(&root))
        })
    }

    /// Open the endpoint's connection ahead of the first question, off the
    /// caller's thread: a walk's first look takes longer than a handshake,
    /// and a first ask that pays DNS, TCP and TLS on top of the answer ran
    /// past its 1,500 ms deadline on the bench (round 1: 1,504 ms refused,
    /// rounds 2–10: p50 280 ms — 2026-09-21, §2 of
    /// docs/design/jev-seats-accuracy-wave-20260921.md). No key is sent: the
    /// request is a bare GET of the base, whose answer is thrown away; what
    /// it leaves behind is a pooled socket the POST reuses. Without a key
    /// nothing is sent, as nothing would be asked.
    ///
    /// Called from every door a walk may start behind ([`warm_for_walks`]),
    /// so most calls find the socket an earlier door left and send nothing:
    /// the pool's own idle window decides (`warm_due`). The key is read
    /// before that window is touched, so a keyless window — which sends
    /// nothing — also remembers nothing, and the first warm-up after a key
    /// is finally typed is not skipped as though it had already run.
    pub fn warm(&self) {
        use zerocode_core::jev::WALK_USES;

        // Boot and pane opens are speculative. Read the switch, consent
        // and screen modes before consulting the keychain or socket pool.
        let root = self.settings_root();
        let settings = JevSettings::from_root(&root);
        if !settings.enabled
            || settings.workspaces.is_empty()
            || settings.daily_requests == Some(0)
            || !WALK_USES.iter().any(|seat| seat.mode_in(&root).asks())
        {
            return;
        }
        let Ok(provider) = Provider::from_root(&root) else {
            return;
        };
        let provider = self.routed_provider(provider);
        if !provider.ready_with_key(self.key_for(&provider).as_deref()) {
            return;
        }
        let socket = self.socket_for(&provider);
        let Some(lent) = socket.lend() else {
            return;
        };
        let base = provider.base_url;
        if !warm_due(&base) {
            return;
        }
        tauri::async_runtime::spawn(async move {
            let warmed = lent
                .client
                .get(&base)
                .timeout(ACTION_WARM_TIMEOUT)
                .send()
                .await;
            // A warm-up nothing came back for would leave the next question
            // a socket that may have gone quiet under it.
            if warmed.is_err() {
                let_go(socket, &lent, &base);
            }
        });
    }

    /// One question of `row`'s about words from `workspace`, whole: the door,
    /// then one POST of the door's bytes bounded by `deadline`. Blocks — a
    /// caller that must not wait asks from a thread of its own.
    #[must_use]
    pub fn ask(
        &self,
        row: &JevUse,
        workspace: Option<&Path>,
        body: Value,
        deadline: Duration,
    ) -> Asked {
        self.ask_remembering(row, workspace, body, deadline, None)
    }

    /// [`Self::ask`], with a memo between the door and the socket
    /// ([`door::pass_remembering`], t-6132): the door's four questions, then
    /// the lookup of the cleared bytes, then — for a hit under a seat that
    /// may answer from it — the memo's answer with no request sent and none
    /// counted; otherwise one POST as ever, with what the memo held riding
    /// beside the answer so the caller can compare the two and remember the
    /// fresh one ([`memo::remember`]).
    #[must_use]
    pub fn ask_remembering(
        &self,
        row: &JevUse,
        workspace: Option<&Path>,
        body: Value,
        deadline: Duration,
        memo: Option<Memo<'_>>,
    ) -> Asked {
        self.ask_through_the_door(row, workspace, body, deadline, memo, None)
    }

    /// One request of a person's decision (t-106308): [`Self::ask`] through
    /// the door zo's decisions pass ([`door::pass_within_the_hour`]) — the
    /// decision's own hour and the hour every decision shares counted in the
    /// files zo counts them in, beside the day. Blocks like [`Self::ask`].
    #[must_use]
    pub(crate) fn ask_within_the_hour(
        &self,
        row: &JevUse,
        workspace: Option<&Path>,
        body: Value,
        deadline: Duration,
        hour: DecisionHour<'_>,
    ) -> Asked {
        self.ask_through_the_door(row, workspace, body, deadline, None, Some(hour))
    }

    /// Whether `hour` is full now, by the door's own rule
    /// ([`door::Hour::is_full`]) with the bound the settings hold: a refusal
    /// of an hour that repeats until it ends, not a busy lock's.
    #[must_use]
    pub(crate) fn hour_is_full(&self, hour: DecisionHour<'_>) -> bool {
        hour.of_the_door(&self.settings_root()).is_full()
    }

    fn ask_through_the_door(
        &self,
        row: &JevUse,
        workspace: Option<&Path>,
        body: Value,
        deadline: Duration,
        memo: Option<Memo<'_>>,
        hour: Option<DecisionHour<'_>>,
    ) -> Asked {
        let began = Instant::now();
        let deadline = began + deadline;
        let refused = |refusal: Refused| Asked {
            answer: Err(refusal.token().to_string()),
            spent: Spent::default(),
            request_bytes: 0,
            memo: None,
            waited: began.elapsed(),
        };
        let provider = match self.provider() {
            Ok(provider) => provider,
            Err(reason) => {
                return Asked {
                    answer: Err(reason.token().to_string()),
                    spent: Spent::default(),
                    request_bytes: 0,
                    memo: None,
                    waited: began.elapsed(),
                };
            }
        };
        let route = provider.route_fingerprint();
        let key = self.key_for(&provider);
        let passed = match self.pass(
            row,
            provider.ready_with_key(key.as_deref()),
            workspace,
            body,
            memo,
            hour,
        ) {
            Ok(passed) => passed,
            Err(refusal) => return refused(refusal),
        };
        let (Passed { cleared, memo }, allowed, mode) = passed;
        if allowed.model != provider.identity() {
            return refused(Refused::SettingsChanged);
        }
        let decision_rubric = cleared.decision_rubric();
        let request_bytes = cleared.bytes().len();
        let redacted_lines = cleared.withheld_lines();
        if let Some(remembered) = memo
            .as_ref()
            .filter(|memoed| memoed.answered)
            .and_then(|memoed| memoed.recalled.as_ref())
        {
            return Asked {
                answer: if self.response_is_current(row, workspace, &allowed, mode) {
                    Ok(remembered.answer.clone())
                } else {
                    Err(Refused::SettingsChanged.token().to_string())
                },
                spent: Spent {
                    decision_rubric,
                    requests: 0,
                    redacted_lines,
                    input_tokens: Some(0),
                    output_tokens: Some(0),
                    // The version that gave the remembered answer, read off
                    // the body the memo kept whole.
                    model: answered_by(&remembered.answer),
                    version: None,
                    route: None,
                    server_error_code: None,
                    retry_after_ms: None,
                    quota_met: None,
                },
                request_bytes,
                memo,
                waited: began.elapsed(),
            };
        }
        // Every caller is sync — a walk drives sync roads, a question asked
        // off the beat has a thread of its own — and blocks on the window's
        // runtime the same way.
        let review = cleared.prepare_review();
        let prepared = match provider.prepare(cleared.into_bytes()) {
            Ok(prepared) => prepared,
            Err(reason) => {
                return Asked {
                    answer: Err(reason.token().to_string()),
                    spent: Spent {
                        decision_rubric,
                        redacted_lines,
                        ..Spent::default()
                    },
                    request_bytes,
                    memo,
                    waited: began.elapsed(),
                };
            }
        };
        let request_bytes = prepared.body.len();
        let mut server_error_code = None;
        let mut limit = LimitRead::default();
        let (answer, version, attempted) = tauri::async_runtime::block_on(self.send_once(
            &provider,
            key.as_deref(),
            prepared,
            deadline,
            &mut server_error_code,
            &mut limit,
        ));
        if let Some(file) = self.rest_file(&provider) {
            // A rest that cannot be written leaves the seats asking as before.
            let _ = rest::note(
                &file,
                crate::usage_runtime::epoch_ms_now(),
                answer.is_ok(),
                limit.retry_after_ms,
            );
        }
        if let (Some(review), Ok(body)) = (review, &answer)
            && let Ok(response) = serde_json::from_str::<Value>(body)
        {
            let at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| {
                    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
                });
            let _ = review.finish(&response, at);
        }
        let usage = answer
            .as_deref()
            .ok()
            .and_then(|body| serde_json::from_str::<Value>(body).ok())
            .and_then(|body| body.get("usage").cloned());
        let spent = Spent {
            decision_rubric,
            requests: u32::from(attempted),
            redacted_lines,
            input_tokens: usage
                .as_ref()
                .and_then(|usage| usage.get("input_tokens"))
                .and_then(Value::as_u64),
            output_tokens: usage
                .as_ref()
                .and_then(|usage| usage.get("output_tokens"))
                .and_then(Value::as_u64),
            model: answer.as_deref().ok().and_then(answered_by),
            version,
            route: attempted.then_some(route),
            server_error_code,
            retry_after_ms: limit.retry_after_ms,
            quota_met: limit.quota_met,
        };
        // Keep the actual wire usage even when a late reply loses permission.
        let answer = if answer.is_ok() && !self.response_is_current(row, workspace, &allowed, mode)
        {
            Err(Refused::SettingsChanged.token().to_string())
        } else {
            answer
        };
        Asked {
            answer,
            spent,
            request_bytes,
            memo,
            waited: began.elapsed(),
        }
    }

    /// One check's questions — words no person wrote — put to `candidate`,
    /// which the settings need not select yet, with the `key` its own
    /// endpoint keeps. The door's key check reads the person's switch and the
    /// day's budget now and counts the request as it counts every request it
    /// clears; the bytes it clears name the candidate's model rather than the
    /// selected one's, and ride the one POST every question rides. Nothing is
    /// remembered and no setting moves. Blocks like [`Self::ask`].
    pub(crate) fn ask_candidate(
        &self,
        candidate: &Provider,
        key: Option<&str>,
        body: &Value,
        deadline: Duration,
    ) -> Result<String, String> {
        let deadline = Instant::now() + deadline;
        let mut candidate = candidate.clone();
        if candidate.kind == ProviderKind::Jev {
            candidate.base_url.clone_from(&self.base);
        }
        let mut settings = JevSettings::from_root(&self.settings_root());
        settings.model = candidate.identity();
        let requests = self
            .config_home()
            .map(|home| count::requests_path(home, &today()))
            .unwrap_or_default();
        let cleared = door::pass(
            |asking| door::may_check_key(asking, body),
            candidate.ready_with_key(key),
            &settings,
            None,
            &requests,
        )
        .map_err(|refused| refused.token().to_string())?;
        let prepared = candidate
            .prepare(cleared.into_bytes())
            .map_err(|reason| reason.token().to_string())?;
        tauri::async_runtime::block_on(self.ask_once(&candidate, key, prepared, deadline)).0
    }

    /// One call carrying the door's bytes, bounded whole by `deadline`: the
    /// endpoint's body or the word it failed with, and the HTTP version the
    /// response came back on — `None` when none came back.
    async fn ask_once(
        &self,
        provider: &Provider,
        key: Option<&str>,
        prepared: Prepared,
        deadline: Instant,
    ) -> (Result<String, String>, Option<String>) {
        let (answer, version, _) = self
            .send_once(
                provider,
                key,
                prepared,
                deadline,
                &mut None,
                &mut LimitRead::default(),
            )
            .await;
        (answer, version)
    }

    async fn send_once(
        &self,
        provider: &Provider,
        key: Option<&str>,
        mut prepared: Prepared,
        deadline: Instant,
        server_error_code: &mut Option<&'static str>,
        limit: &mut LimitRead,
    ) -> (Result<String, String>, Option<String>, bool) {
        if Instant::now() >= deadline {
            return (Err(TIMEOUT.to_string()), None, false);
        }
        let Some(lent) = self.socket_for(provider).lend() else {
            return (Err(TRANSPORT.to_string()), None, false);
        };
        let url = provider.request_url();
        // Key/consent checks, runtime startup and client construction spend
        // this call's budget too; the socket never starts a fresh deadline.
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return (Err(TIMEOUT.to_string()), None, false);
        };
        let request = lent
            .client
            .post(&url)
            .timeout(remaining)
            .header("Content-Type", "application/json")
            .body(std::mem::take(&mut prepared.body));
        let request = if provider.kind == ProviderKind::Local {
            request.header(
                judgment_provider::DEADLINE_HEADER,
                remaining.as_millis().to_string(),
            )
        } else {
            request
        };
        let request = if let Some(connection) = &provider.connection {
            let mut request = request;
            let user_agent = if connection
                .headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("User-Agent"))
            {
                None
            } else {
                connection.user_agent.clone().or_else(|| {
                    crate::api_routers::presented_user_agent(
                        connection.client_fingerprint.as_deref(),
                        Some(&connection.headers),
                    )
                })
            };
            if let Some(user_agent) = user_agent {
                request = request.header("User-Agent", user_agent);
            }
            for (name, value) in &connection.headers {
                request = request.header(name, value);
            }
            if let Some(key) = key {
                let (header, value) = provider.auth_header_for(key);
                request = request.header(header, value);
            }
            request
        } else if let Some(key) = key {
            let (header, value) = provider.auth_header_for(key);
            request.header(header, value)
        } else {
            request
        };
        let sent = request.send().await;
        let mut answer = match sent {
            Ok(answer) => answer,
            Err(err) => return (Err(self.unanswered(&lent, &err, provider)), None, true),
        };
        let version = Some(version_word(answer.version()));
        let status = answer.status();
        if !status.is_success() {
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                *limit = limit_read(answer, deadline).await;
            } else if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
                *server_error_code = refusal_read(answer, deadline).await.code;
            } else if status == reqwest::StatusCode::BAD_GATEWAY
                && provider.kind == ProviderKind::Local
                && let Some(refusal) = refusal_read(answer, deadline).await.refusal
            {
                return (Err(refusal.to_string()), version, true);
            }
            return (Err(token_for(status.as_u16())), version, true);
        }
        let mut bytes = Vec::new();
        loop {
            let chunk = match answer.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(error) => {
                    return (Err(self.unanswered(&lent, &error, provider)), version, true);
                }
            };
            if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
                return (
                    Err(judgment_provider::Refusal::TooLarge.token().to_string()),
                    version,
                    true,
                );
            }
            bytes.extend_from_slice(&chunk);
        }
        (
            provider
                .decode(&prepared, bytes)
                .map_err(|reason| reason.token().to_string()),
            version,
            true,
        )
    }

    /// The word a question nothing came back for is refused with — its
    /// deadline passed or its socket broke — having let go of the client it
    /// rode, so the question after it opens a connection of its own. A
    /// status, any status, is an answer from the server and never lands here.
    fn unanswered(
        &self,
        lent: &Lent<reqwest::Client>,
        err: &reqwest::Error,
        provider: &Provider,
    ) -> String {
        let_go(self.socket_for(provider), lent, &provider.base_url);
        failure(err)
    }
}

/// Open the socket a walk's first question will ride, from a door the walk
/// has not reached yet: the window's boot, a browser pane, a device stream.
///
/// A walk's own judge warms the wire too (`errand::live::LiveJudge::new`),
/// and after a restart that is too late: the first look of the first walk is
/// 100–300 ms and the handshake it would have to hide is longer, so on the
/// installed 1.1.9 that first question cost 554 ms against the 242–290 ms of
/// the ones behind it (§2.2 of
/// docs/design/jev-seats-accuracy-wave-20260921.md). The doors below open
/// long before a walk is asked for, and what they call is the judge's own
/// warm-up through the judge's own wire — one warm-up in the window, not a
/// second kind of one.
///
/// On a thread of its own, because the key comes from the keychain through
/// the `security` command (`accounts::read_keychain_service`) — a process
/// spawn — and a door that waits on one has turned a warm-up into a delay.
pub fn warm_for_walks() {
    warm_off_thread(Wire::of_this_machine());
}

/// The body every door walks, with the wire handed in rather than read from
/// this machine, so a test can point the same road at a loopback endpoint.
fn warm_off_thread(wire: Wire) {
    std::thread::spawn(move || wire.warm());
}

/// The origins warmed in the last [`POOL_IDLE`], and when ([`warm_due`]).
static WARMED: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

/// Whether a warm-up to `origin` would buy anything, and a record that it is
/// about to if it would.
///
/// The pool keeps an idle socket for [`POOL_IDLE`]; a second warm-up inside
/// that window pays a request for a connection the client already holds, and
/// a window whose boot, browser pane and device stream all open within a
/// minute would pay it three times. Keyed by origin because the pool is
/// keyed by origin — a socket opened to one endpoint is no help to another,
/// which is what the test override points the wire at. A row older than the
/// window names a socket the pool has already dropped and is dropped with
/// it, so this holds one row per origin warmed in the last [`POOL_IDLE`]; a
/// client let go takes its pool with it, and the row with the pool
/// ([`let_go`]).
fn warm_due(origin: &str) -> bool {
    let mut warmed = WARMED.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    warmed.retain(|(_, at)| now.duration_since(*at) < POOL_IDLE);
    if warmed.iter().any(|(seen, _)| seen == origin) {
        return false;
    }
    warmed.push((origin.to_string(), now));
    true
}

/// Let go of `lent`'s client after a request on it that nothing came back
/// for (`jev_socket`, t-13199): over HTTP/2 the pool would otherwise hand the
/// very connection that went quiet to every question behind it. The pool goes
/// with the client, and `origin`'s warm-up record with the pool, so the next
/// door warms the origin again. A client another failure already let go is
/// left to the one that replaced it, and the record to that one's warm-up.
fn let_go(socket: &Socket<reqwest::Client>, lent: &Lent<reqwest::Client>, origin: &str) {
    if socket.unanswered(lent) {
        WARMED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(seen, _)| seen != origin);
    }
}

/// The one socket every question the window asks goes through: its client's
/// connection pool keeps the endpoint's TLS session alive between asks, so a
/// walk's second question rides the first's socket instead of opening its
/// own. A client per ask was a handshake per ask — see §2 of
/// docs/design/jev-seats-accuracy-wave-20260921.md for the bench that timed
/// both on the same look. A question nothing came back for lets the client
/// go ([`let_go`]), and the next one opens a connection of its own. No client
/// at all, one that cannot be built, is refused as `transport`.
static SOCKET: Socket<reqwest::Client> = Socket::new(built);
static LOCAL_SOCKET: Socket<reqwest::Client> = Socket::new(local_built);

/// A client as the wire's socket builds one. Its idle window is
/// [`POOL_IDLE`], named rather than inherited so a warm-up can be skipped on
/// the same number the socket lives by.
fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .pool_idle_timeout(POOL_IDLE)
        .redirect(reqwest::redirect::Policy::none())
}

fn built() -> Option<reqwest::Client> {
    builder().build().ok()
}

fn local_built() -> Option<reqwest::Client> {
    builder().no_proxy().build().ok()
}

/// An HTTP version as a row keeps it: the `http` crate's own spelling
/// (`HTTP/1.1`, `HTTP/2.0`).
pub(crate) fn version_word(version: reqwest::Version) -> String {
    format!("{version:?}")
}

/// The word a request that never answered is refused with.
fn failure(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        TIMEOUT.to_string()
    } else {
        TRANSPORT.to_string()
    }
}

/// The local day, on this machine's clock, a request is counted in — the
/// door's, and the dashboard's count of it (`typesafe_settings::read_day`).
pub(crate) fn today() -> String {
    let (now_ms, offset_minutes) = local_now();
    count::day_of(now_ms, offset_minutes)
}

/// The local hour and day a person's decision asked at `now_ms` is held
/// quiet against ([`zerocode_core::jev::custom::quiet::Now`]), on the clock
/// [`today`] reads.
pub(crate) fn quiet_now_at(now_ms: i64) -> zerocode_core::jev::custom::quiet::Now {
    zerocode_core::jev::custom::quiet::Now::at(now_ms, local_offset_minutes())
}

/// The local day a person's decision counts what its words left out in at
/// `now_ms` ([`count::count_left_out`]), on the clock [`today`] reads.
pub(crate) fn day_at(now_ms: i64) -> String {
    count::day_of(now_ms, local_offset_minutes())
}

/// The local hour a person's decision's request is counted in at `now_ms`
/// ([`count::hour_of`]), on the clock [`today`] reads.
pub(crate) fn hour_at(now_ms: i64) -> String {
    count::hour_of(now_ms, local_offset_minutes())
}

/// Now, in Unix milliseconds, and the local clock's offset from UTC in
/// minutes.
fn local_now() -> (i64, i32) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        });
    (now_ms, local_offset_minutes())
}

/// The local clock's offset from UTC, in minutes.
fn local_offset_minutes() -> i32 {
    i32::try_from(crate::automation_runtime::local_offset_secs() / 60).unwrap_or(0)
}

pub(crate) mod latest;
mod standing;

#[cfg(test)]
pub(crate) mod tests;
