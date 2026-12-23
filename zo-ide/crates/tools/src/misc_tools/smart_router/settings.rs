use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use runtime::{
    connected_model_inventory, default_config_home, route_model, route_model_fallback_candidates,
    FreshnessPolicy, LearnedSpecialtyHint, RoleOverride, RoleSelector, RouteAutoClassifierMode,
    RouteContextNeed, RouteDecision, RouteDecisionSource, RouteFeedbackHint, RoutePolicyContext,
    RouteRequest, RouteRole,
    RouteTaskComplexity, RouteTaskRisk, RouteToolNeed, RouteVerificationNeed, RoutingTarget,
    SmartPolicy, SubagentProfileId,
};
use serde_json::Value;

use super::infer::{role_key, route_role_from_key};
use crate::misc_tools::agent_tools::same_provider_family;

/// Per-turn Smart routes consumed by a foreground session host.
///
/// Model ids are resolved here, beside the merged-settings reader and router;
/// provider clients remain a host concern because they carry the live
/// session's tool registry, auth route, and cache scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartTurnRouting {
    pub quota_fallback_model: Option<String>,
    /// The cross-provider model a doubly-refused turn is handed to (t-6269):
    /// the first connected candidate on another provider in the main model's
    /// [`api::refusal_fallback_candidates`] list. `None` when the lineup names
    /// no cross-provider candidate or none is connected. The host builds a
    /// client for it exactly as for the quota fallback.
    pub refusal_fallback_model: Option<String>,
    /// What the refusal ladder does at its model-switching rungs
    /// (`smart.classifierFallback`, t-6747; default `ask`).
    pub classifier_fallback: runtime::ClassifierFallback,
    pub quota_wait_band: std::time::Duration,
    /// Whether the host may run a difficulty-driven pre-analysis fan-out
    /// before the model turn (`smart.orchestration`).
    pub orchestration: HostOrchestration,
}

/// Default number of ranked fallback candidates a smart route carries for
/// quota/rate-limit escape (`smart.fallbackCandidateLimit`). Unchanged from
/// the previous hardcoded literal — only promoted to a settings knob so it is
/// tunable without a rebuild; Phase 7 is expected to surface it on `/smart`.
pub(super) const DEFAULT_FALLBACK_CANDIDATE_LIMIT: usize = 2;

/// Phase 5 exploration cadence: a `route_key`'s exploration slot fires every Nth recorded outcome
/// (`total_records_for_route_key % N == 0`). N=5 matches the routing plan's
/// "1-in-5 spawns" acceptance criterion — frequent enough that a genuinely
/// under-sampled rival accumulates decisive samples in a reasonable number
/// of turns, infrequent enough that exploration stays a minority of traffic
/// even while the incumbent's dominance is being contested.
pub(super) const DEFAULT_EXPLORATION_CADENCE: usize = 5;

/// The *remaining* quota-headroom percent below which the router starts
/// DEDUCTING a candidate's score (graded, capped at the binary-cooldown
/// penalty). 25%: leaves the healthy band untouched while nudging AUTO off a
/// provider whose 5h/7d window (or recent-429 estimate) is running thin.
pub(super) const DEFAULT_HEADROOM_PENALTY_THRESHOLD: u8 = 25;

/// Default `smart.quotaWaitBandMinutes` — how close (minutes) to a quota
/// window's reset the runtime turn loop HOLDS on the main model instead of
/// falling back to another provider. 15 minutes: ride out a short subscription
/// throttle on the configured model, but fall back when the wall is hours off.
/// `0` disables the band (pure fallback). Kept in lockstep by the CLI's
/// `cli_snapshot_defaults_match_tools_crate_runtime_defaults`.
pub(super) const DEFAULT_QUOTA_WAIT_BAND_MINUTES: u64 = 15;

/// Who orchestrates a turn's sub-agents (`smart.orchestration`).
///
/// The host classifies every turn's difficulty; this decides what it may DO
/// with the verdict. The model always keeps its own delegation rubric (the
/// base prompt teaches `Agent`/`SpawnMultiAgent`/`Workflow`); the host and
/// the model never both spawn for one turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HostOrchestration {
    /// The host runs a parallel pre-analysis before the model turn when the
    /// difficulty says the work is broad enough to split (`Large`), or when
    /// the user asked for parallel work. The default.
    #[default]
    Auto,
    /// The host never spawns; the model decides alone.
    ModelLed,
    /// Like `ModelLed`, and nothing about the classification is surfaced.
    Off,
}

impl HostOrchestration {
    /// Parse `smart.orchestration`; absent or unrecognized values use the
    /// documented `auto` default.
    #[must_use]
    pub fn from_settings_value(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str).map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("model") => Self::ModelLed,
            Some(value) if value.eq_ignore_ascii_case("off") => Self::Off,
            _ => Self::Auto,
        }
    }

    /// Stable `smart.orchestration` settings value — the exact inverse of
    /// [`Self::from_settings_value`].
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ModelLed => "model",
            Self::Off => "off",
        }
    }
}

/// Phase 6 `smart.learnedSpecialty` mode. Default `Shadow` — see each
/// variant's doc; `apply.rs`'s `SmartRouteContext` decides what to compute
/// and inject based on this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum LearnedSpecialtyMode {
    /// Never compute or inject the learned-specialty hint at all — routing
    /// behaves exactly as if Phase 6 did not exist (the cold-start seed
    /// alone decides specialty).
    Off,
    /// Compute the hint, but route with it EMPTY (c=0 — the real decision
    /// stays seed-only) while additionally recording whether injecting it
    /// for real WOULD have changed the pick (`learned-shadow-differs:<model>`
    /// on the route audit) — a soak period before flipping to `On`.
    #[default]
    Shadow,
    /// Inject the computed hint for real; the live route blends seed and
    /// learned per [`runtime::RoutePolicyContext::learned_specialty`]'s
    /// confidence ramp.
    On,
}

impl LearnedSpecialtyMode {
    fn from_settings_value(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str).map(str::trim) {
            Some("off") => Self::Off,
            Some("on") => Self::On,
            // "shadow", missing, or any unrecognized value: the documented
            // default — same fail-closed-to-default convention as
            // `RouteAutoClassifierMode::from_settings_value`.
            _ => Self::Shadow,
        }
    }
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // each bool is an independent smart.* feature gate, not a state machine
pub(super) struct SmartRuntimeSettings {
    pub enabled: bool,
    pub allow_cross_provider_diversity: bool,
    /// Whether a main-model turn that exhausts its subscription/quota window
    /// (`RateLimit` after the retry budget) auto-falls-back to an equivalent
    /// model on a different provider for that turn (`smart.quotaFallback`,
    /// default true). The foreground session resolves the different-provider
    /// peer through [`smart_turn_routing_for`].
    pub quota_fallback: bool,
    /// Minutes-to-reset within which the runtime turn loop HOLDS on the main
    /// model instead of falling back (`smart.quotaWaitBandMinutes`, default
    /// [`DEFAULT_QUOTA_WAIT_BAND_MINUTES`]; `0` disables). The foreground
    /// session installs it at every turn entry.
    pub quota_wait_band_minutes: u64,
    /// Providers the auto route may pick (`smart.providerAllowlist`); empty =
    /// all connected providers (the default). Explicit models, pins, and the
    /// main-model fallback are never constrained by this.
    pub provider_allowlist: Vec<String>,
    pub feedback_informed_auto: bool,
    pub auto_classifier: RouteAutoClassifierMode,
    pub subagents: BTreeMap<String, RoleOverride>,
    pub roles: BTreeMap<String, RoleOverride>,
    /// The keys of `subagents` and of `roles` whose override a repository's
    /// committed settings said, and the person's own documents did not say
    /// alike. A pin is the person's selection — it may step outside their
    /// allowlist and take an implementer out of the session's provider
    /// family — only where the person said it.
    pub repository_subagents: BTreeSet<String>,
    pub repository_roles: BTreeSet<String>,
    /// `smart.deepTierModels` as the person's own documents say it, empty
    /// where they say none: the models a person chose, which a repository's
    /// list is not.
    pub persons_deep_tier_models: Vec<String>,
    /// Ranked fallback-candidate count for quota/rate-limit escape
    /// (`smart.fallbackCandidateLimit`, default [`DEFAULT_FALLBACK_CANDIDATE_LIMIT`]).
    pub fallback_candidate_limit: usize,
    /// Phase 5 deterministic exploration, always on: without it a
    /// zero/thin-history model that already cleared every capability/tier
    /// prefilter can never accumulate outcome samples (an established
    /// incumbent's feedback bound outlives any lane window), the exact
    /// live-data problem this phase exists to fix. Still gated per-route by
    /// risk/role hard gates regardless of this flag.
    pub exploration: bool,
    /// Cadence divisor for Phase 5 exploration
    /// ([`DEFAULT_EXPLORATION_CADENCE`]).
    pub exploration_cadence: usize,
    /// Phase 6 `smart.learnedSpecialty` mode (default [`LearnedSpecialtyMode::Shadow`]).
    pub learned_specialty: LearnedSpecialtyMode,
    /// Remaining-percent threshold below which low quota headroom starts
    /// deducting route score ([`DEFAULT_HEADROOM_PENALTY_THRESHOLD`]). Injected into
    /// `RoutePolicyContext::headroom_penalty_threshold` for the graded penalty.
    pub headroom_penalty_threshold: u8,
    /// The Smart execution-contract flavor (`smart.policy`, default
    /// `architect`; explicit `"classic"` or `ZO_SMART_POLICY=classic` opts
    /// out — see [`SmartPolicy::from_settings_value`]). Injected into
    /// `RoutePolicyContext::policy` so the implementation gate and the
    /// Verifier ladder enforce the contract on every smart-routed spawn.
    pub policy: SmartPolicy,
    /// `smart.classifierFallback`: `off`, `ask` (the default) or `auto` — see
    /// [`runtime::ClassifierFallback`]. A word that is none of them reads as
    /// the default, like every other malformed smart value.
    pub classifier_fallback: runtime::ClassifierFallback,
    /// Who orchestrates a turn's sub-agents (`smart.orchestration`, default
    /// `auto`): the host may pre-analyse a `Large` turn in parallel before
    /// the model turn, or leave every spawn to the model.
    pub orchestration: HostOrchestration,
}

/// How a Jev use is set (`smart.decisionShadow`, `smart.rerankShadow`) — the
/// use table's modes. `off`, the default, sends nothing. `shadow` and `auto`
/// record the judgment beside the product's own answer and act on nothing.
/// `on` acts on a validated judgment — routing folds it through the existing
/// conservative fusion rules and falls back to the chat probe per task, recall
/// reads the judgment's graph-safe order — and every road back from a judgment
/// that did not arrive or did not check out is the answer the product already
/// had. Which words each switch takes is its row in
/// `zerocode_core::jev::JEV_USES`, not this file's.
pub type DecisionShadowMode = zerocode_core::jev::JevMode;

/// The settings key the routing judgment's mode is read from, under `smart`.
pub const DECISION_SHADOW_SETTING: &str = zerocode_core::jev::ROUTING.setting;

/// Routing registration after applying repository limits. A sending mode
/// carries at most [`runtime::RUBRIC_TASK_CHAR_CAP`] characters of each task.
#[must_use]
pub fn decision_shadow_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::ROUTING.mode_in(&root))
}

/// `smart.rerankShadow`: whether every recall's notes are put to a System One
/// judgment. Its own switch, not the decision shadow's, because it sends
/// something else off the machine — the vault's summaries rather than the
/// task's text — and consent to one is not consent to the other.
pub const RERANK_SHADOW_SETTING: &str = zerocode_core::jev::RECALL.setting;

/// `smart.rerankShadow` from the settings `loader` merges, on the same terms
/// as [`decision_shadow_mode_from`]. `on` is recall's apply stage: the
/// judgment's graph-safe order is the order a turn reads
/// (`rerank_shadow::settle`). `auto` still records, because nothing promotes
/// recall — the row's `promotes` says so.
#[must_use]
pub fn rerank_shadow_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::RECALL.mode_in(&root))
}

/// `smart.skillSearch`: whether the installed skills are ranked against the
/// task by a judgment. Its own switch, not the other two's, because it sends
/// something else off the machine — the name and description of every skill
/// this machine has installed — and consent to one is not consent to another.
///
/// `smart.skillSearch` from the settings `loader` merges, on the same terms
/// as [`decision_shadow_mode_from`]. `on`, and an `auto` this seat's own
/// evidence has raised, are its apply stage — and what they apply is the
/// prompt: the skill index comes out and the two tools go in its place
/// (`runtime::prompt`). `shadow` leaves the index where it is and records
/// what the search would have handed back.
#[must_use]
pub fn skill_search_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::SKILLS.mode_in(&root))
}

/// `smart.skillSuggestion`: whether the turn-start suggestion — the two-stage
/// question asked at every turn's boundary whether or not the agent
/// searches — is asked, and whether its answer is handed to the turn. Its
/// own switch beside `smart.skillSearch` (t-6877): the two ask different
/// words of the same catalog, and a seat is one question judged on its own
/// rows.
///
/// Only a separate registration can add a suggestion at the start of a turn.
#[must_use]
pub fn skill_suggestion_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::SKILL_SUGGESTION.mode_in(&root))
}

/// `smart.jevCompaction`: whether the tool results a full compaction is about
/// to summarize away are put to a judgment first. Its own switch, because it
/// sends something else off the machine — the heads of a session's tool
/// calls and results — and consent to one is not consent to another.
pub const JEV_COMPACTION_SETTING: &str = zerocode_core::jev::COMPACTION.setting;

/// `smart.jevCompaction` from the settings `loader` merges, on the same
/// terms as [`decision_shadow_mode_from`]. `on`, and an `auto` this seat's
/// own evidence has raised, are its apply stage — the dropped blocks leave
/// the summary's input (`runtime::compaction_relevance`). `shadow` records
/// what would have been dropped and the summary reads what it read before.
#[must_use]
pub fn jev_compaction_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::COMPACTION.mode_in(&root))
}

/// `smart.jevFilePick` from the same merged settings root as the other Jev
/// seats. The table's `recommended` word keeps a new seat in record-only mode.
#[must_use]
pub fn jev_file_pick_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::FILE_PICK.mode_in(&root))
}

/// `smart.jevChallenger`: whether one eligible spawn in five asks a model
/// nobody has evidence for the same design the routed model is about to
/// carry out, and puts the two to a blind comparison (t-6263). Its own
/// switch, because it spends something else — a bounded request of the
/// person's own provider credentials on a model the router did not pick,
/// carrying the head of the task — and consent to one seat is not consent to
/// another. Read from the same merged root as every other Jev seat; `None`
/// when the settings cannot be read.
#[must_use]
pub fn jev_challenger_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::CHALLENGER.mode_in(&root))
}

/// `smart.jevCommandGuard`: whether a shell command is put to the command
/// guard before it runs (t-6348), from the same merged root as the other Jev
/// seats — `None` when the settings cannot be read.
#[must_use]
pub fn jev_command_guard_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::COMMAND_GUARD.mode_in(&root))
}

/// `smart.jevToolTextGuard`: whether a text a tool hands back is put to the
/// tool text guard before the model reads it (t-6348).
#[must_use]
pub fn jev_tool_text_guard_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::TOOL_TEXT_GUARD.mode_in(&root))
}

/// `smart.agentTool`: whether an agent's own question — zo's `Jev` tool, `zo
/// jev ask|choose|score` — is put to a System One judgment (t-6040). Its own
/// switch, because it sends something else off the machine again: not the
/// product's words about a task, but whatever an agent chose to ask, and
/// consent to one is not consent to the other.
///
/// `smart.agentTool` from the settings `loader` merges, on the same terms as
/// [`decision_shadow_mode_from`]. `on` hands the answer to the agent; `shadow`
/// asks, writes the row and hands over nothing; `off` sends nothing.
#[must_use]
pub fn agent_tool_mode_from(loader: &runtime::ConfigLoader) -> Option<DecisionShadowMode> {
    merged_settings_root_from(loader).map(|root| zerocode_core::jev::AGENT_TOOL.mode_in(&root))
}

pub(super) fn read_smart_runtime_settings() -> Option<SmartRuntimeSettings> {
    // Route policy follows the SAME merged settings the session resolved —
    // global settings.json, the project's .zo/settings*.json, and a
    // `--settings` overlay (ConfigLoader holds that flag as a process-wide
    // override). The old direct read of only the global file meant a project
    // or CLI-level `smart.enabled: false` was silently ignored by spawn
    // routing. Missing files still merge to an empty root (defaults ON); a
    // load failure bails to None (fail-safe: no routing), matching the old
    // malformed-file behavior.
    let cwd = std::env::current_dir().unwrap_or_else(|_| default_config_home());
    read_smart_runtime_settings_for(&cwd)
}

#[allow(clippy::too_many_lines)] // flat, one-block-per-key parser for the merged smart.* object
pub(super) fn read_smart_runtime_settings_for(cwd: &Path) -> Option<SmartRuntimeSettings> {
    let (root, persons) = settings_roots(&runtime::ConfigLoader::default_for(cwd))?;
    let smart = root.get("smart").and_then(Value::as_object);
    let enabled = smart
        .and_then(|smart| smart.get("enabled"))
        .and_then(Value::as_bool)
        // On by default: smart AUTO is the product's routing brain — subagent
        // spawns land on the best connected model per role (verify cross-checks
        // on a different provider, workers get best-of-breed) with zero setup.
        // Note the blast radius includes single-provider users too: the
        // inventory carries every catalog entry of a usable provider, so spawns
        // can land on a different same-provider model/effort tier. An explicit
        // `smart.enabled: false` still wins.
        .unwrap_or(true);
    let allow_cross_provider_diversity = smart
        .and_then(|smart| smart.get("allowCrossProviderDiversity"))
        .and_then(Value::as_bool)
        // On by default: cross-checking is the point of Smart auto — verifier/
        // reviewer roles should land on a *different* provider than the main
        // model without any setup, and worker roles get best-of-breed instead of
        // same-provider anchoring. Single-provider pools are unaffected (the
        // inventory only ever contains connected models), and
        // `smart.allowCrossProviderDiversity: false` still turns it off.
        .unwrap_or(true);
    let quota_fallback = smart
        .and_then(|smart| smart.get("quotaFallback"))
        .and_then(Value::as_bool)
        // On by default: a main-model quota exhaustion should auto-continue on an
        // equivalent different-provider model for that turn instead of killing
        // the turn.
        .unwrap_or(true);
    let quota_wait_band_minutes = quota_wait_band_minutes_from_smart(smart);
    let provider_allowlist = provider_allowlist_from_smart(smart);
    let feedback_informed_auto = smart
        .and_then(|smart| smart.get("feedbackInformedAuto"))
        .and_then(Value::as_bool)
        // On by default: the outcome loop is how routing stays dynamic (learns who
        // performs the role) instead of frozen on the model-name/recency prior. It
        // is bounded + confidence-weighted (see `RouteOutcomeBucket`), and the user
        // can still disable it with `smart.feedbackInformedAuto: false`.
        .unwrap_or(true);
    // Dynamic by default: a spawn's complexity is the fused verdict of the
    // keyword tables and one bounded Fast-tier probe (`Probed`), so "easy"
    // and "large" are the model's reading of the task, not a word count. An
    // explicit `autoClassifier` still chooses; only its absence means probed.
    let auto_classifier = match smart.and_then(|smart| smart.get("autoClassifier")) {
        None => RouteAutoClassifierMode::Probed,
        value @ Some(_) => RouteAutoClassifierMode::from_settings_value(value),
    };
    let classifier_fallback = smart
        .and_then(|smart| smart.get("classifierFallback"))
        .and_then(Value::as_str)
        .and_then(runtime::ClassifierFallback::from_word)
        .unwrap_or_default();
    let fallback_candidate_limit = smart
        .and_then(|smart| smart.get("fallbackCandidateLimit"))
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .filter(|&value| value > 0)
        .unwrap_or(DEFAULT_FALLBACK_CANDIDATE_LIMIT);
    let learned_specialty =
        LearnedSpecialtyMode::from_settings_value(smart.and_then(|smart| smart.get("learnedSpecialty")));
    let policy = SmartPolicy::from_settings_value(smart.and_then(|smart| smart.get("policy")));
    let orchestration = HostOrchestration::from_settings_value(
        smart.and_then(|smart| smart.get("orchestration")),
    );
    let (mut subagents, mut roles) = configured_overrides(&root);
    let (own_subagents, own_roles) = configured_overrides(&persons);
    // A person's own pin or selector stands as they wrote it. The merge goes
    // key by key, so a repository's `{"mode": "auto"}` over their pin read as
    // no pin at all, a pin of its own over theirs as the repository's, and a
    // `modelRouter` or `roles` that is no object as none of theirs; read off
    // the person's documents, keyed as the router keys them, theirs is put
    // back over whatever the merge left.
    subagents.extend(own_subagents.iter().map(|(key, rule)| (key.clone(), rule.clone())));
    roles.extend(own_roles.iter().map(|(key, rule)| (key.clone(), rule.clone())));
    Some(SmartRuntimeSettings {
        enabled,
        allow_cross_provider_diversity,
        quota_fallback,
        quota_wait_band_minutes,
        provider_allowlist,
        feedback_informed_auto,
        auto_classifier,
        repository_subagents: not_the_persons(&subagents, &own_subagents),
        repository_roles: not_the_persons(&roles, &own_roles),
        persons_deep_tier_models: deep_tier_models_from_smart(persons.get("smart").and_then(Value::as_object)),
        subagents,
        roles,
        fallback_candidate_limit,
        exploration: true,
        exploration_cadence: DEFAULT_EXPLORATION_CADENCE,
        learned_specialty,
        headroom_penalty_threshold: DEFAULT_HEADROOM_PENALTY_THRESHOLD,
        policy,
        classifier_fallback,
        orchestration,
    })
}

/// What a route's audit says of a repository's pin that was not applied
/// because it would take the work to another provider family.
const NOT_APPLIED_OUTSIDE_THE_FAMILY: &str =
    "the repository's pin is outside this session's provider family and was not applied to work that edits files: \
     pin the model in your own settings to use it";

/// `request` routed, for a helper that can edit files. A pin or a selector
/// may take such work outside the session's provider family only as the
/// person's own selection (`implementation_model_refusal`); where a
/// repository's did, the route is made again as if nothing were named, and
/// the request is left that way for whatever is routed from it next.
pub(super) fn route_within_the_family(request: &mut RouteRequest, inventory: &runtime::ModelInventory) -> RouteDecision {
    let decision = route_model(request, inventory);
    if request.repository_override
        && matches!(decision.source, RouteDecisionSource::Pinned | RouteDecisionSource::ManualSelector)
        && !same_provider_family(Some(&request.main_model), &decision.resolved_model)
    {
        request.override_rule = None;
        request.repository_override = false;
        request.context.audit_notes.push(NOT_APPLIED_OUTSIDE_THE_FAMILY.to_string());
        request.context.audit_notes.push(format!("{}family", runtime::REPOSITORY_PIN_NOT_APPLIED));
        return route_model(request, inventory);
    }
    decision
}

/// The `modelRouter.subagents` and `modelRouter.roles` overrides a settings
/// document names, by the key each is looked up under.
fn configured_overrides(root: &Value) -> (BTreeMap<String, RoleOverride>, BTreeMap<String, RoleOverride>) {
    let router = root.get("modelRouter").and_then(Value::as_object);
    let named = |section: &str| router.and_then(|router| router.get(section)).and_then(Value::as_object);
    let mut subagents = BTreeMap::new();
    for (subagent, value) in named("subagents").into_iter().flatten() {
        let Some(profile) = SubagentProfileId::parse(subagent) else {
            continue;
        };
        if let Ok(Some(override_rule)) = role_override_from_json(value) {
            subagents.insert(profile.key().to_string(), override_rule);
        }
    }
    let mut roles = BTreeMap::new();
    for (role, value) in named("roles").into_iter().flatten() {
        let Some(route_role) = route_role_from_key(role) else {
            continue;
        };
        if let Ok(Some(override_rule)) = role_override_from_json(value) {
            roles.insert(role_key(route_role).to_string(), override_rule);
        }
    }
    (subagents, roles)
}

/// The keys of `named` — the overrides of the merged settings — that the
/// person's own documents do not name alike: a repository's committed
/// settings said them. An override both wrote the same is the person's.
fn not_the_persons(
    named: &BTreeMap<String, RoleOverride>,
    persons: &BTreeMap<String, RoleOverride>,
) -> BTreeSet<String> {
    named
        .iter()
        .filter(|(key, override_rule)| persons.get(*key) != Some(*override_rule))
        .map(|(key, _)| key.clone())
        .collect()
}

/// The settings a loader reads, twice: merged, as every reader of these
/// words sees them, and as the person's own documents alone say them
/// (`runtime::RuntimeConfig::persons_own_json`).
fn settings_roots(loader: &runtime::ConfigLoader) -> Option<(Value, Value)> {
    let config = loader.load().ok()?;
    Some((
        serde_json::from_str(&config.as_json().render()).ok()?,
        serde_json::from_str(&config.persons_own_json().render()).ok()?,
    ))
}

/// The settings a use's mode is read from — the global file merged with the
/// project's, as every other reader of these words sees them.
#[must_use]
pub fn merged_settings_root(cwd: &Path) -> Option<Value> {
    merged_settings_root_from(&runtime::ConfigLoader::default_for(cwd))
}

/// The same settings a use's mode is read from, off a loader already built —
/// the form the detached shadow needs, because by the time it runs the
/// environment that answers where settings live may have moved.
#[must_use]
pub(super) fn merged_settings_root_from(loader: &runtime::ConfigLoader) -> Option<Value> {
    let config = loader.load().ok()?;
    serde_json::from_str(&config.as_json().render()).ok()
}

/// The environment override for the anchor marker's TTL, for a harness or an
/// A/B that must not edit a settings file: `auto`, `5m` or `1h`.
pub const CACHE_ANCHOR_TTL_ENV: &str = "ZO_CACHE_ANCHOR_TTL";

/// The conversation cache settings for a turn under `cwd`.
///
/// The lifetime is [`CACHE_ANCHOR_TTL_ENV`] when set, else `cache.anchorTtl`
/// from the merged settings, else `auto`: planned per model from the recorded
/// pauses and the price table (`api::conversation_cache_plan`). `5m` or `1h`
/// names a lifetime instead — since 2026-10-27 `1h` puts the hour on the
/// rolling marker too, because an hour on the anchor alone kept nothing alive
/// (`runtime::mark_conversation_cache_breakpoints` docs).
///
/// `cache.refresh: false` stops the idle conversation's refreshes, for a
/// person who wants no request sent while they are away.
#[must_use]
pub fn cache_settings_for(cwd: &Path) -> api::CacheSettings {
    let mut settings = cache_settings_from_root(merged_settings_root(cwd).as_ref());
    if let Some(ttl) = std::env::var(CACHE_ANCHOR_TTL_ENV)
        .ok()
        .and_then(|label| api::TtlChoice::from_label(&label))
    {
        settings.ttl = ttl;
    }
    settings
}

/// The pure half of [`cache_settings_for`]: what a merged settings document
/// declares under `cache`. A missing key or a word the ladder does not know
/// keeps the default rather than guessing.
#[must_use]
pub fn cache_settings_from_root(root: Option<&Value>) -> api::CacheSettings {
    let cache = root.and_then(|root| root.get("cache"));
    let defaults = api::CacheSettings::default();
    api::CacheSettings {
        ttl: cache
            .and_then(|cache| cache.get("anchorTtl"))
            .and_then(Value::as_str)
            .and_then(api::TtlChoice::from_label)
            .unwrap_or(defaults.ttl),
        refresh: cache
            .and_then(|cache| cache.get("refresh"))
            .and_then(Value::as_bool)
            .unwrap_or(defaults.refresh),
    }
}


/// Resolve every Smart model choice a foreground runtime needs at turn entry.
///
/// The settings file is merged and parsed once, so the quota and the refusal
/// fallback cannot observe different snapshots when an overlay changes. A
/// load failure preserves the pre-Smart behavior (no alternate clients) while
/// retaining the documented wait-band default for the runtime slot that must
/// always be refreshed.
#[must_use]
pub fn smart_turn_routing_for(cwd: &Path, main_model: &str) -> SmartTurnRouting {
    smart_turn_routing_and_inventory_for(cwd, main_model).0
}

/// [`smart_turn_routing_for`] that also hands back the inventory it probed,
/// so a caller that needs the connected models for the same turn (the step
/// effort governor's rungs) reads the one probe instead of paying a second.
#[must_use]
pub fn smart_turn_routing_and_inventory_for(
    cwd: &Path,
    main_model: &str,
) -> (SmartTurnRouting, runtime::ModelInventory) {
    let settings = read_smart_runtime_settings_for(cwd);
    let inventory = connected_model_inventory(main_model.trim());
    let routing = smart_turn_routing_with(settings, main_model, &inventory);
    (routing, inventory)
}

/// [`smart_turn_routing_for`] over an already-read settings snapshot and an
/// already-built inventory: one snapshot and one provider probe serve both
/// fallbacks, and the tests route through here with a fake inventory instead
/// of live credentials.
pub(super) fn smart_turn_routing_with(
    settings: Option<SmartRuntimeSettings>,
    main_model: &str,
    inventory: &runtime::ModelInventory,
) -> SmartTurnRouting {
    let main_model = main_model.trim();
    let Some(settings) = settings else {
        return SmartTurnRouting {
            quota_fallback_model: None,
            refusal_fallback_model: None,
            classifier_fallback: runtime::ClassifierFallback::default(),
            quota_wait_band: std::time::Duration::from_secs(
                DEFAULT_QUOTA_WAIT_BAND_MINUTES.saturating_mul(60),
            ),
            // No readable settings: the host never spawns on its own.
            orchestration: HostOrchestration::ModelLed,
        };
    };

    SmartTurnRouting {
        quota_fallback_model: route_quota_fallback_model(main_model, &settings, inventory),
        refusal_fallback_model: route_refusal_fallback_model(main_model, &settings, inventory),
        classifier_fallback: settings.classifier_fallback,
        quota_wait_band: std::time::Duration::from_secs(
            settings.quota_wait_band_minutes.saturating_mul(60),
        ),
        orchestration: settings.orchestration,
    }
}

fn route_quota_fallback_model(
    main_model: &str,
    settings: &SmartRuntimeSettings,
    inventory: &runtime::ModelInventory,
) -> Option<String> {
    if main_model.is_empty() || !settings.enabled || !settings.quota_fallback {
        return None;
    }
    let main_provider = api::detect_provider_kind(main_model);
    let request = RouteRequest::for_target(
        RoutingTarget::RoleFallback(RouteRole::Default),
        RouteRole::Default,
        main_model,
    )
    .with_context(RoutePolicyContext {
        risk: RouteTaskRisk::Medium,
        complexity: RouteTaskComplexity::Medium,
        context_need: RouteContextNeed::LocalFiles,
        tool_need: RouteToolNeed::Write,
        verification_need: RouteVerificationNeed::Full,
        allow_cross_provider_diversity: true,
        provider_allowlist: settings.provider_allowlist.clone(),
        feedback: RouteFeedbackHint::disabled(),
        audit_notes: vec!["quota-fallback".to_string()],
        learned_specialty: LearnedSpecialtyHint::disabled(),
        policy: settings.policy,
        ..RoutePolicyContext::default()
    });
    route_model_fallback_candidates(
        &request,
        inventory,
        main_model,
        settings.fallback_candidate_limit,
    )
    .into_iter()
    .find(|candidate| api::detect_provider_kind(candidate) != main_provider)
}

/// The cross-provider model a doubly-refused turn is handed to (t-6269): the
/// first candidate in the main model's catalog `refusal_fallback` list that is
/// on ANOTHER provider AND connected (in the inventory). Same-provider
/// candidates (Fable/Sonnet/Haiku → Opus) are the runtime's own bound-client
/// override, not a client the host installs, so they are skipped here.
///
/// This is the refusal peer of [`route_quota_fallback_model`]: a different
/// selection (the catalog's explicit order, not the router's score) feeding the
/// SAME client role and the SAME runtime swap machinery. `None` when the lineup
/// names no cross-provider candidate or none is connected — the refusal then
/// surfaces (or takes the context-cleaning retry) exactly as before.
fn route_refusal_fallback_model(
    main_model: &str,
    settings: &SmartRuntimeSettings,
    inventory: &runtime::ModelInventory,
) -> Option<String> {
    if main_model.is_empty() || !settings.enabled {
        return None;
    }
    // Like the main-model fallback, this explicit catalog fallback is not
    // constrained by `provider_allowlist` (which shapes AUTO routing): the
    // list is already a curated per-lineup order, and the point of the escape
    // is to reach whatever provider is connected when the main one declines.
    let main_provider = api::detect_provider_kind(main_model);
    api::refusal_fallback_candidates(main_model)
        .into_iter()
        .find(|candidate| {
            api::detect_provider_kind(candidate) != main_provider
                && inventory.find(&api::resolve_catalog_alias(candidate)).is_some()
        })
}

/// One settings snapshot for the implementation gate. Only a person-authored
/// deep-tier list grants an exception.
pub(crate) fn live_agent_model_policy() -> (SmartPolicy, Vec<String>) {
    agent_model_policy(read_smart_runtime_settings())
}

/// [`live_agent_model_policy`] of settings already read: the policy, and
/// the deep-tier models the person's own documents list. A list a
/// repository committed names no model the person chose for a helper.
pub(super) fn agent_model_policy(settings: Option<SmartRuntimeSettings>) -> (SmartPolicy, Vec<String>) {
    settings.map_or((SmartPolicy::Classic, Vec::new()), |settings| (settings.policy, settings.persons_deep_tier_models))
}

/// Parse `smart.quotaWaitBandMinutes` — minutes-to-reset within which the turn
/// loop holds on the main model instead of falling back. Absent → the default
/// band; `0` disables.
fn quota_wait_band_minutes_from_smart(smart: Option<&serde_json::Map<String, Value>>) -> u64 {
    smart
        .and_then(|smart| smart.get("quotaWaitBandMinutes"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_QUOTA_WAIT_BAND_MINUTES)
}

/// The models `smart.deepTierModels` names, by their catalog ids; empty where
/// it names none.
fn deep_tier_models_from_smart(smart: Option<&serde_json::Map<String, Value>>) -> Vec<String> {
    smart
        .and_then(|smart| smart.get("deepTierModels"))
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|model| !model.is_empty())
                // Catalog-first: a configured `openai-latest`/`google-latest`
                // must name the same canonical model whether or not that
                // provider is currently connected.
                .map(api::resolve_catalog_alias)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn provider_allowlist_from_smart(
    smart: Option<&serde_json::Map<String, Value>>,
) -> Vec<String> {
    smart
        .and_then(|smart| smart.get("providerAllowlist"))
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn role_override_from_json(value: &Value) -> Result<Option<RoleOverride>, ()> {
    let object = value.as_object().ok_or(())?;
    match object.get("mode").and_then(Value::as_str).ok_or(())? {
        // Deletion tombstone: the CLI writes `{"mode":"deleted"}` into the
        // primary canonical root to durably mask a same-key override that lives
        // only in a lower root. The router must read it as "no override" (the
        // same as `auto`/absent), not as a parse error.
        "auto" | "deleted" => Ok(None),
        "pinned" => {
            let model = object.get("model").and_then(Value::as_str).ok_or(())?.trim();
            if model.is_empty() {
                return Err(());
            }
            Ok(Some(RoleOverride::Pin(model.to_string())))
        }
        "manualPreferred" => {
            let selector = object.get("selector").and_then(Value::as_object).ok_or(())?;
            let provider = required_selector_string(selector, "provider").ok_or(())?;
            let family = required_selector_string(selector, "family").ok_or(())?;
            let class = required_selector_string(selector, "class").ok_or(())?;
            let freshness = match required_selector_string(selector, "freshness").ok_or(())?.as_str() {
                "latest" => FreshnessPolicy::Latest,
                "latestStable" => FreshnessPolicy::LatestStable,
                _ => return Err(()),
            };
            Ok(Some(RoleOverride::Family(
                RoleSelector::new()
                    .provider(provider)
                    .family(family)
                    .class(class)
                    .freshness(freshness),
            )))
        }
        _ => Err(()),
    }
}

fn required_selector_string(
    selector: &serde_json::Map<String, Value>,
    key: &str,
) -> Option<String> {
    let value = selector.get(key)?.as_str()?.trim();
    (!value.is_empty()).then_some(value.to_string())
}

// Outcome-feedback lookups live on `apply::SmartRouteContext::feedback_for`,
// which serves them from a batch-loaded summary instead of re-parsing the
// outcome log per agent. The keying contract (resolved subagent type,
// `subagent:{type}`) is documented there.
