//! Token prices that follow the providers while zo runs.
//!
//! The price table ships with the binary (`crates/model-prices`), and models
//! and prices change between builds. models.dev publishes what each provider
//! charges, one small file per provider. zo asks for those files when it asks
//! the providers for their models ([`crate::model_discovery`]) and keeps the
//! answer in the table's own form at [`model_prices::LIVE_FILE`], where every
//! zo and the window read it without a restart.
//!
//! - **A price that moved gets a row from the day it was first seen**, so what
//!   was spent before keeps the price it was spent at.
//! - **A price that does not fit a row is left out**: the model stays unpriced
//!   rather than priced by a guess.
//! - **A list that does not answer keeps its rows** and is asked again at the
//!   next connection.
//!
//! The request names nobody: no credential and no client name. What turns
//! discovery off turns this off ([`model_discovery::turned_off`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use futures_util::future::join_all;
use model_prices::{pricing_day, LongContext, RateRow, Rates};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

use crate::model_discovery::{self, Fault, HTTP_TIMEOUT};

/// models.dev's second format. The first is one file of every provider
/// (767 KB) and does not say what an hour-long cache write costs.
const LISTS_URL: &str = "https://models.dev/experimental/v2.0/providers";
/// Whose prices are asked for, by the names the lists go by: the providers zo
/// signs in to, and the one it ships a seed for.
const PROVIDERS: [&str; 6] = ["anthropic", "openai", "google", "xai", "moonshotai", "deepseek"];

/// The live file: the rows, and what each list was when it last answered.
#[derive(Default, Serialize, Deserialize)]
struct PriceFile {
    lists: BTreeMap<String, Answer>,
    rows: Vec<RateRow>,
}

#[derive(Default, Serialize, Deserialize)]
struct Answer {
    etag: Option<String>,
    answered_at: u64,
}

fn live_file() -> PathBuf {
    model_discovery::cache_home().join(model_prices::LIVE_FILE)
}

/// Price from the live file from here on. The program's start calls it, so
/// nothing that only links this crate reads the person's file.
pub fn follow() {
    model_prices::follow(live_file());
}

/// Ask again for every list whose last answer is `ttl_secs` old, blocking.
pub fn refresh(now_secs: u64, ttl_secs: u64) {
    if !model_discovery::turned_off() {
        refresh_from(LISTS_URL, &live_file(), now_secs, ttl_secs);
    }
}

/// [`refresh`] of the lists under `lists_url` into the file at `path`.
pub fn refresh_from(lists_url: &str, path: &Path, now_secs: u64, ttl_secs: u64) {
    let mut file: PriceFile = std::fs::read(path)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    let due: Vec<&str> = PROVIDERS
        .into_iter()
        .filter(|provider| {
            file.lists
                .get(*provider)
                .is_none_or(|list| now_secs.saturating_sub(list.answered_at) >= ttl_secs)
        })
        .collect();
    if due.is_empty() {
        return;
    }
    let answers = api::sync_bridge::run_blocking(join_all(due.iter().map(|provider| {
        let etag = file.lists.get(*provider).and_then(|list| list.etag.clone());
        ask(format!("{lists_url}/{provider}.json"), etag)
    })));
    let today = model_prices::today();
    let mut answered = false;
    for (provider, answer) in due.into_iter().zip(answers) {
        match answer {
            Ok(changed) => {
                let list = file.lists.entry(provider.to_string()).or_default();
                if let Some(changed) = changed {
                    for listed in changed.models {
                        lay_over(&mut file.rows, listed, today);
                    }
                    list.etag = changed.etag;
                }
                list.answered_at = now_secs;
                answered = true;
            }
            Err(fault) => eprintln!("[zo] model prices: {provider}: {}", model_discovery::failure_line(&fault)),
        }
    }
    if answered {
        if let Err(error) = model_discovery::save_to(path, &file) {
            eprintln!("[zo] model prices: could not write the live file: {error}");
        }
    }
}

/// A list that changed: every model's rows, and the etag it came under.
struct Changed {
    models: Vec<Vec<RateRow>>,
    etag: Option<String>,
}

/// Ask for one list; `None` when it has not changed since `etag`.
async fn ask(url: String, etag: Option<String>) -> Result<Option<Changed>, Fault> {
    let client = api::sync_bridge::http_client().map_err(|error| Fault::transport(&error))?;
    let request = client.get(url).timeout(HTTP_TIMEOUT).header("accept", "application/json");
    let (status, body, etag) = model_discovery::send_unless_current(request, etag).await?;
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(Fault::http(status, format!("HTTP {status}")));
    }
    let models = rows_of(&body);
    if models.is_empty() {
        return Err(Fault::unknown("the answer prices no model"));
    }
    Ok(Some(Changed { models, etag }))
}

/// Lay one model's `listed` rows over those kept from earlier answers. Priced
/// as before, it keeps its rows. With another price it gets a row from
/// `today`. What the list says of days to come is always the newest answer's.
fn lay_over(kept: &mut Vec<RateRow>, listed: Vec<RateRow>, today: i64) {
    let Some(model) = listed.first().map(|row| row.model.clone()) else {
        return;
    };
    kept.retain(|row| row.model != model || row.effective_from <= today);
    let in_force = |rows: &[RateRow]| {
        rows.iter()
            .filter(|row| row.model == model && row.effective_from <= today)
            .max_by_key(|row| row.effective_from)
            .cloned()
    };
    let Some(standing) = in_force(kept) else {
        kept.extend(listed);
        return;
    };
    if let Some(now) = in_force(&listed) {
        if (now.rates, &now.long_context) != (standing.rates, &standing.long_context) {
            kept.retain(|row| row.model != model || row.effective_from < today);
            kept.push(RateRow::listed(now.model, today, now.rates, now.long_context));
        }
    }
    kept.extend(listed.into_iter().filter(|row| row.effective_from > today));
}

/// The rows of every model a list prices, each model's oldest first.
fn rows_of(list: &str) -> Vec<Vec<RateRow>> {
    #[derive(Deserialize)]
    struct List {
        models: BTreeMap<String, Value>,
    }
    serde_json::from_str::<List>(list)
        .map(|list| list.models)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(id, model)| serde_json::from_value::<Listed>(model).ok()?.rows(&id))
        .collect()
}

/// One model as a list prices it, in USD per million tokens.
#[derive(Deserialize)]
struct Listed {
    #[serde(rename = "type")]
    kind: String,
    release_date: Day,
    cost: Cost,
}

#[derive(Deserialize)]
struct Cost {
    text: TextCost,
}

#[derive(Deserialize)]
struct TextCost {
    input: Side,
    output: Side,
}

/// What one direction costs, and the changes to it that depend on the request.
#[derive(Deserialize)]
struct Side {
    unit: Option<String>,
    price: f64,
    #[serde(default)]
    cache: CachePrices,
    #[serde(default)]
    overrides: Vec<Override>,
}

#[derive(Default, Deserialize)]
struct CachePrices {
    read: Option<f64>,
    write: Option<WritePrice>,
}

/// A cache write has one price, or one for each lifetime (`5m`, `1h`).
#[derive(Deserialize)]
#[serde(untagged)]
enum WritePrice {
    Flat(f64),
    ByLifetime(BTreeMap<String, f64>),
}

/// One change. The list tells its readers to skip a rule whose condition they
/// do not know: such a rule has no condition here, and never holds.
#[derive(Deserialize)]
struct Override {
    #[serde(deserialize_with = "known_condition")]
    when: Option<Condition>,
    price: Option<f64>,
    #[serde(default)]
    cache: CachePrices,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Condition {
    context: Option<Bound<i64>>,
    date: Option<Bound<Day>>,
    not: Option<Value>,
}

fn known_condition<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Condition>, D::Error> {
    // zo sends no batch, so a rule that leaves batches out speaks for it.
    let but_batches = json!({"batch": {"equals": true}});
    let when = serde_json::from_value::<Condition>(Value::deserialize(deserializer)?).ok();
    Ok(when.filter(|when| when.not.as_ref().is_none_or(|not| *not == but_batches)))
}

/// One bound, as the list writes it: `{"gte": "2027-01-12"}`.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Bound<T> {
    Gt(T),
    Gte(T),
    Lt(T),
    Lte(T),
}

#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "String")]
struct Day(i64);

impl TryFrom<String> for Day {
    type Error = &'static str;

    fn try_from(date: String) -> Result<Self, Self::Error> {
        pricing_day(&date).map(Self).ok_or("expected a date")
    }
}

impl From<Day> for i64 {
    fn from(day: Day) -> Self {
        day.0
    }
}

impl<T: Copy + Into<i64>> Bound<T> {
    /// The first value past the bound.
    fn edge(self) -> i64 {
        let (at, past): (T, i64) = match self {
            Self::Gte(at) | Self::Lt(at) => (at, 0),
            Self::Gt(at) | Self::Lte(at) => (at, 1),
        };
        let at: i64 = at.into();
        at + past
    }

    fn holds(self, value: i64) -> bool {
        match self {
            Self::Gt(_) | Self::Gte(_) => value >= self.edge(),
            Self::Lt(_) | Self::Lte(_) => value < self.edge(),
        }
    }
}

impl Override {
    fn holds(&self, day: i64, prompt: i64) -> bool {
        self.when.as_ref().is_some_and(|when| {
            when.date.is_none_or(|date| date.holds(day)) && when.context.is_none_or(|context| context.holds(prompt))
        })
    }
}

impl Listed {
    /// The model's rows: one from its release and one from every later day the
    /// list has another price for. `None` when a row cannot say what it costs.
    fn rows(&self, id: &str) -> Option<Vec<RateRow>> {
        let TextCost { input, output } = &self.cost.text;
        let by_token = |side: &Side| side.unit.as_deref().is_none_or(|unit| unit == "token");
        if self.kind != "chat" || !by_token(input) || !by_token(output) {
            return None;
        }
        let conditions = || input.overrides.iter().chain(&output.overrides).filter_map(|change| change.when.as_ref());
        let long: BTreeSet<i64> = conditions().filter_map(|when| Some(when.context?.edge())).collect();
        // A row has one threshold.
        if long.len() > 1 {
            return None;
        }
        let released = self.release_date.0;
        let mut days: BTreeSet<i64> = conditions().filter_map(|when| Some(when.date?.edge())).collect();
        days.insert(released);
        days.range(released..)
            .map(|&day| {
                let long_context = match long.first() {
                    Some(&edge) => Some(LongContext {
                        threshold_tokens: u64::try_from(edge - 1).ok()?,
                        rates: self.rates(day, edge)?,
                    }),
                    None => None,
                };
                Some(RateRow::listed(id.to_string(), day, self.rates(day, 0)?, long_context))
            })
            .collect()
    }

    /// What a request on `day` with a prompt of `prompt` tokens pays: the
    /// standing prices under every change that holds, in the list's order.
    fn rates(&self, day: i64, prompt: i64) -> Option<Rates> {
        let TextCost { input, output } = &self.cost.text;
        let mut rates = Rates {
            input: input.price,
            output: output.price,
            cache_read: None,
            cache_write: None,
            cache_write_1h: None,
        };
        input.cache.apply(&mut rates);
        for change in input.overrides.iter().filter(|change| change.holds(day, prompt)) {
            rates.input = change.price.unwrap_or(rates.input);
            change.cache.apply(&mut rates);
        }
        for change in output.overrides.iter().filter(|change| change.holds(day, prompt)) {
            rates.output = change.price.unwrap_or(rates.output);
        }
        let cached = [rates.cache_read, rates.cache_write, rates.cache_write_1h];
        // Zero is what a list writes for a price it does not have.
        (rates.input > 0.0 && rates.output > 0.0 && cached.into_iter().flatten().all(|rate| rate >= 0.0)).then_some(rates)
    }
}

impl CachePrices {
    fn apply(&self, rates: &mut Rates) {
        rates.cache_read = self.read.or(rates.cache_read);
        match &self.write {
            Some(WritePrice::Flat(price)) => rates.cache_write = Some(*price),
            Some(WritePrice::ByLifetime(prices)) => {
                let shortest = prices.iter().min_by_key(|(lifetime, _)| lifetime_secs(lifetime));
                rates.cache_write = shortest.map(|(_, price)| *price);
                rates.cache_write_1h = prices.get("1h").copied();
            }
            None => {}
        }
    }
}

/// The seconds of a lifetime such as `30m`; one it cannot read is the longest.
fn lifetime_secs(lifetime: &str) -> u64 {
    let digits = lifetime.trim_end_matches(|unit: char| unit.is_ascii_alphabetic());
    let unit = match &lifetime[digits.len()..] {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return u64::MAX,
    };
    digits.parse::<u64>().map_or(u64::MAX, |count| count.saturating_mul(unit))
}

#[cfg(test)]
mod tests {
    use super::{lay_over, pricing_day, rows_of, RateRow};
    use serde_json::{json, Value};

    fn day(date: &str) -> i64 {
        pricing_day(date).expect("a date")
    }

    fn listed(cost: &Value) -> Vec<RateRow> {
        let list = json!({"models": {"acme-1": {"type": "chat", "release_date": "2026-10-13", "cost": cost}}});
        rows_of(&list.to_string()).pop().unwrap_or_default()
    }

    /// Each row as `[from, input, output, read, write, hour write, threshold, long input, long output]`.
    fn told(rows: &[RateRow]) -> Value {
        rows.iter()
            .map(|row| {
                let written = serde_json::to_value(row).expect("a row");
                let (rates, long) = (&written["rates"], &written["long_context"]);
                json!([
                    written["effective_from"], rates["input"], rates["output"], rates["cache_read"], rates["cache_write"],
                    rates["cache_write_1h"], long["threshold_tokens"], long["rates"]["input"], long["rates"]["output"]
                ])
            })
            .collect()
    }

    /// Every shape the lists wrote on 2026-12-23, over an invented model.
    #[test]
    fn every_shape_of_price_becomes_a_row() {
        for (shape, input, output, rows) in [
            (
                "a write for five minutes and one for an hour",
                json!({"price": 4, "cache": {"read": 0.2, "write": {"5m": 5, "1h": 8}}}),
                json!({"price": 20}),
                json!([["2026-10-13", 4.0, 20.0, 0.2, 5.0, 8.0, null, null, null]]),
            ),
            (
                "writes that live other lengths: the shortest, and no hour",
                json!({"price": 8, "cache": {"read": 0.4, "write": {"12h": 20, "30m": 10}}}),
                json!({"price": 40}),
                json!([["2026-10-13", 8.0, 40.0, 0.4, 10.0, null, null, null, null]]),
            ),
            (
                "no price for a write",
                json!({"price": 2, "cache": {"read": 0.2}}),
                json!({"price": 12}),
                json!([["2026-10-13", 2.0, 12.0, 0.2, null, null, null, null, null]]),
            ),
            (
                "a prompt longer than a mark",
                json!({"price": 2, "overrides": [{"when": {"context": {"gt": 272_000}}, "price": 4}]}),
                json!({"price": 12, "overrides": [{"when": {"context": {"gt": 272_000}}, "price": 18}]}),
                json!([["2026-10-13", 2.0, 12.0, null, null, null, 272_000, 4.0, 18.0]]),
            ),
            (
                "a prompt that reaches a mark",
                json!({"price": 2, "overrides": [{"when": {"context": {"gte": 200_000}}, "price": 4}]}),
                json!({"price": 12}),
                json!([["2026-10-13", 2.0, 12.0, null, null, null, 199_999, 4.0, 12.0]]),
            ),
            (
                "a price announced for a day to come",
                json!({"price": 4, "cache": {"read": 0.2}, "overrides": [{
                    "when": {"date": {"gte": "2027-01-12"}, "not": {"batch": {"equals": true}}},
                    "price": 5, "cache": {"read": 0.2, "write": 6}
                }]}),
                json!({"price": 20}),
                json!([
                    ["2026-10-13", 4.0, 20.0, 0.2, null, null, null, null, null],
                    ["2027-01-12", 5.0, 20.0, 0.2, 6.0, null, null, null, null]
                ]),
            ),
            (
                "an offer that ends",
                json!({"price": 4, "overrides": [{"when": {"date": {"lt": "2027-01-01"}}, "price": 2}]}),
                json!({"price": 20}),
                json!([
                    ["2026-10-13", 2.0, 20.0, null, null, null, null, null, null],
                    ["2027-01-01", 4.0, 20.0, null, null, null, null, null, null]
                ]),
            ),
            (
                "a rule about something else is skipped, as the list asks",
                json!({"price": 4, "overrides": [
                    {"when": {"service_tier": {"equals": "priority"}}, "price": 8},
                    {"when": {"date": {"gte": "2027-01-12"}, "not": {"region": {"equals": "global"}}}, "price": 9}
                ]}),
                json!({"price": 20}),
                json!([["2026-10-13", 4.0, 20.0, null, null, null, null, null, null]]),
            ),
        ] {
            let cost = json!({"text": {"input": input, "output": output}});
            assert_eq!(told(&listed(&cost)), rows, "{shape}");
        }
    }

    #[test]
    fn a_price_a_row_cannot_hold_is_left_out() {
        let side = |price: f64| json!({"price": price});
        for (why, cost) in [
            ("no price", json!({"text": {"input": side(4.0)}})),
            ("zero", json!({"text": {"input": side(0.0), "output": side(0.0)}})),
            ("below zero", json!({"text": {"input": {"price": 4, "cache": {"read": -1}}, "output": side(20.0)}})),
            ("another unit", json!({"text": {"input": {"unit": "character", "price": 4}, "output": side(20.0)}})),
            (
                "two marks",
                json!({"text": {
                    "input": {"price": 4, "overrides": [{"when": {"context": {"gt": 100}}, "price": 8}]},
                    "output": {"price": 20, "overrides": [{"when": {"context": {"gt": 200}}, "price": 30}]}
                }}),
            ),
        ] {
            assert!(listed(&cost).is_empty(), "{why}");
        }
        assert!(rows_of("<html>").is_empty() && rows_of("{}").is_empty(), "not a list");
        let picture = json!({"models": {"acme-1": {"type": "image", "release_date": "2026-10-13", "cost":
            {"text": {"input": side(4.0), "output": side(20.0)}}}}});
        assert!(rows_of(&picture.to_string()).is_empty(), "not a chat model");
    }

    #[test]
    fn a_price_that_moved_gets_a_row_from_the_day_it_was_seen() {
        let at = |input: f64| listed(&json!({"text": {"input": {"price": input}, "output": {"price": 20}}}));
        let from_and_input = |rows: &[RateRow]| -> Vec<(i64, f64)> {
            let mut told: Vec<_> = rows.iter().map(|row| (row.effective_from, row.rates.input)).collect();
            told.sort_by_key(|(from, _)| *from);
            told
        };
        let released = day("2026-10-13");
        let mut kept = Vec::new();
        lay_over(&mut kept, at(4.0), day("2026-12-01"));
        lay_over(&mut kept, at(4.0), day("2026-12-02"));
        assert_eq!(from_and_input(&kept), [(released, 4.0)], "the same price is the same row");

        lay_over(&mut kept, at(3.0), day("2026-12-10"));
        lay_over(&mut kept, at(3.0), day("2026-12-11"));
        assert_eq!(from_and_input(&kept), [(released, 4.0), (day("2026-12-10"), 3.0)]);

        // Corrected within the day: the day has one price.
        lay_over(&mut kept, at(2.0), day("2026-12-12"));
        lay_over(&mut kept, at(2.5), day("2026-12-12"));
        assert_eq!(from_and_input(&kept)[2..], [(day("2026-12-12"), 2.5)]);
    }

    #[test]
    fn what_is_announced_follows_the_newest_answer() {
        let from = |date: &str| {
            let change = json!({"when": {"date": {"gte": date}}, "price": 9});
            listed(&json!({"text": {"input": {"price": 4, "overrides": [change]}, "output": {"price": 20}}}))
        };
        let days = |rows: &[RateRow]| rows.iter().map(|row| row.effective_from).collect::<Vec<_>>();
        let released = day("2026-10-13");
        let mut kept = Vec::new();
        lay_over(&mut kept, from("2027-01-12"), day("2026-12-01"));
        lay_over(&mut kept, from("2027-02-01"), day("2026-12-02"));
        assert_eq!(days(&kept), [released, day("2027-02-01")], "the day moved");
        lay_over(&mut kept, from("2027-02-01"), day("2027-02-03"));
        assert_eq!(days(&kept), [released, day("2027-02-01")], "the announced row is the one in force");
    }
}
