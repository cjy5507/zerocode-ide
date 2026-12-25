//! How long the conversation's prompt cache lives, and how many times an idle
//! conversation touches it to keep it — chosen per model from this machine's
//! own request ledger and the model's list prices, never written down.
//!
//! Anthropic offers a marker two lifetimes, five minutes and an hour, and
//! bills writing at 1.25× and 2× input (the price table's
//! `cache_write_5m_rate` / `cache_write_1h_rate`). A read refreshes the entry
//! at the read price, the row's own multiple of input — 0.05× on Opus 5.5 and
//! Sonnet 5.5, 0.025× on Fable 5.1, the table's 0.1× on a row that names no
//! multiple of its own — and the lifetime runs from the start of the
//! request that last wrote or read it (platform.claude.com prompt-caching and
//! pricing pages, read 2026-10-28). So there are three ways to carry a
//! conversation across a person's pause, and which is cheapest depends on two
//! things only the machine knows:
//!
//! * the pauses themselves — how often a turn waits five minutes, twenty, an
//!   hour, or for ever (the conversation ended), and how large the prefix
//!   waiting is;
//! * how much a request writes that any lifetime would write, because the
//!   hour's premium lands on every write, not only on the ones a pause
//!   follows.
//!
//! The three: let a five-minute entry go (a pause past it rewrites the whole
//! prefix); write every entry for an hour (the premium on every write); or
//! keep the five-minute entry and, while the conversation is idle, re-send
//! its last request with `max_tokens: 0` just before the entry would expire
//! — a *refresh*, billed as a cache read of the prefix and nothing else.
//! [`cheapest_plan`] prices every lifetime with every refresh count against
//! the recorded pauses and keeps the cheapest. On this machine's fourteen
//! days to 2026-10-28 (53,192 foreground Anthropic requests, Opus 5.5 rates)
//! the lifetime-dependent part of a request's input cost came to 7,409
//! input-token equivalents with no refresh, 12,307 with the hour, and 2,727
//! with five minutes and up to ten refreshes. Another machine's pauses or
//! another model's prices can choose differently; nothing here assumes the
//! answer.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::types::CacheControl;

/// A lifetime Anthropic's prompt cache offers a `cache_control` marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CacheTtl {
    /// The provider's default, written at the cheaper rate.
    #[default]
    FiveMinutes,
    /// Survives a longer pause, written at the dearer rate.
    OneHour,
}

impl CacheTtl {
    /// Every lifetime the provider offers, shortest first — the order a tie
    /// is broken in.
    pub const ALL: [Self; 2] = [Self::FiveMinutes, Self::OneHour];

    /// The provider's `ttl` spelling, which a setting and the ledger's `ttl`
    /// column use too.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::FiveMinutes => "5m",
            Self::OneHour => "1h",
        }
    }

    /// The lifetime a label names, `None` for anything else.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|ttl| ttl.label().eq_ignore_ascii_case(label.trim()))
    }

    /// How long an entry lives after the start of the request that last
    /// wrote or read it.
    #[must_use]
    pub const fn lifetime(self) -> Duration {
        match self {
            Self::FiveMinutes => Duration::from_secs(5 * 60),
            Self::OneHour => Duration::from_secs(60 * 60),
        }
    }

    /// The marker that asks for this lifetime.
    #[must_use]
    pub fn cache_control(self) -> CacheControl {
        match self {
            Self::FiveMinutes => CacheControl::ephemeral(),
            Self::OneHour => CacheControl::ephemeral_1h(),
        }
    }
}

/// How long before an entry would expire a refresh is sent.
///
/// The lifetime runs from the start of the request the provider received, and
/// the refresh is timed from the moment this client sent the last request —
/// a little earlier — so the margin only has to cover the refresh's own way
/// to the provider: connection setup and one slow round trip. Thirty seconds
/// is a tenth of the shorter lifetime: an early refresh costs that tenth more
/// refreshes, a late one costs the whole prefix rewritten.
pub const REFRESH_LEAD: Duration = Duration::from_secs(30);

/// How many more times a refresh that met a passing failure — a rate limit,
/// an overloaded or failing server, a dropped connection — is sent before its
/// pause is let go. One such failure used to end the pause's refreshes, and
/// the person who came back paid for the whole prefix to be written again.
pub const REFRESH_RETRIES: u32 = 2;

/// The wait before each of those. The first try goes out [`REFRESH_LEAD`]
/// before the entry would expire, so two more five seconds apart still reach
/// the provider inside its lifetime.
pub const REFRESH_RETRY_AFTER: Duration = Duration::from_secs(5);

/// A conversation's last cache touch on the monotonic and the wall clock, and
/// the lifetime its markers asked for.
type ConversationTouch = (Instant, SystemTime, CacheTtl);

/// When each foreground conversation last touched its cache entry — the
/// request that wrote or read it, or a refresh after it — by session id.
fn conversation_touches() -> &'static Mutex<HashMap<String, ConversationTouch>> {
    static TOUCHES: OnceLock<Mutex<HashMap<String, ConversationTouch>>> = OnceLock::new();
    TOUCHES.get_or_init(Mutex::default)
}

/// Note that `session_id`'s conversation touched its cache entry `at` (`wall`
/// on the wall clock), under markers that ask for `ttl`. The foreground client
/// notes each request it sends and each refresh that goes.
pub fn note_conversation_touch(session_id: &str, at: Instant, wall: SystemTime, ttl: CacheTtl) {
    conversation_touches()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(session_id.to_string(), (at, wall, ttl));
}

/// Whether an entry touched at `touched` on the wall clock has outlived `ttl`
/// by `now`. The monotonic clock stops while the Mac sleeps and the provider's
/// lifetime does not, so after a wake only the wall clock tells the entry's
/// age. A wall clock set back reads as no age.
#[must_use]
pub fn outlived_on_the_wall_clock(touched: SystemTime, now: SystemTime, ttl: CacheTtl) -> bool {
    now.duration_since(touched).is_ok_and(|age| age > ttl.lifetime())
}

/// Whether `session_id`'s conversation entry has expired: its last touch in
/// this process is older than the lifetime it was written for, so the next
/// request writes the whole prefix again whatever else changes, and a change
/// that rewrites the cache — a trim — costs nothing more then. `false` when
/// this process never touched the conversation: after a restart its entry may
/// still be alive.
#[must_use]
pub fn conversation_cache_expired(session_id: &str) -> bool {
    conversation_cache_expired_at(session_id, Instant::now(), SystemTime::now())
}

fn conversation_cache_expired_at(session_id: &str, now: Instant, wall_now: SystemTime) -> bool {
    conversation_touches()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session_id)
        .is_some_and(|(at, wall, ttl)| {
            now.saturating_duration_since(*at) > ttl.lifetime()
                || outlived_on_the_wall_clock(*wall, wall_now, *ttl)
        })
}

/// One model's cache prices, each a multiple of its input rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CacheRates {
    pub read: f64,
    pub five_minute_write: f64,
    pub one_hour_write: f64,
}

impl CacheRates {
    /// The price table's rates for an Anthropic model, `None` for a model no
    /// row prices — nothing is planned for a price nobody wrote down.
    #[must_use]
    pub fn for_anthropic_model(model: &str) -> Option<Self> {
        let (read, five_minute_write, one_hour_write) = model_prices::cache_multipliers(model)?;
        Some(Self {
            read,
            five_minute_write,
            one_hour_write,
        })
    }

    /// Writing an entry that lives `ttl`.
    #[must_use]
    pub fn write(self, ttl: CacheTtl) -> f64 {
        match ttl {
            CacheTtl::FiveMinutes => self.five_minute_write,
            CacheTtl::OneHour => self.one_hour_write,
        }
    }
}

/// One recorded request of a conversation, and the pause before the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleGap {
    /// Start to start, or `None` when no request followed: the conversation
    /// ended, so whatever kept its cache alive was spent for nothing.
    pub until_next: Option<Duration>,
    /// The prefix the next request could read back: this request's input.
    pub prefix_tokens: u64,
    /// What this request wrote that any lifetime would have written — its
    /// new content, not a rewrite an expiry forced.
    pub written_tokens: u64,
    /// The conversation ended and no refresh was spent on it.
    pub ended_unkept: bool,
}

/// The recorded pauses, arranged so the expected cost of a plan is a handful
/// of lookups rather than a pass over every request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IdleProfile {
    requests: u64,
    written_tokens: u64,
    /// Prefix waiting on a conversation that never came back.
    ended_prefix_tokens: u64,
    /// The part of it that refreshes were spent on.
    ended_kept_tokens: u64,
    /// The pauses that did end, longest first, with the running sum of their
    /// prefixes: `returned[i].1` is the prefix of every pause at least as
    /// long as `returned[i].0`.
    returned: Vec<(Duration, u64)>,
}

impl IdleProfile {
    #[must_use]
    pub fn new(gaps: impl IntoIterator<Item = IdleGap>) -> Self {
        let mut profile = Self::default();
        let mut returned = Vec::new();
        for gap in gaps {
            profile.requests += 1;
            profile.written_tokens += gap.written_tokens;
            if let Some(pause) = gap.until_next {
                returned.push((pause, gap.prefix_tokens));
            } else {
                profile.ended_prefix_tokens += gap.prefix_tokens;
                if !gap.ended_unkept {
                    profile.ended_kept_tokens += gap.prefix_tokens;
                }
            }
        }
        returned.sort_unstable_by(|left, right| right.0.cmp(&left.0));
        let mut running = 0;
        for entry in &mut returned {
            running += entry.1;
            entry.1 = running;
        }
        profile.returned = returned;
        profile
    }

    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requests
    }

    /// The prefix of every returned pause longer than `elapsed`.
    fn returned_beyond(&self, elapsed: Duration) -> u64 {
        note_lookup();
        let longer = self.returned.partition_point(|(pause, _)| *pause > elapsed);
        longer.checked_sub(1).map_or(0, |last| self.returned[last].1)
    }

    /// The longest pause anyone came back from.
    fn longest_return(&self) -> Duration {
        self.returned.first().map_or(Duration::ZERO, |(pause, _)| *pause)
    }
}

/// What the conversation's cache does: the lifetime its markers ask for, and
/// how many refreshes an idle conversation gets before its entry is let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CachePlan {
    pub ttl: CacheTtl,
    pub refreshes: u32,
}

impl CachePlan {
    /// The pause between one touch of the entry and the refresh after it.
    #[must_use]
    pub fn refresh_every(self) -> Duration {
        refresh_every(self.ttl)
    }
}

fn refresh_every(ttl: CacheTtl) -> Duration {
    ttl.lifetime().saturating_sub(REFRESH_LEAD)
}

/// What the `refresh`-th refresh of a conversation reads back, summed over
/// the profile: the prefix of every pause that outlasted it, and `ended`, that
/// of the conversations that never came back.
fn refresh_reads(profile: &IdleProfile, every: Duration, refresh: u32, ended: u64) -> u64 {
    profile.returned_beyond(every * refresh) + ended
}

/// The expected lifetime-dependent input cost of one request under `ttl` with
/// up to `refreshes` refreshes, in input-token equivalents: its writes at the
/// lifetime's rate, the refreshes a pause outlasts, and the rewrite past the
/// last one. `reads` is what those refreshes read back — the sum of
/// [`refresh_reads`] over `1..=refreshes` — handed in so a search over
/// refresh counts carries it forward instead of adding it up from the first
/// refresh again for every count it tries.
fn plan_cost(rates: CacheRates, profile: &IdleProfile, ttl: CacheTtl, refreshes: u32, reads: u64) -> f64 {
    let expired = profile.returned_beyond(refresh_every(ttl) * refreshes + ttl.lifetime());
    let total = rates.write(ttl) * as_f64(profile.written_tokens)
        + rates.read * as_f64(reads)
        + (rates.write(ttl) - rates.read) * as_f64(expired);
    total / as_f64(profile.requests.max(1))
}

/// A token count as a float. Counts stay far below 2^52, where a float holds
/// every integer exactly, so nothing is lost.
#[allow(clippy::cast_precision_loss)]
fn as_f64(count: u64) -> f64 {
    count as f64
}

/// The fewest refreshes at `ttl` that cost the least over `profile`. No
/// refresh past the longest pause anyone came back from can save anything,
/// so the search stops there. A conversation that never came back counts
/// against them where refreshes were spent on it.
#[must_use]
pub fn cheapest_refreshes(rates: CacheRates, profile: &IdleProfile, ttl: CacheTtl) -> u32 {
    cheapest_refreshes_with_cost(rates, profile, ttl, profile.ended_kept_tokens).0
}

fn cheapest_refreshes_with_cost(rates: CacheRates, profile: &IdleProfile, ttl: CacheTtl, ended: u64) -> (u32, f64) {
    let every = refresh_every(ttl);
    let reach = profile.longest_return().saturating_sub(ttl.lifetime());
    let most = u32::try_from(reach.as_nanos().div_ceil(every.as_nanos().max(1))).unwrap_or(u32::MAX);
    // One pass: each count's reads are the count before it plus one more
    // refresh. Summed from the first refresh for every count, a pause of some
    // days (hundreds of refreshes at the short lifetime) cost the square of
    // that in lookups — on the way into every turn, and at every refresh wake.
    let mut reads = 0_u64;
    let mut best = (0, plan_cost(rates, profile, ttl, 0, reads));
    for refreshes in 1..=most {
        reads += refresh_reads(profile, every, refreshes, ended);
        let cost = plan_cost(rates, profile, ttl, refreshes, reads);
        if cost < best.1 {
            best = (refreshes, cost);
        }
    }
    best
}

/// The cheapest plan over `profile` among `ttls`, with refreshes when
/// `refresh` allows them. A tie keeps the earlier lifetime and the fewer
/// refreshes, so an empty profile plans the provider's default and no
/// refresh at all.
///
/// The lifetimes are compared with every conversation that never came back
/// counting against the refreshes, for these are credited with every pause
/// that did end, also where the program was closed and sent none. Without that
/// weight the short lifetime would win for somebody who closes a conversation
/// and opens it again within the hour, and each return would write it anew.
#[must_use]
pub fn cheapest_plan(rates: CacheRates, profile: &IdleProfile, ttls: &[CacheTtl], refresh: bool) -> CachePlan {
    let mut best: Option<(CacheTtl, f64)> = None;
    for &ttl in ttls {
        let cost = if refresh {
            cheapest_refreshes_with_cost(rates, profile, ttl, profile.ended_prefix_tokens).1
        } else {
            plan_cost(rates, profile, ttl, 0, 0)
        };
        if best.is_none_or(|(_, least)| cost < least) {
            best = Some((ttl, cost));
        }
    }
    let ttl = best.map(|(ttl, _)| ttl).unwrap_or_default();
    CachePlan { ttl, refreshes: if refresh { cheapest_refreshes(rates, profile, ttl) } else { 0 } }
}

/// How the host asked the conversation's lifetime to be chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TtlChoice {
    /// By [`cheapest_plan`] over the recorded pauses.
    #[default]
    Planned,
    /// A lifetime the person named.
    Fixed(CacheTtl),
}

impl TtlChoice {
    /// The word a setting spells for planning.
    pub const PLANNED_LABEL: &'static str = "auto";

    /// `auto`, or a lifetime's label; `None` for anything else.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        if label.trim().eq_ignore_ascii_case(Self::PLANNED_LABEL) {
            return Some(Self::Planned);
        }
        CacheTtl::from_label(label).map(Self::Fixed)
    }

    fn candidates(self) -> Vec<CacheTtl> {
        match self {
            Self::Planned => CacheTtl::ALL.to_vec(),
            Self::Fixed(ttl) => vec![ttl],
        }
    }
}

/// The host's cache settings: how the lifetime is chosen, and whether an idle
/// conversation may be refreshed at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheSettings {
    pub ttl: TtlChoice,
    pub refresh: bool,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            ttl: TtlChoice::Planned,
            refresh: true,
        }
    }
}

static DECLARED_SETTINGS: std::sync::Mutex<Option<CacheSettings>> = std::sync::Mutex::new(None);

/// Declare the cache settings for this process. The host calls this on the
/// way into every turn, from the same settings roots it reads everything
/// else from; a host that never does gets [`CacheSettings::default`].
pub fn declare_cache_settings(settings: CacheSettings) {
    *DECLARED_SETTINGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(settings);
}

fn declared_cache_settings() -> CacheSettings {
    DECLARED_SETTINGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .unwrap_or_default()
}

/// Whether the provider has refused a refresh in this process. A refusal is
/// a fact about the account or the endpoint (a gateway that does not take
/// `max_tokens: 0`, say), so asking again would only be refused again.
static REFRESH_REFUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn note_refresh_refused() {
    REFRESH_REFUSED.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn refresh_allowed(settings: CacheSettings) -> bool {
    settings.refresh && !REFRESH_REFUSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// How far back the recorded pauses are read: two weeks of a person's
/// working rhythm, long enough that the rare long pause has samples (about
/// 1% of requests here wait past five minutes) and short enough to follow a
/// change in how they work.
pub const PROFILE_WINDOW: Duration = Duration::from_secs(14 * 24 * 60 * 60);

static PROFILE: OnceLock<IdleProfile> = OnceLock::new();
static PROFILE_LOAD: std::sync::Once = std::sync::Once::new();

/// This machine's recorded foreground pauses, read once per process off the
/// request path. `None` until the read has finished — the plan is then the
/// one an empty profile gives, the provider's default.
fn idle_profile() -> Option<&'static IdleProfile> {
    PROFILE_LOAD.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("zo-cache-profile".to_string())
            .spawn(|| {
                let since = SystemTime::now()
                    .checked_sub(PROFILE_WINDOW)
                    .unwrap_or(UNIX_EPOCH);
                let gaps = crate::prompt_cache::recorded_foreground_gaps(since);
                let _ = PROFILE.set(IdleProfile::new(gaps));
            });
        if spawned.is_err() {
            let _ = PROFILE.set(IdleProfile::default());
        }
    });
    PROFILE.get()
}

/// The plan for the foreground conversation on `model` under the declared
/// settings. A model the price table does not know keeps the provider's
/// default (or the named lifetime) and is never refreshed.
#[must_use]
pub fn conversation_cache_plan(model: &str) -> CachePlan {
    let settings = declared_cache_settings();
    let candidates = settings.ttl.candidates();
    let Some(rates) = CacheRates::for_anthropic_model(model) else {
        return CachePlan {
            ttl: candidates.first().copied().unwrap_or_default(),
            refreshes: 0,
        };
    };
    let empty = IdleProfile::default();
    let profile = idle_profile().unwrap_or(&empty);
    cheapest_plan(rates, profile, &candidates, refresh_allowed(settings))
}

/// How many refreshes an idle conversation on `model` gets when its markers
/// ask for `ttl` — the lifetime actually written, which a host's declaration
/// may have fixed.
#[must_use]
pub fn conversation_refreshes(model: &str, ttl: CacheTtl) -> u32 {
    let settings = declared_cache_settings();
    if !refresh_allowed(settings) {
        return 0;
    }
    let (Some(rates), Some(profile)) = (CacheRates::for_anthropic_model(model), idle_profile()) else {
        return 0;
    };
    cheapest_refreshes(rates, profile, ttl)
}

/// The recorded pauses of the conversations under `root`, from the request
/// rows of every session directory a sub-agent did not write: each provider
/// request of `provider` since `since`, the pause to the next one, and what
/// it wrote that any lifetime would have written. A refresh row is neither a
/// request nor a pause — it is what this module adds — and a request beside
/// the turn does not end the pause it falls in.
///
/// On a conversation that did not come back and holds no refresh after its
/// last request nothing was spent: a one-shot run, a window that was closed,
/// or nobody was sending refreshes. Counted as kept for nothing, those take
/// refreshes from the conversations that wait: on this machine's fourteen days
/// to 2026-12-26 they left 8 where 18 are cheapest.
#[must_use]
pub fn idle_gaps_under(root: &Path, provider: &str, since: SystemTime, sub_agent_prefix: &str) -> Vec<IdleGap> {
    let since_ms = since
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX));
    let Ok(sessions) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut gaps: Vec<IdleGap> = Vec::new();
    let mut refreshing_since = u64::MAX;
    let mut ended_unrefreshed = Vec::new();
    for session in sessions.flatten() {
        if session.file_name().to_string_lossy().starts_with(sub_agent_prefix) {
            continue;
        }
        let mut rows: Vec<_> = crate::prompt_cache::read_request_ledger(&session.path().join("requests.jsonl"))
            .into_iter()
            .filter(|row| !row.beside_turn && row.provider == provider && row.ts_unix_ms >= since_ms)
            .collect();
        for refresh in rows.iter().filter(|row| row.refresh) {
            refreshing_since = refreshing_since.min(refresh.ts_unix_ms);
        }
        let last = rows.iter().max_by_key(|row| row.ts_unix_ms).map(|row| (row.refresh, row.ts_unix_ms));
        rows.retain(|row| !row.refresh);
        gaps.extend(session_gaps(&rows));
        if let Some((false, asked_ms)) = last {
            ended_unrefreshed.push((gaps.len() - 1, asked_ms));
        }
    }
    // Before the first refresh on record no request had one after it, whoever
    // was there.
    for (at, asked_ms) in ended_unrefreshed {
        gaps[at].ended_unkept = asked_ms >= refreshing_since;
    }
    gaps
}

/// One session's rows as pauses. A request that followed a pause longer than
/// the shortest lifetime counts only the prefix it added as written: the rest
/// was the expiry's rewrite, which the plan prices separately.
fn session_gaps(rows: &[crate::prompt_cache::RequestLedgerRow]) -> Vec<IdleGap> {
    let shortest = CacheTtl::ALL[0].lifetime();
    let prefix = |row: &crate::prompt_cache::RequestLedgerRow| {
        u64::from(row.cache_read) + u64::from(row.cache_creation) + u64::from(row.input_uncached)
    };
    let mut ordered: Vec<_> = rows.iter().collect();
    ordered.sort_by_key(|row| row.ts_unix_ms);
    ordered
        .iter()
        .enumerate()
        .map(|(at, row)| {
            let after_pause = at.checked_sub(1).map(|before| {
                (
                    Duration::from_millis(row.ts_unix_ms.saturating_sub(ordered[before].ts_unix_ms)),
                    prefix(ordered[before]),
                )
            });
            let written_tokens = match after_pause {
                Some((pause, before)) if pause > shortest => prefix(row).saturating_sub(before),
                _ => u64::from(row.cache_creation),
            };
            IdleGap {
                until_next: ordered
                    .get(at + 1)
                    .map(|next| Duration::from_millis(next.ts_unix_ms.saturating_sub(row.ts_unix_ms))),
                prefix_tokens: prefix(row),
                written_tokens,
                ended_unkept: false,
            }
        })
        .collect()
}

/// Counts one lookup of the recorded pauses (`IdleProfile::returned_beyond`)
/// in a test build, where a test reads the count to say how a search grows.
/// A shipped build counts nothing. The counting half stands at the foot of
/// the file, with the tests: a check that reads this source for shipped code
/// stops at the file's first test marker, so one inside a function hid
/// everything below it.
#[cfg(not(test))]
fn note_lookup() {}

#[cfg(test)]
fn note_lookup() {
    tests::LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
}

#[cfg(test)]
mod tests {
    use super::{
        cheapest_plan, cheapest_refreshes, conversation_cache_expired, conversation_cache_expired_at,
        note_conversation_touch, outlived_on_the_wall_clock, CacheRates, CachePlan, CacheTtl,
        IdleGap, IdleProfile, TtlChoice,
    };
    use crate::prompt_cache::RequestLedgerRow;
    use std::path::Path;
    use std::time::{Duration, Instant, SystemTime};

    /// The next request after a pause past the entry's lifetime writes the
    /// whole prefix again; one inside it, or kept by a refresh, reads it.
    #[test]
    fn a_conversation_whose_last_touch_outlived_its_lifetime_has_expired() {
        let session = "acme-touch-expired-1";
        let touched = Instant::now();
        let wall = SystemTime::now();
        let expired_after = |since: Duration| conversation_cache_expired_at(session, touched + since, wall + since);
        let five = CacheTtl::FiveMinutes.lifetime();
        let second = Duration::from_secs(1);
        note_conversation_touch(session, touched, wall, CacheTtl::FiveMinutes);
        assert!(!expired_after(five.saturating_sub(second)));
        assert!(expired_after(five + second));

        // A refresh touched it since.
        let since_refresh = five.saturating_sub(Duration::from_secs(30));
        note_conversation_touch(session, touched + since_refresh, wall + since_refresh, CacheTtl::FiveMinutes);
        assert!(!expired_after(five + Duration::from_secs(1)));

        // An hour-long entry outlives a pause the five-minute one would not.
        note_conversation_touch(session, touched, wall, CacheTtl::OneHour);
        assert!(!expired_after(minutes(20)));
        assert!(expired_after(minutes(61)));
    }

    /// The Mac slept through the pause: four minutes passed on the monotonic
    /// clock and twenty-four on the wall clock, and the entry is gone.
    #[test]
    fn a_conversation_that_slept_past_its_lifetime_has_expired() {
        let session = "acme-touch-slept-1";
        let touched = Instant::now();
        let wall = SystemTime::now();
        note_conversation_touch(session, touched, wall, CacheTtl::FiveMinutes);
        assert!(conversation_cache_expired_at(session, touched + minutes(4), wall + minutes(24)));
    }

    /// The refresh timer waits on the monotonic clock, which stops while the
    /// Mac sleeps; it wakes inside the lifetime by its own count, but the
    /// wall clock says the entry expired, so the refresh would only write it
    /// again.
    #[test]
    fn a_refresh_whose_wall_clock_age_passed_the_ttl_is_skipped() {
        let touched = SystemTime::UNIX_EPOCH + Duration::from_secs(1_794_000_000);
        assert!(outlived_on_the_wall_clock(touched, touched + minutes(24), CacheTtl::FiveMinutes));
    }

    /// A refresh that wakes inside the lifetime on the wall clock goes.
    #[test]
    fn a_refresh_inside_the_ttl_on_the_wall_clock_goes() {
        let touched = SystemTime::UNIX_EPOCH + Duration::from_secs(1_794_000_000);
        let woke = touched + CacheTtl::FiveMinutes.lifetime() - Duration::from_secs(30);
        assert!(!outlived_on_the_wall_clock(touched, woke, CacheTtl::FiveMinutes));
    }

    /// A conversation this process never sent (one reopened after a restart)
    /// may still have a live entry, so nothing says it expired.
    #[test]
    fn a_conversation_this_process_never_touched_is_not_known_to_have_expired() {
        assert!(!conversation_cache_expired("acme-touch-never-1"));
    }

    const OPUS_5_5: CacheRates = CacheRates {
        read: 0.05,
        five_minute_write: 1.25,
        one_hour_write: 2.0,
    };

    fn minutes(count: u64) -> Duration {
        Duration::from_secs(count * 60)
    }

    fn gap(until_next: Option<Duration>, prefix_tokens: u64, written_tokens: u64) -> IdleGap {
        IdleGap { until_next, prefix_tokens, written_tokens, ended_unkept: false }
    }

    thread_local! {
        /// How many times this thread asked a profile for the pauses beyond a
        /// point (`IdleProfile::returned_beyond`) — the lookup a plan's cost
        /// is made of, counted so a search's growth is a number.
        pub(super) static LOOKUPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    fn lookups_of<T>(work: impl FnOnce() -> T) -> (T, u64) {
        LOOKUPS.with(|lookups| lookups.set(0));
        let done = work();
        (done, LOOKUPS.with(std::cell::Cell::get))
    }

    /// The search as it was first written: every refresh count adds its
    /// reads up from the first refresh again. The answers of the one-pass
    /// search are compared against it.
    fn cheapest_refreshes_count_by_count(rates: CacheRates, profile: &IdleProfile, ttl: CacheTtl) -> (u32, f64) {
        let every = super::refresh_every(ttl);
        let cost_of = |refreshes: u32| {
            let ended = profile.ended_prefix_tokens;
            let reads: u64 = (1..=refreshes).map(|refresh| super::refresh_reads(profile, every, refresh, ended)).sum();
            super::plan_cost(rates, profile, ttl, refreshes, reads)
        };
        let reach = profile.longest_return().saturating_sub(ttl.lifetime());
        let most = u32::try_from(reach.as_nanos().div_ceil(every.as_nanos().max(1))).unwrap_or(u32::MAX);
        let mut best = (0, cost_of(0));
        for refreshes in 1..=most {
            let cost = cost_of(refreshes);
            if cost < best.1 {
                best = (refreshes, cost);
            }
        }
        best
    }

    /// A record of `requests` pauses drawn from `seed`: most of them short,
    /// some of hours, a few of days, and some conversations that ended.
    fn recorded_rhythm(seed: u64, requests: u64) -> IdleProfile {
        let mut state = seed;
        let mut next = move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            state >> 33
        };
        IdleProfile::new((0..requests).map(|_| {
            let until_next = match next() % 20 {
                0 => None,
                1 => Some(Duration::from_secs(next() % (3 * 24 * 60 * 60))),
                2..=4 => Some(Duration::from_secs(next() % (4 * 60 * 60))),
                _ => Some(Duration::from_secs(next() % 240)),
            };
            gap(until_next, 5_000 + next() % 400_000, next() % 20_000)
        }))
    }

    /// Carrying the reads forward changes how the search counts, not what it
    /// chooses: the same refresh count at the same cost, to the bit, over
    /// records of every shape and both lifetimes.
    #[test]
    fn the_one_pass_search_chooses_what_the_count_by_count_search_chose() {
        let standard = CacheRates { read: 0.1, ..OPUS_5_5 };
        let mut records: Vec<IdleProfile> = (1..=12).map(|seed| recorded_rhythm(seed, 40 * seed)).collect();
        records.push(IdleProfile::default());
        records.push(IdleProfile::new([gap(None, 80_000, 4_000)]));
        records.push(IdleProfile::new((0..100).map(|_| gap(Some(minutes(50)), 100_000, 500))));
        for (at, profile) in records.iter().enumerate() {
            for rates in [OPUS_5_5, standard] {
                for ttl in CacheTtl::ALL {
                    let ended = profile.ended_prefix_tokens;
                    let (refreshes, cost) = super::cheapest_refreshes_with_cost(rates, profile, ttl, ended);
                    let (expected, expected_cost) = cheapest_refreshes_count_by_count(rates, profile, ttl);
                    assert_eq!(
                        (refreshes, cost.to_bits()),
                        (expected, expected_cost.to_bits()),
                        "record {at}, {ttl:?}, read {}",
                        rates.read
                    );
                }
            }
        }
    }

    /// One pause of three days is 959 refresh counts to try at the short
    /// lifetime. The search asks the profile twice per count; adding the
    /// reads up from the first refresh for each count, it asked 461,280
    /// times — for every turn, and at every refresh wake.
    #[test]
    fn the_search_asks_the_profile_twice_per_refresh_count() {
        let days = |count: u64| Duration::from_secs(count * 24 * 60 * 60);
        let profile = IdleProfile::new(
            (0..500)
                .map(|_| gap(Some(minutes(2)), 150_000, 3_000))
                .chain([gap(Some(days(3)), 200_000, 3_000), gap(None, 90_000, 1_000)]),
        );
        let ttl = CacheTtl::FiveMinutes;
        let counts: u64 = 959;
        let (_, one_pass) = lookups_of(|| cheapest_refreshes(OPUS_5_5, &profile, ttl));
        let (_, count_by_count) = lookups_of(|| cheapest_refreshes_count_by_count(OPUS_5_5, &profile, ttl));
        assert_eq!(one_pass, 2 * counts + 1);
        assert_eq!(count_by_count, counts * (counts + 1) / 2 + counts + 1);
        assert_eq!(count_by_count, 461_280);
    }

    /// With nothing recorded, the plan is the provider's default and no
    /// refresh: nothing is spent on a guess.
    #[test]
    fn an_empty_record_plans_the_default_and_no_refresh() {
        let plan = cheapest_plan(OPUS_5_5, &IdleProfile::default(), &CacheTtl::ALL, true);
        assert_eq!(plan, CachePlan { ttl: CacheTtl::FiveMinutes, refreshes: 0 });
    }

    /// Requests that follow each other inside five minutes keep the entry
    /// warm by themselves; a refresh or an hour would only cost.
    #[test]
    fn a_conversation_that_never_pauses_needs_neither_the_hour_nor_a_refresh() {
        let profile = IdleProfile::new((0..100).map(|_| gap(Some(Duration::from_secs(40)), 200_000, 5_000)));
        assert_eq!(
            cheapest_plan(OPUS_5_5, &profile, &CacheTtl::ALL, true),
            CachePlan { ttl: CacheTtl::FiveMinutes, refreshes: 0 }
        );
    }

    /// A person who comes back after twenty minutes: refreshing the entry
    /// until then costs a few reads of the prefix, letting it go costs the
    /// prefix rewritten, and writing everything for an hour costs the premium
    /// on every write. The refreshes reach just past twenty minutes.
    #[test]
    fn a_twenty_minute_pause_is_bridged_by_refreshes_that_reach_past_it() {
        let mut gaps: Vec<_> = (0..95).map(|_| gap(Some(Duration::from_secs(30)), 200_000, 8_000)).collect();
        gaps.extend((0..5).map(|_| gap(Some(minutes(20)), 200_000, 8_000)));
        let profile = IdleProfile::new(gaps);
        let plan = cheapest_plan(OPUS_5_5, &profile, &CacheTtl::ALL, true);
        assert_eq!(plan.ttl, CacheTtl::FiveMinutes);
        let reach = plan.refresh_every() * plan.refreshes + plan.ttl.lifetime();
        assert!(reach >= minutes(20), "the last refresh keeps the entry to the person's return: {plan:?}");
        assert!(
            plan.refresh_every() * plan.refreshes.saturating_sub(1) + plan.ttl.lifetime() < minutes(20),
            "and not one refresh more: {plan:?}"
        );
    }

    /// A conversation nobody comes back to is never refreshed: every refresh
    /// would be spent for nothing.
    #[test]
    fn a_conversation_that_ends_is_not_refreshed() {
        let mut gaps: Vec<_> = (0..90).map(|_| gap(Some(Duration::from_secs(30)), 200_000, 8_000)).collect();
        gaps.extend((0..10).map(|_| gap(None, 200_000, 8_000)));
        assert_eq!(cheapest_refreshes(OPUS_5_5, &IdleProfile::new(gaps), CacheTtl::FiveMinutes), 0);
    }

    /// Where writes are small and every pause is long, the hour wins: a chat
    /// whose requests add little but whose person steps away for fifty
    /// minutes each time pays less premium on its writes than ten refreshes
    /// of its prefix, at a model's standard tenth-of-input read.
    #[test]
    fn small_writes_and_long_pauses_choose_the_hour() {
        let standard = CacheRates { read: 0.1, ..OPUS_5_5 };
        let profile = IdleProfile::new((0..100).map(|_| gap(Some(minutes(50)), 100_000, 500)));
        let plan = cheapest_plan(standard, &profile, &CacheTtl::ALL, true);
        assert_eq!(plan, CachePlan { ttl: CacheTtl::OneHour, refreshes: 0 });
    }

    /// A lifetime the person named is the only one considered, and with
    /// refreshes switched off the plan has none.
    #[test]
    fn a_named_lifetime_and_no_refresh_are_kept() {
        let mut gaps: Vec<_> = (0..95).map(|_| gap(Some(Duration::from_secs(30)), 200_000, 8_000)).collect();
        gaps.extend((0..5).map(|_| gap(Some(minutes(20)), 200_000, 8_000)));
        let profile = IdleProfile::new(gaps);
        let hour = cheapest_plan(OPUS_5_5, &profile, &[CacheTtl::OneHour], true);
        assert_eq!(hour.ttl, CacheTtl::OneHour);
        assert_eq!(cheapest_plan(OPUS_5_5, &profile, &CacheTtl::ALL, false).refreshes, 0);
    }

    #[test]
    fn a_setting_spells_auto_or_a_lifetime() {
        assert_eq!(TtlChoice::from_label("auto"), Some(TtlChoice::Planned));
        assert_eq!(TtlChoice::from_label(" 1H "), Some(TtlChoice::Fixed(CacheTtl::OneHour)));
        assert_eq!(TtlChoice::from_label("5m"), Some(TtlChoice::Fixed(CacheTtl::FiveMinutes)));
        assert_eq!(TtlChoice::from_label("10m"), None);
        assert_eq!(CacheTtl::from_label("1h").map(CacheTtl::lifetime), Some(minutes(60)));
    }

    /// A request recorded `at` minutes into the record.
    fn asked(at: u64, cache_read: u32, cache_creation: u32) -> RequestLedgerRow {
        RequestLedgerRow {
            ts_unix_ms: 1_000 + at * 60_000,
            provider: "anthropic".to_string(),
            cache_read,
            cache_creation,
            ..Default::default()
        }
    }

    /// A refresh recorded `at` minutes into the record.
    fn refreshed(at: u64, cache_read: u32) -> RequestLedgerRow {
        RequestLedgerRow { refresh: true, ..asked(at, cache_read, 0) }
    }

    fn record(root: &Path, session: &str, rows: &[RequestLedgerRow]) {
        let folder = root.join(session);
        std::fs::create_dir_all(&folder).expect("session dir");
        let lines: Vec<_> = rows.iter().map(|row| serde_json::to_string(row).expect("row")).collect();
        std::fs::write(folder.join("requests.jsonl"), lines.join("\n")).expect("rows");
    }

    fn recorded_gaps(root: &Path) -> Vec<IdleGap> {
        super::idle_gaps_under(root, "anthropic", SystemTime::UNIX_EPOCH, "agent-")
    }

    /// The recorded pauses come from foreground sessions only, one pause per
    /// request of the named provider, a refresh row being neither; a request
    /// after a pause past the shortest lifetime counts only what it added. Of
    /// two conversations that did not come back, refreshes were spent on one.
    #[test]
    fn the_record_is_the_foreground_sessions_requests_and_their_pauses() {
        let root = tempfile::tempdir().expect("a record");
        record(
            root.path(),
            "session-1",
            &[
                asked(0, 0, 10_000),
                asked(1, 10_000, 2_000),
                RequestLedgerRow { beside_turn: true, ..asked(2, 12_000, 0) },
                refreshed(5, 12_000),
                asked(21, 0, 15_000),
                RequestLedgerRow { provider: "openai".to_string(), ..asked(22, 0, 9_000) },
                asked(51, 0, 16_000),
            ],
        );
        record(root.path(), "session-2", &[asked(30, 0, 40_000), refreshed(34, 40_000)]);
        record(root.path(), "agent-7", &[asked(0, 0, 50_000)]);

        let mut gaps = recorded_gaps(root.path());
        gaps.sort_by_key(|gap| (gap.until_next.unwrap_or(Duration::MAX), gap.prefix_tokens));

        assert_eq!(
            gaps,
            vec![
                gap(Some(minutes(1)), 10_000, 10_000),
                gap(Some(minutes(20)), 12_000, 2_000),
                gap(Some(minutes(30)), 15_000, 3_000),
                IdleGap { ended_unkept: true, ..gap(None, 16_000, 1_000) },
                gap(None, 40_000, 40_000),
            ]
        );
    }

    /// A one-shot run ends with its turn and nobody is left to refresh its
    /// entry: however many there are, they are no reason to refresh less for
    /// somebody who comes back after an hour.
    #[test]
    fn runs_that_ended_with_their_program_do_not_shorten_the_refreshes_of_those_that_wait() {
        let root = tempfile::tempdir().expect("a record");
        let cheapest = || {
            cheapest_refreshes(OPUS_5_5, &IdleProfile::new(recorded_gaps(root.path())), CacheTtl::FiveMinutes)
        };
        for person in 0..5 {
            let rows = [asked(1_000, 0, 200_000), refreshed(1_004, 200_000), asked(1_060, 0, 201_000)];
            record(root.path(), &format!("session-person-{person}"), &rows);
        }
        assert_eq!(cheapest(), 13, "thirteen refreshes keep an entry to the hour");
        for run in 0..40 {
            record(root.path(), &format!("session-run-{run}"), &[asked(1_004 + run, 0, 200_000)]);
        }
        assert_eq!(cheapest(), 13, "nobody paid for the runs that ended");

        // Before the first refresh on record nothing tells a run from somebody
        // who waits, so those count as kept for nothing.
        for run in 0..40 {
            record(root.path(), &format!("session-old-run-{run}"), &[asked(run, 0, 200_000)]);
        }
        assert_eq!(cheapest(), 0);
    }

    /// Nobody is there to refresh a conversation that is closed and opened
    /// again within the hour: it keeps the longer lifetime, also where another
    /// one is being refreshed.
    #[test]
    fn a_conversation_opened_again_within_the_hour_keeps_the_longer_lifetime() {
        let root = tempfile::tempdir().expect("a record");
        record(root.path(), "session-waiting", &[asked(0, 100_000, 15_000), refreshed(4, 100_000)]);
        for closed in 0..3 {
            let turns: Vec<_> =
                (0..12).map(|turn| asked(10 + turn / 3 * 27 + turn % 3, 100_000, 15_000)).collect();
            record(root.path(), &format!("session-closed-{closed}"), &turns);
        }
        let profile = IdleProfile::new(recorded_gaps(root.path()));
        assert_eq!(
            cheapest_plan(OPUS_5_5, &profile, &CacheTtl::ALL, true),
            CachePlan { ttl: CacheTtl::OneHour, refreshes: 0 }
        );
    }
}
