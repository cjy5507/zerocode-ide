//! Public token rates used by both the window and zo.
//!
//! The catalog names exact IDs and aliases and dates each rate. Raw usage
//! retains its model ID for display, even when the catalog has no price.
//!
//! Two sources make one table. The rows shipped in the binary carry the
//! history, each checked against its provider's page. The live file, which zo
//! renews while it runs, adds the models and the prices that came later
//! ([`follow`]). A shipped row speaks for its model through the day it was
//! verified: a list that disagreed with the page all along changes nothing,
//! and a price that moved since does.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const DATA: &str = include_str!("../resources/model-prices.json");
const SECONDS_PER_DAY: u64 = 86_400;
/// Where the live file lies under zo's home: zo writes it, both read it.
pub const LIVE_FILE: &str = "cache/model-catalog/prices.json";
/// How often a lookup asks whether the live file changed. One `stat`, so it
/// can be often enough for a new price to reach a running program at once.
const LOOK_EVERY: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize)]
struct Shipped {
    reasoning_tiers: Vec<String>,
    rows: Vec<RateRow>,
    typesafe: Vec<SystemOneRow>,
}

static SHIPPED: LazyLock<Shipped> =
    LazyLock::new(|| serde_json::from_str(DATA).expect("embedded token price catalog"));
static CATALOG: LazyLock<RwLock<Catalog>> =
    LazyLock::new(|| RwLock::new(Catalog::new(&SHIPPED.rows, Vec::new())));
static FOLLOWED: Mutex<Option<Followed>> = Mutex::new(None);

/// One model's rates from a day on, spelled alike in the shipped table and in
/// the live file. The live file leaves out what only a checked row can say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RateRow {
    pub model: String,
    #[serde(default, skip_serializing)]
    aliases: Vec<String>,
    #[serde(default, skip_serializing, deserialize_with = "read_optional_day")]
    verified_on: Option<i64>,
    #[serde(serialize_with = "write_day", deserialize_with = "read_day")]
    pub effective_from: i64,
    #[serde(default, skip_serializing, deserialize_with = "read_optional_day")]
    effective_through: Option<i64>,
    pub rates: Rates,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_context: Option<LongContext>,
}

/// USD per million tokens. A missing cache rate is one nobody published.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: Option<f64>,
    /// The shortest-lived write the provider sells.
    pub cache_write: Option<f64>,
    pub cache_write_1h: Option<f64>,
}

/// The rates of a request whose prompt is longer than the threshold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LongContext {
    pub threshold_tokens: u64,
    pub rates: Rates,
}

impl RateRow {
    /// A row of a price list, which nobody has checked against the page.
    #[must_use]
    pub fn listed(
        model: String,
        effective_from: i64,
        rates: Rates,
        long_context: Option<LongContext>,
    ) -> Self {
        Self {
            model,
            aliases: Vec::new(),
            verified_on: None,
            effective_from,
            effective_through: None,
            rates,
            long_context,
        }
    }
}

/// The live file, and the stamp it carried when it was last read.
struct Followed {
    path: PathBuf,
    looked: Instant,
    stamp: Option<(SystemTime, u64)>,
}

/// Price from the live file at `path` beside the shipped rows: read now, and
/// again whenever it changes. The host names the file ([`LIVE_FILE`]); a
/// process that names none has the shipped rows alone.
pub fn follow(path: PathBuf) {
    FOLLOWED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(Followed {
            path,
            looked: Instant::now(),
            stamp: None,
        })
        .look();
}

impl Followed {
    fn look(&mut self) {
        self.looked = Instant::now();
        let stamp = std::fs::metadata(&self.path)
            .and_then(|file| Ok((file.modified()?, file.len())))
            .ok();
        if stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        // A file that is gone or does not read leaves the rates last read.
        if let Some(live) = live_rows(&self.path) {
            let catalog = Catalog::new(&SHIPPED.rows, live);
            *CATALOG.write().unwrap_or_else(PoisonError::into_inner) = catalog;
        }
    }
}

fn live_rows(path: &Path) -> Option<Vec<RateRow>> {
    #[derive(Deserialize)]
    struct LiveFile {
        rows: Vec<RateRow>,
    }
    let text = std::fs::read(path).ok()?;
    serde_json::from_slice::<LiveFile>(&text)
        .ok()
        .map(|file| file.rows)
}

/// Every row in use, by each ID and alias it answers to.
#[derive(Debug, Default)]
struct Catalog(HashMap<String, Vec<RateRow>>);

impl Catalog {
    fn new(shipped: &[RateRow], live: Vec<RateRow>) -> Self {
        let mut catalog = Self::default();
        for row in shipped {
            for id in std::iter::once(&row.model).chain(&row.aliases) {
                catalog.0.entry(id.clone()).or_default().push(row.clone());
            }
        }
        for row in live {
            let rows = catalog.0.entry(row.model.clone()).or_default();
            let verified = rows.iter().filter_map(|row| row.verified_on).max();
            if verified.is_none_or(|day| row.effective_from > day) {
                rows.push(row);
            }
        }
        catalog
    }

    fn row(&self, model: &str, day: Option<i64>) -> Option<&RateRow> {
        let normalized = normalize(model);
        let mut id = &*normalized;
        for _ in 0..=4 {
            if let Some(rows) = self.0.get(id) {
                return rows
                    .iter()
                    .filter(|row| {
                        day.is_none_or(|day| {
                            row.effective_from <= day
                                && row.effective_through.is_none_or(|end| day <= end)
                        })
                    })
                    .max_by_key(|row| row.effective_from);
            }
            let (head, tier) = id.rsplit_once('-')?;
            if tier != "thinking" && !is_reasoning_tier(tier) {
                break;
            }
            id = head;
        }
        None
    }
}

/// What `read` takes from the row in force for `model` on `day`.
fn in_force<T>(
    model: &str,
    day: Option<i64>,
    read: impl FnOnce(&RateRow) -> Option<T>,
) -> Option<T> {
    // A thread that finds the lock taken goes on: another is looking for it.
    if let Ok(mut followed) = FOLLOWED.try_lock()
        && let Some(followed) = followed.as_mut()
        && followed.looked.elapsed() >= LOOK_EVERY
    {
        followed.look();
    }
    let catalog = CATALOG.read().unwrap_or_else(PoisonError::into_inner);
    read(catalog.row(model, day)?)
}

fn is_reasoning_tier(word: &str) -> bool {
    SHIPPED.reasoning_tiers.iter().any(|tier| tier == word)
}

/// The spelling the catalog lists a model under. An ID already spelled so,
/// which is what transcripts and requests carry, is not copied.
fn normalize(model: &str) -> Cow<'_, str> {
    let model = model.trim();
    let lower = if model.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(model.to_ascii_lowercase())
    } else {
        Cow::Borrowed(model)
    };
    let bare = ["openai/", "openai:", "anthropic/", "anthropic:"]
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix))
        .unwrap_or(&lower);
    let id = bare
        .strip_suffix(')')
        .and_then(|value| value.rsplit_once('('))
        .filter(|(_, tier)| is_reasoning_tier(tier.trim()))
        .map_or(bare, |(id, _)| id.trim_end());
    // Claude transcripts can spell version separators as dots.
    if id.starts_with("claude-") && id.contains('.') {
        Cow::Owned(id.replace('.', "-"))
    } else if id.len() == lower.len() {
        lower
    } else {
        Cow::Owned(id.to_owned())
    }
}

fn read_day<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let value = String::deserialize(deserializer)?;
    pricing_day(&value).ok_or_else(|| serde::de::Error::custom("expected a pricing date"))
}

fn read_optional_day<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    read_day(deserializer).map(Some)
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde hands a field over by reference"
)]
fn write_day<S: serde::Serializer>(day: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    let (year, month, day) = civil_from_days(*day);
    serializer.collect_str(&format_args!("{year:04}-{month:02}-{day:02}"))
}

/// A UTC calendar date, expressed in days since 1970-01-01.
#[must_use]
pub fn pricing_day(value: &str) -> Option<i64> {
    let (year, month, day) = date_parts(value.get(..10)?)?;
    Some(days_from_civil(year, month, day))
}

fn date_parts(date: &str) -> Option<(i64, u32, u32)> {
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let year: i64 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    let day: u32 = day.parse().ok()?;
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some((year, month, day))
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
#[must_use]
pub const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = month as i64;
    let day = day as i64;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The calendar date `days` after 1970-01-01 — the exact inverse of
/// [`days_from_civil`].
///
/// `div_euclid`/`rem_euclid` rather than `/` and `%`: a negative day count is
/// a date before 1970, and truncating division puts it in the wrong era.
#[must_use]
pub const fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "month is 1-12 and day is 1-31 by construction of the algorithm"
    )]
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// Convert a Unix millisecond timestamp to its UTC pricing day.
#[must_use]
pub const fn day_at_millis(ms: i64) -> i64 {
    ms.div_euclid(86_400_000)
}

/// The current UTC pricing day.
#[must_use]
pub fn today() -> i64 {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(seconds / SECONDS_PER_DAY).unwrap_or(i64::MAX)
}

/// Usage buckets are exclusive. Providers that include cache reads in
/// total input must subtract those reads before calling this crate.
#[derive(Debug, Default, Clone, Copy)]
pub struct RequestTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Total cache writes, including any hour-long writes.
    pub cache_write: u64,
    pub cache_write_1h: u64,
}

impl RequestTokens {
    /// Input including cache reads and writes.
    #[must_use]
    pub fn prompt_tokens(self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }
}

/// Estimated USD for a priced usage sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cost {
    pub input_cost_usd: f64,
    pub output_cost_usd: f64,
    pub cache_creation_cost_usd: f64,
    pub cache_read_cost_usd: f64,
}

impl Cost {
    #[must_use]
    pub fn total_cost_usd(self) -> f64 {
        self.input_cost_usd
            + self.output_cost_usd
            + self.cache_creation_cost_usd
            + self.cache_read_cost_usd
    }
}

/// A subtotal of known costs and the number of requests it excludes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CostTotal {
    pub cost_usd: Option<f64>,
    pub unpriced_requests: u64,
}

impl CostTotal {
    pub fn record(&mut self, cost: Option<f64>) {
        self.cost_usd = sum_cost(self.cost_usd, cost);
        self.unpriced_requests += u64::from(cost.is_none());
    }

    pub fn merge(&mut self, total: Self) {
        self.cost_usd = sum_cost(self.cost_usd, total.cost_usd);
        self.unpriced_requests += total.unpriced_requests;
    }

    /// Older serialized summaries did not record per-request prices.
    #[must_use]
    pub fn for_requests(mut self, count: i64) -> Self {
        if self.cost_usd.is_none() && self.unpriced_requests == 0 {
            self.unpriced_requests = u64::try_from(count).unwrap_or(0);
        }
        self
    }

    #[must_use]
    pub fn complete_cost(self) -> Option<f64> {
        if self.unpriced_requests == 0 {
            self.cost_usd
        } else {
            None
        }
    }
}

#[must_use]
pub fn sum_cost(left: Option<f64>, right: Option<f64>) -> Option<f64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left + right),
        (left, right) => left.or(right),
    }
}

impl RateRow {
    fn cost(&self, tokens: RequestTokens, single_request: bool) -> Option<Cost> {
        let mut rates = self.rates;
        if let Some(long) = &self.long_context
            && tokens.prompt_tokens() > long.threshold_tokens
        {
            // A sum of requests cannot establish which crossed the threshold.
            if !single_request {
                return None;
            }
            rates = long.rates;
        }
        let hour = tokens.cache_write_1h.min(tokens.cache_write);
        Some(Cost {
            input_cost_usd: token_cost(tokens.input, rates.input),
            output_cost_usd: token_cost(tokens.output, rates.output),
            cache_creation_cost_usd: bucket_cost(tokens.cache_write - hour, rates.cache_write)?
                + bucket_cost(hour, rates.cache_write_1h)?,
            cache_read_cost_usd: bucket_cost(tokens.cache_read, rates.cache_read)?,
        })
    }
}

fn bucket_cost(tokens: u64, rate: Option<f64>) -> Option<f64> {
    if tokens == 0 {
        Some(0.0)
    } else {
        rate.map(|rate| token_cost(tokens, rate))
    }
}

#[allow(clippy::cast_precision_loss)]
fn token_cost(tokens: u64, per_million: f64) -> f64 {
    tokens as f64 * per_million / 1_000_000.0
}

/// Price one request on the day it ran.
#[must_use]
pub fn request_cost(model: &str, day: i64, tokens: RequestTokens) -> Option<Cost> {
    in_force(model, Some(day), |row| row.cost(tokens, true))
}

/// Price aggregated counters when the data is precise enough to select a rate.
#[must_use]
pub fn aggregate_cost(model: &str, day: i64, tokens: RequestTokens) -> Option<Cost> {
    in_force(model, Some(day), |row| row.cost(tokens, false))
}

/// Standard USD per million tokens for a prospective request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
}

#[must_use]
pub fn price_at(model: &str, day: i64) -> Option<Price> {
    let rates = in_force(model, Some(day), |row| Some(row.rates))?;
    Some(Price {
        input: rates.input,
        cache_read: rates.cache_read.unwrap_or(rates.input),
        cache_write: rates.cache_write.unwrap_or(rates.input),
        output: rates.output,
    })
}

#[must_use]
pub fn price(model: &str) -> Option<Price> {
    price_at(model, today())
}

/// Cache read, short write, and one-hour write as multiples of input.
/// The cache planner needs all three for a meaningful comparison.
#[must_use]
pub fn cache_multipliers(model: &str) -> Option<(f64, f64, f64)> {
    let rates = in_force(model, Some(today()), |row| Some(row.rates))?;
    if rates.input <= 0.0 {
        return None;
    }
    Some((
        rates.cache_read? / rates.input,
        rates.cache_write? / rates.input,
        rates.cache_write_1h? / rates.input,
    ))
}

/// The catalog ID, for callers that need to group equivalent spellings.
#[must_use]
pub fn model_key(model: &str) -> Option<String> {
    in_force(model, None, |row| Some(row.model.clone()))
}

#[derive(Debug, Deserialize)]
struct SystemOneRow {
    ids: Vec<String>,
    prices_versions_of: Option<String>,
    input: f64,
    output: f64,
    effective_from: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDate {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

/// Dollars per million tokens for one System One model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SystemOneRate {
    pub input: f64,
    pub output: f64,
    pub announced: CivilDate,
}

impl SystemOneRate {
    #[must_use]
    pub fn cost_usd(&self, input_tokens: u64, output_tokens: u64) -> f64 {
        self.input_cost_usd(input_tokens) + token_cost(output_tokens, self.output)
    }

    #[must_use]
    pub fn input_cost_usd(&self, input_tokens: u64) -> f64 {
        token_cost(input_tokens, self.input)
    }
}

/// The rate announced for a System One model or a numbered version covered
/// by the provider's published rate.
#[must_use]
pub fn systemone_rate(model: &str) -> Option<SystemOneRate> {
    let wanted = model.trim();
    let row = SHIPPED.typesafe.iter().find(|row| {
        row.ids.iter().any(|id| id.eq_ignore_ascii_case(wanted))
            || row
                .prices_versions_of
                .as_deref()
                .is_some_and(|family| is_numbered_version_of(wanted, family))
    })?;
    let (year, month, day) = date_parts(&row.effective_from)?;
    Some(SystemOneRate {
        input: row.input,
        output: row.output,
        announced: CivilDate { year, month, day },
    })
}

fn is_numbered_version_of(id: &str, family: &str) -> bool {
    id.get(..family.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(family))
        && id[family.len()..].strip_prefix('-').is_some_and(|version| {
            version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

#[cfg(test)]
mod pricing_contract {
    use super::*;

    #[test]
    fn an_unlisted_successor_does_not_inherit_the_parent_price() {
        assert!(model_key("gpt-5.4-unlisted").is_none());
        assert!(model_key("claude-opus-4-867").is_none());
    }

    #[test]
    fn each_release_is_priced_at_its_own_rates_under_the_names_clients_send() {
        let day = pricing_day("2026-11-23").unwrap();
        for (model, input, cache_read, output) in [
            ("claude-3-5-sonnet-20241022", 3.0, 0.3, 15.0),
            ("claude-sonnet-4-20250514", 3.0, 0.3, 15.0),
            ("Claude-Sonnet-4", 3.0, 0.3, 15.0),
            ("claude-sonnet-4-6", 3.0, 0.3, 15.0),
            ("claude-3-opus-20240229", 15.0, 1.5, 75.0),
            ("CLAUDE-OPUS-4", 15.0, 1.5, 75.0),
            ("claude-opus-4-6", 5.0, 0.5, 25.0),
            ("claude-opus-4-8", 5.0, 0.5, 25.0),
            ("Claude-HAIKU-3", 0.25, 0.025, 1.25),
            ("claude-haiku-4-5-20251001", 1.0, 0.1, 5.0),
            ("claude-fable-5", 10.0, 1.0, 50.0),
            // The point release differs from its parent in the cache read alone.
            ("claude-fable-5-1", 10.0, 0.25, 50.0),
            ("gpt-5.5", 5.0, 0.5, 30.0),
            ("gemini-3.5-flash", 1.5, 0.15, 9.0),
            ("gemini-3.1-pro-preview", 2.0, 0.2, 12.0),
        ] {
            let price =
                price_at(model, day).map(|price| (price.input, price.cache_read, price.output));
            assert_eq!(price, Some((input, cache_read, output)), "{model}");
        }
        for unknown in ["mistral-large-2", ""] {
            assert!(price_at(unknown, day).is_none(), "{unknown:?}");
        }
    }

    #[test]
    fn a_new_model_id_is_read_from_data() {
        let mut data: serde_json::Value = serde_json::from_str(DATA).unwrap();
        data["rows"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "model": "synthetic-provider-model",
                "aliases": ["synthetic-cli-model"],
                "source": "https://prices.example.test",
                "verified_on": "2026-11-23",
                "effective_from": "2026-01-01",
                "rates": {"input": 0.0, "output": 0.0}
            }));
        let shipped: Shipped = serde_json::from_value(data).unwrap();
        let catalog = Catalog::new(&shipped.rows, Vec::new());
        let day = pricing_day("2026-11-23").unwrap();
        let tokens = RequestTokens {
            input: 1_000,
            ..RequestTokens::default()
        };
        let free = catalog
            .row("synthetic-cli-model", Some(day))
            .unwrap()
            .cost(tokens, true);
        assert_eq!(free.map(Cost::total_cost_usd), Some(0.0));
        assert!(
            catalog
                .row("synthetic-provider-model-next", Some(day))
                .is_none()
        );
    }

    /// A shipped row priced at 4 that was verified on 2026-11-23, with `live`
    /// rows beside it: the input rate each day sees.
    fn input_rate_beside(live: &[(&str, &str, f64)]) -> impl Fn(&str, &str) -> Option<f64> {
        let shipped: RateRow = serde_json::from_value(serde_json::json!({
            "model": "acme-large",
            "verified_on": "2026-11-23",
            "effective_from": "2026-06-01",
            "rates": {"input": 4, "output": 20}
        }))
        .unwrap();
        let live = live
            .iter()
            .map(|&(model, from, input)| {
                let rates = Rates {
                    input,
                    ..shipped.rates
                };
                RateRow::listed(model.to_owned(), pricing_day(from).unwrap(), rates, None)
            })
            .collect();
        let catalog = Catalog::new(&[shipped], live);
        move |model, date| {
            let row = catalog.row(model, pricing_day(date))?;
            Some(row.rates.input)
        }
    }

    #[test]
    fn a_live_row_prices_a_model_no_shipped_row_names_from_its_release() {
        let rate = input_rate_beside(&[("acme-next", "2026-12-22", 8.0)]);
        assert_eq!(rate("acme-next", "2026-12-21"), None);
        assert_eq!(rate("acme-next", "2026-12-22"), Some(8.0));
        assert_eq!(rate("acme-next-high", "2026-12-22"), Some(8.0));
        assert_eq!(rate("acme-large", "2026-12-22"), Some(4.0));
    }

    /// The list disagreed with the page on the day the page was read: the page
    /// is right. The list says something new after that day: the price moved.
    #[test]
    fn a_checked_price_stands_until_the_list_moves_after_the_check() {
        let rate = input_rate_beside(&[
            ("acme-large", "2026-06-01", 9.0),
            ("acme-large", "2026-11-23", 9.0),
        ]);
        assert_eq!(rate("acme-large", "2026-12-22"), Some(4.0));

        let rate = input_rate_beside(&[("acme-large", "2026-12-20", 3.0)]);
        assert_eq!(rate("acme-large", "2026-12-19"), Some(4.0));
        assert_eq!(rate("acme-large", "2026-12-20"), Some(3.0));
    }

    #[test]
    fn a_live_row_is_written_as_the_shipped_table_spells_one() {
        let row = RateRow::listed(
            "acme-next".to_owned(),
            pricing_day("2026-12-22").unwrap(),
            Rates {
                input: 8.0,
                output: 40.0,
                cache_read: Some(0.4),
                cache_write: Some(10.0),
                cache_write_1h: None,
            },
            None,
        );
        let written = serde_json::to_value(&row).unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "model": "acme-next",
                "effective_from": "2026-12-22",
                "rates": {"input": 8.0, "output": 40.0, "cache_read": 0.4, "cache_write": 10.0, "cache_write_1h": null}
            })
        );
        assert_eq!(serde_json::from_value::<RateRow>(written).unwrap(), row);
    }

    #[test]
    fn a_look_reads_the_file_again_once_it_changed() {
        let path = std::env::temp_dir().join(format!("model-prices-{}.json", std::process::id()));
        let write = |input: u32| {
            let rates = serde_json::json!({"input": input, "output": 40});
            let row = serde_json::json!({"model": "acme-looked", "effective_from": "2026-01-01", "rates": rates});
            let file = serde_json::json!({ "rows": [row] });
            std::fs::write(&path, file.to_string()).unwrap();
        };
        let input = || price("acme-looked").map(|price| price.input);
        let mut followed = Followed {
            path: path.clone(),
            looked: Instant::now(),
            stamp: None,
        };
        write(8);
        followed.look();
        assert_eq!(input(), Some(8.0));
        // Another length as well, for a clock too coarse to tell the writes apart.
        write(10);
        followed.look();
        assert_eq!(input(), Some(10.0));
        std::fs::remove_file(&path).unwrap();
        followed.look();
        assert_eq!(input(), Some(10.0), "a file that is gone changes nothing");
    }

    #[test]
    fn a_model_answers_to_the_spellings_clients_write() {
        for (spelled, id) in [
            ("claude-opus-5", "claude-opus-5"),
            (" Claude-Opus-5 ", "claude-opus-5"),
            ("anthropic/claude-opus-5", "claude-opus-5"),
            ("claude-haiku-4.5", "claude-haiku-4-5"),
            ("GPT-5.3-Codex (xhigh)", "gpt-5.3-codex"),
            ("openai:gpt-5.4", "gpt-5.4"),
            (
                "gpt-5.3-codex (experimental)",
                "gpt-5.3-codex (experimental)",
            ),
        ] {
            assert_eq!(normalize(spelled), id, "{spelled}");
        }
        assert!(matches!(normalize("claude-opus-5"), Cow::Borrowed(_)));
    }

    #[test]
    fn each_rate_has_an_official_source_and_an_effective_date() {
        let data: serde_json::Value = serde_json::from_str(DATA).unwrap();
        for (key, domains) in [
            (
                "rows",
                &[
                    "developers.openai.com",
                    "openai.com",
                    "platform.claude.com",
                    "www.anthropic.com",
                    "www-cdn.anthropic.com",
                    "ai.google.dev",
                    "api-docs.deepseek.com",
                    "docs.x.ai",
                ][..],
            ),
            ("typesafe", &["typesafe.ai", "ai.google.dev"][..]),
        ] {
            for row in data[key].as_array().unwrap() {
                for source in std::iter::once(&row["source"]).chain(row.get("effective_source")) {
                    let host = source
                        .as_str()
                        .and_then(|url| url.strip_prefix("https://"))
                        .and_then(|url| url.split('/').next())
                        .unwrap();
                    assert!(domains.contains(&host), "{row}");
                }
                let effective = pricing_day(row["effective_from"].as_str().unwrap()).unwrap();
                let verified = pricing_day(row["verified_on"].as_str().unwrap()).unwrap();
                assert!(
                    effective <= verified || row.get("effective_source").is_some(),
                    "{row}"
                );
                if let Some(end) = row.get("effective_through") {
                    assert!(
                        effective <= pricing_day(end.as_str().unwrap()).unwrap(),
                        "{row}"
                    );
                }
            }
        }
    }

    #[test]
    fn historical_rates_and_request_boundaries_follow_provider_terms() {
        let cost = |model, date, tokens| {
            request_cost(model, pricing_day(date).unwrap(), tokens)
                .unwrap()
                .total_cost_usd()
        };
        let prompt = RequestTokens {
            input: 1_000,
            ..RequestTokens::default()
        };
        assert!((cost("gpt-5.6-terra", "2026-07-29", prompt) - 0.0025).abs() < 1e-10);
        assert!((cost("gpt-5.6-terra", "2026-07-30", prompt) - 0.002).abs() < 1e-10);
        let long = RequestTokens {
            input: 200_000,
            cache_read: 72_001,
            output: 1_000,
            ..RequestTokens::default()
        };
        assert!((cost("gpt-5.4", "2026-11-23", long) - 1.0585005).abs() < 1e-10);
        assert!(aggregate_cost("gpt-5.4", pricing_day("2026-11-23").unwrap(), long).is_none());

        let writes = RequestTokens {
            cache_write: 2_000,
            cache_write_1h: 1_000,
            ..RequestTokens::default()
        };
        assert!((cost("claude-sonnet-4-6", "2026-11-23", writes) - 0.00975).abs() < 1e-10);
    }

    #[test]
    fn gemini_pro_keeps_historical_rates_and_follows_announced_flash_rates() {
        let tokens = RequestTokens {
            input: 200_000,
            cache_read: 1_000,
            output: 1_000,
            ..RequestTokens::default()
        };
        for (date, expected_usd) in [
            ("2026-11-30", 0.51525),
            ("2026-12-01", 0.153_825),
            ("2026-12-31", 0.153_825),
            ("2027-01-01", 0.30765),
        ] {
            let cost = request_cost("gemini-2.5-pro", pricing_day(date).unwrap(), tokens)
                .unwrap()
                .total_cost_usd();
            assert!((cost - expected_usd).abs() < 1e-10, "{date}: {cost}");
        }
    }

    #[test]
    fn fable_and_mythos_are_priced_from_their_release_day() {
        let tokens = RequestTokens {
            input: 1_000,
            ..RequestTokens::default()
        };
        for model in ["claude-fable-5-1", "claude-mythos-5-1"] {
            assert!(request_cost(model, days_from_civil(2026, 8, 31), tokens).is_none());
            assert!(request_cost(model, days_from_civil(2026, 9, 1), tokens).is_some());
        }
    }

    #[test]
    fn haiku_three_prices_verified_cache_usage_and_leaves_hour_writes_unknown() {
        let tokens = RequestTokens {
            input: 1_000,
            cache_read: 1_000,
            cache_write: 1_000,
            ..RequestTokens::default()
        };
        let day = days_from_civil(2026, 4, 19);
        let cost = request_cost("claude-3-haiku-20240307", day, tokens)
            .unwrap()
            .total_cost_usd();
        assert!((cost - 0.000_587_5).abs() < 1e-10);
        let hour_write = RequestTokens {
            cache_write_1h: 1_000,
            ..tokens
        };
        assert!(request_cost("claude-3-haiku-20240307", day, hour_write).is_none());
    }

    #[test]
    fn systemone_output_is_free_and_numbered_versions_follow_the_published_rate() {
        let rate = systemone_rate("JEV-1.13.0").unwrap();
        assert!((rate.cost_usd(1_000_000, 50_000) - 0.042).abs() < 1e-10);
        assert!(systemone_rate("jev-1.13-preview").is_none());
    }

    #[test]
    fn gemini_decisions_bill_input_only_at_the_published_rate() {
        for model in ["gemini-decision-2", "gemini-decision-1"] {
            let rate = systemone_rate(model).unwrap();
            assert!((rate.input - 0.10).abs() < 1e-12, "{model}");
            assert!(rate.output.abs() < 1e-12, "{model}");
            assert!(
                (rate.cost_usd(1_000_000, 50_000) - 0.10).abs() < 1e-10,
                "{model}"
            );
        }
        assert!(systemone_rate("gemini-decision-3").is_none());
    }
}
