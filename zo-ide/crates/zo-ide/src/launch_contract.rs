//! The exact launch guard (design t-2516 §3, slice C).
//!
//! Opt-in. Under the contract the requested model and effort are validated
//! against the catalog facts this process actually published — BEFORE the
//! trust gate, before the session opens, before any task input can run — and
//! the launch either happens exactly as requested or fails by name.
//! Nothing here clamps an effort, snaps a model to its nearest neighbour, or
//! switches a provider on the caller's behalf; the legacy policy that does
//! those things keeps doing them for a launch that never opened this door.
//!
//! The facts are the catalog's (`api`, `model_wire_env`), reached through
//! [`CatalogFacts`] so the validation table can be pinned against a fixture
//! without reading a machine's `~/.zo`. No model name is spelled here.

use std::time::Duration;

use serde_json::{json, Value};

use crate::effort::{effort_level_label, Effort};
use crate::ide::channel::capabilities::{public_token, Contract, Requested};

/* ---- the one table: door, numbers, reasons --------------------------------
 *
 * The door is the command line: `--launch-contract <version>`.
 *
 * | number         | value | meaning                                          |
 * |----------------|-------|--------------------------------------------------|
 * | VERSION        | 1     | the guard this binary implements                 |
 * | EXIT_CODE      | 4     | a refused launch (0 done · 1 error · 2 limit · 3 interrupted are taken) |
 * | CHANNEL_HOLD   | 5 s   | how long a refused hosted launch keeps its channel so the host can read the verdict |
 *
 * Reason codes are the design's; each carries one sentence. */

pub const VERSION: u32 = 1;
pub const FLAG: &str = "--launch-contract";
pub const EXIT_CODE: u8 = 4;
pub const CHANNEL_HOLD: Duration = Duration::from_secs(5);

pub const AGENT: &str = "zo";

pub const REASONS: &[(&str, &str)] = &[
    ("unsupported-model", "the catalog has no row for the requested model; nothing is snapped to a neighbour"),
    ("unsupported-effort", "the requested effort is not a level the model's catalog row declares; nothing is clamped"),
    ("catalog-facts-unavailable", "the model's catalog row declares no effort facts, so the requested effort cannot be validated"),
    ("effective-mismatch", "the opened session does not carry the accepted selection"),
    ("exact-launch-unavailable", "this binary does not implement the requested launch contract version"),
];

/// The sentence a reason code carries.
#[must_use]
pub fn sentence(reason: &str) -> &'static str {
    REASONS.iter().find(|(code, _)| *code == reason).map_or("", |(_, words)| words)
}

/* ---- the door ---------------------------------------------------------- */

/// Which contract version the flag asks for. `Ok(None)` is nobody asking —
/// the legacy policy, which `0`/`off` names too. A value that is not a version
/// is a usage error, not a refusal.
pub fn requested_version(flag: Option<&str>) -> Result<Option<u32>, String> {
    let Some(raw) = flag else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "none") {
        return Ok(None);
    }
    trimmed
        .parse::<u32>()
        .ok()
        .filter(|version| *version > 0)
        .map(Some)
        .ok_or_else(|| format!("{FLAG} needs a version number ({VERSION}); got '{trimmed}'"))
}

/* ---- the selection and the facts --------------------------------------- */

/// The command line's selection: the raw spelling beside the resolved id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection<'a> {
    pub requested_model: Option<&'a str>,
    /// After alias resolution against the published catalog.
    pub model: &'a str,
    pub effort: Option<Effort>,
}

/// The catalog facts validation reads. One implementation reads what this
/// process published; the tests read a fixture.
pub trait CatalogFacts {
    fn known(&self, model: &str) -> bool;
    fn provider(&self, model: &str) -> &'static str;
    fn effort_levels(&self, model: &str) -> Option<Vec<api::EffortLevel>>;
}

/// The catalog this process published (`cli_args::resolve_model_alias`
/// publishes before the parser resolves the first alias).
pub struct PublishedCatalog;

impl CatalogFacts for PublishedCatalog {
    fn known(&self, model: &str) -> bool {
        // Publishing is idempotent; a launch without `--model` reaches here
        // before anything else asked the catalog to publish.
        let _ = crate::runtime_support::publish_model_catalog();
        crate::model_wire_env::selection_provenance(model).0 != "unknown"
    }
    fn provider(&self, model: &str) -> &'static str {
        crate::ide::channel::capabilities::provider_name(api::detect_provider_kind(model))
    }
    fn effort_levels(&self, model: &str) -> Option<Vec<api::EffortLevel>> {
        api::declared_effort_levels(model)
    }
}

/* ---- the verdict ------------------------------------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: &'static str,
    pub detail: String,
}

impl Refusal {
    fn new(reason: &'static str, detail: impl Into<String>) -> Self {
        Self { reason, detail: detail.into() }
    }

    /// The one line a person or a log reads.
    #[must_use]
    pub fn line(&self) -> String {
        format!("zo: launch refused ({}) — {}: {}", self.reason, sentence(self.reason), self.detail)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    /// The resolved model id, frozen for this launch.
    pub model: String,
    /// The requested level's canonical spelling, when one was requested.
    pub effort: Option<&'static str>,
    pub provider: &'static str,
}

/// Validate one launch. Every refusal names its reason; nothing is retried
/// with a weaker selection.
pub fn validate(selection: &Selection<'_>, facts: &dyn CatalogFacts) -> Result<Accepted, Refusal> {
    let model = selection.model;
    if !facts.known(model) {
        let spelled = selection
            .requested_model
            .filter(|raw| *raw != model)
            .map(|raw| format!(" (requested as '{raw}')"))
            .unwrap_or_default();
        return Err(Refusal::new("unsupported-model", format!("'{model}' has no catalog row{spelled}")));
    }
    let provider = facts.provider(model);
    let effort = match selection.effort {
        None => None,
        Some(policy @ (Effort::Smart | Effort::Off)) => {
            return Err(Refusal::new(
                "unsupported-effort",
                format!("'{}' is a policy, not a fixed level; an exact launch needs a level the row declares", policy.canonical()),
            ));
        }
        Some(level) => {
            let wanted = level.level().ok_or_else(|| Refusal::new("unsupported-effort", "the level has no wire encoding"))?;
            let Some(declared) = facts.effort_levels(model) else {
                return Err(Refusal::new(
                    "catalog-facts-unavailable",
                    format!("'{model}' declares no effort levels; '{}' cannot be validated", level.canonical()),
                ));
            };
            if !declared.contains(&wanted) {
                let listed: Vec<&str> = declared.iter().copied().map(effort_level_label).collect();
                return Err(Refusal::new(
                    "unsupported-effort",
                    format!("'{}' is not declared for '{model}' (declared: {})", level.canonical(), listed.join(", ")),
                ));
            }
            Some(level.canonical())
        }
    };
    Ok(Accepted { model: model.to_string(), effort, provider })
}

/// After the session opened: the accepted selection must be the one the
/// session carries. Preferences, resume metadata or a runtime rebuild that
/// re-chose it end the launch here, before a turn.
pub fn confirm_effective(accepted: &Accepted, model: &str, effort: Option<&str>) -> Result<(), Refusal> {
    if model != accepted.model {
        return Err(Refusal::new(
            "effective-mismatch",
            format!("accepted model '{}', the session opened '{model}'", accepted.model),
        ));
    }
    if let Some(wanted) = accepted.effort.filter(|wanted| Some(*wanted) != effort) {
        return Err(Refusal::new(
            "effective-mismatch",
            format!("accepted effort '{wanted}', the session opened '{}'", effort.unwrap_or("none")),
        ));
    }
    Ok(())
}

/// The receipt the capability snapshot carries, for either verdict.
#[must_use]
pub fn contract(requested: &Requested, outcome: &Result<Accepted, Refusal>) -> Contract {
    let requested = json!({
        "agent": AGENT,
        "model": requested.model.as_deref().and_then(public_token),
        "effort": requested.effort.as_deref().and_then(public_token),
    });
    match outcome {
        Ok(accepted) => Contract {
            version: VERSION,
            requested,
            effective: json!({"agent": AGENT, "provider": accepted.provider,
                "model": public_token(&accepted.model), "effort": accepted.effort}),
            verdict: "accepted",
            reason: None,
        },
        Err(refusal) => Contract {
            version: VERSION,
            requested,
            effective: Value::Null,
            verdict: "refused",
            reason: Some(refusal.reason),
        },
    }
}

/* ---- the guard, as main reads it --------------------------------------- */

/// A launch the contract accepted, with everything the snapshot needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guarded {
    pub accepted: Accepted,
    pub contract: Contract,
}

/// A launch the contract refused: the receipt a host reads and the refusal
/// itself. Boxed inside [`Failure`] so the usage-error variant does not carry
/// its weight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub contract: Contract,
    pub refusal: Refusal,
}

/// Why a guarded launch did not proceed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The door was misused (a bad version): a usage error, exit 1, nothing
    /// validated.
    Usage(String),
    /// The contract refused the selection by name: exit [`EXIT_CODE`], the
    /// verdict published where a host can read it.
    Refused(Box<Refused>),
}

/// Decide the launch. `Ok(None)` is the legacy policy — no door was opened.
pub fn guard(flag: Option<&str>, requested: &Requested, selection: &Selection<'_>, facts: &dyn CatalogFacts) -> Result<Option<Guarded>, Failure> {
    let Some(version) = requested_version(flag).map_err(Failure::Usage)? else {
        return Ok(None);
    };
    if version != VERSION {
        return Err(Failure::Usage(format!(
            "exact-launch-unavailable: {} (asked for {version}, this zo implements {VERSION})",
            sentence("exact-launch-unavailable")
        )));
    }
    let outcome = validate(selection, facts);
    let contract = contract(requested, &outcome);
    match outcome {
        Ok(accepted) => Ok(Some(Guarded { accepted, contract })),
        Err(refusal) => Err(Failure::Refused(Box::new(Refused { contract, refusal }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::EffortLevel as L;

    /// Fixture facts: one Anthropic-shaped row with a ceiling below `ultra`,
    /// one OpenAI-shaped row with every rung, one row declaring nothing.
    /// Placeholder ids, not a shipped ranking.
    struct Fixture;
    impl CatalogFacts for Fixture {
        fn known(&self, model: &str) -> bool {
            ["fixture-model-v2", "fixture-openai", "fixture-bare"].contains(&model)
        }
        fn provider(&self, model: &str) -> &'static str {
            if model == "fixture-openai" { "openai" } else { "anthropic" }
        }
        fn effort_levels(&self, model: &str) -> Option<Vec<L>> {
            match model {
                "fixture-model-v2" => Some(vec![L::Low, L::Medium, L::High, L::Xhigh, L::Max]),
                "fixture-openai" => Some(vec![L::Low, L::Medium, L::High, L::Xhigh, L::Max, L::Ultra]),
                _ => None,
            }
        }
    }

    fn selection<'a>(raw_model: Option<&'a str>, model: &'a str, raw_effort: Option<&str>) -> Selection<'a> {
        Selection { requested_model: raw_model, model, effort: raw_effort.and_then(Effort::from_token) }
    }

    /// One row: its name, the command line's selection, and the expected
    /// verdict — `Ok((model, effort))` or `Err(reason)`.
    type Row<'a> = (&'a str, Selection<'a>, Result<(&'a str, Option<&'a str>), &'a str>);

    #[test]
    fn the_validation_table() {
        let rows: Vec<Row<'_>> = vec![
            ("known alias resolves and is kept", selection(Some("fixture-alias"), "fixture-model-v2", Some("high")), Ok(("fixture-model-v2", Some("high")))),
            ("literal id with no effort", selection(Some("fixture-model-v2"), "fixture-model-v2", None), Ok(("fixture-model-v2", None))),
            ("unknown model is never snapped", selection(Some("fixture-modle-v2"), "fixture-modle-v2", Some("high")), Err("unsupported-model")),
            ("effort the row does not declare", selection(Some("fixture-alias"), "fixture-model-v2", Some("ultra")), Err("unsupported-effort")),
            ("row with every rung takes the top one", selection(Some("fixture-openai"), "fixture-openai", Some("ultra")), Ok(("fixture-openai", Some("ultra")))),
            ("row without effort facts", selection(Some("fixture-bare"), "fixture-bare", Some("high")), Err("catalog-facts-unavailable")),
            ("smart is a policy, not a level", selection(Some("fixture-alias"), "fixture-model-v2", Some("smart")), Err("unsupported-effort")),
            ("off is a policy, not a level", selection(Some("fixture-alias"), "fixture-model-v2", Some("off")), Err("unsupported-effort")),
        ];
        for (name, selection, expected) in rows {
            let actual = validate(&selection, &Fixture)
                .map(|accepted| (accepted.model, accepted.effort))
                .map_err(|refusal| refusal.reason);
            let expected = expected.map(|(model, effort)| (model.to_string(), effort));
            assert_eq!(actual, expected, "{name}");
        }
    }

    #[test]
    fn every_refusal_reason_is_in_the_table_and_carries_a_sentence() {
        for (code, words) in REASONS {
            assert!(!words.is_empty(), "{code}");
            assert_eq!(sentence(code), *words);
        }
        let refusal = validate(&selection(Some("fixture-alias"), "fixture-model-v2", Some("ultra")), &Fixture).unwrap_err();
        assert!(REASONS.iter().any(|(code, _)| *code == refusal.reason));
        let line = refusal.line();
        assert!(line.contains("unsupported-effort") && line.contains("ultra") && line.contains("fixture-model-v2"), "{line}");
        assert!(line.contains("low, medium, high, xhigh, max"), "the declared levels are named: {line}");
    }

    #[test]
    fn the_receipt_names_both_verdicts_and_never_the_provider_wire() {
        let requested = Requested { model: Some("fixture-alias".into()), effort: Some("high".into()) };
        let accepted = contract(&requested, &validate(&selection(Some("fixture-alias"), "fixture-model-v2", Some("high")), &Fixture));
        assert_eq!(accepted.verdict, "accepted");
        assert_eq!(accepted.reason, None);
        assert_eq!(accepted.requested, json!({"agent":"zo","model":"fixture-alias","effort":"high"}));
        assert_eq!(accepted.effective, json!({"agent":"zo","provider":"anthropic","model":"fixture-model-v2","effort":"high"}));
        let refused = contract(&requested, &validate(&selection(Some("fixture-alias"), "fixture-model-v2", Some("ultra")), &Fixture));
        assert_eq!((refused.verdict, refused.reason), ("refused", Some("unsupported-effort")));
        assert!(refused.effective.is_null());
        assert_eq!(refused.version, VERSION);
    }

    #[test]
    fn the_effective_selection_must_match_what_was_accepted() {
        let accepted = Accepted { model: "fixture-model-v2".into(), effort: Some("high"), provider: "anthropic" };
        assert!(confirm_effective(&accepted, "fixture-model-v2", Some("high")).is_ok());
        assert_eq!(confirm_effective(&accepted, "fixture-preferred", Some("high")).unwrap_err().reason, "effective-mismatch");
        assert_eq!(confirm_effective(&accepted, "fixture-model-v2", Some("medium")).unwrap_err().reason, "effective-mismatch");
        let unpinned = Accepted { effort: None, ..accepted };
        assert!(confirm_effective(&unpinned, "fixture-model-v2", Some("medium")).is_ok());
    }

    #[test]
    fn the_flag_names_a_version_and_zero_is_an_ordinary_launch() {
        assert_eq!(requested_version(None), Ok(None));
        assert_eq!(requested_version(Some("1")), Ok(Some(1)));
        assert_eq!(requested_version(Some("2")), Ok(Some(2)));
        assert_eq!(requested_version(Some("0")), Ok(None));
        assert_eq!(requested_version(Some("off")), Ok(None));
        assert!(requested_version(Some("soon")).is_err());
    }
}
