use runtime::{RouteAutoClassifierMode, RouteConfidence, RouteShapeKind, RouteTaskComplexity};

use super::evidence::{infer_route_shape_evidence, shape_input_with_evidence, RouteEvidenceInput};
use super::settings::HostOrchestration;
use crate::fanout::{fanout_width_for, MIN_FANOUT_SUBTASKS};
use super::infer::infer_route_role;
use super::metadata::{classify_task_metadata, TaskMetadataInput};
use super::planner::plan_agent_needs;
use super::shape::select_route_shape;

/// Smart-routing assessment of a whole turn (the user's prompt). The host
/// orchestrator consults this to *drive* a route decision when its own
/// (multilingual) keyword classifier finds no delegation signal, so the smart
/// routing layer can influence orchestration rather than only model selection.
///
/// Pure and deterministic: it reads no settings and performs no IO, so it is
/// safe to call from the host's per-turn route classifier (which is unit-tested
/// as a pure function). Uses provider-free deterministic classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnOrchestrationHint {
    /// The canonical route shape the evidence suggests for this turn.
    pub shape: RouteShapeKind,
    /// How many distinct agent needs the planner found (0 → no delegation value).
    pub need_count: usize,
    /// Confidence in the suggested shape.
    pub confidence: RouteConfidence,
    /// The shape the person EXPLICITLY asked for in the turn text — the
    /// evidence pipeline's `requested_shape`, kept whole. Surfaced separately
    /// because the decision `shape` is the *natural* shape, which stays `Solo`
    /// whenever the need plan is empty — so an explicit request would
    /// otherwise be lost. Kept as the shape, not a yes/no: "one specialist"
    /// and "in parallel" are both delegation, but only one of them asks for
    /// lanes (t-3854).
    pub requested_shape: Option<RouteShapeKind>,
    /// The ONE model the person named in the turn's own words, as its
    /// canonical id ("fable 검토 받아" → `claude-fable-5-1`), or `None` when
    /// they named none — or more than one, which is a comparison, not a pin.
    /// The spawn door reads it as a person pin that outranks the assistant's
    /// `model` argument (2026-09-09: a Gemini parent read Fable as a persona
    /// and spawned the reviewer on the default Opus).
    pub user_named_model: Option<&'static str>,
}

impl TurnOrchestrationHint {
    /// The person asked to delegate in any shape ("use one specialist", "in
    /// parallel").
    #[must_use]
    pub fn user_requested_delegation(&self) -> bool {
        self.requested_shape
            .is_some_and(|requested| !matches!(requested, RouteShapeKind::Solo))
    }

    /// The person asked for NO delegation ("solo", "no agents"): the host must
    /// not pre-spawn on such a turn whatever the difficulty says.
    #[must_use]
    pub fn user_requested_solo(&self) -> bool {
        matches!(self.requested_shape, Some(RouteShapeKind::Solo))
    }
}

/// Whether a shape is independent lanes — the only shapes a parallel split
/// serves. One reading for both what the person asked for and what the
/// evidence found, so the two can never disagree about what "parallel" means.
fn shape_runs_lanes(shape: RouteShapeKind) -> bool {
    matches!(
        shape,
        RouteShapeKind::ParallelLanes | RouteShapeKind::ParallelRepairLoop
    )
}

/// The one model the person named in their prose, exactly.
///
/// Words are cut at anything that is not part of a model id (letters, digits,
/// `.`, `-`, `_`, `[`/`]` for `opus[1m]`), so a Korean particle glued to the
/// name (`opus로`) still yields the name. Each word is read by
/// [`api::exact_model_reference`] — exact aliases and ids only, no near-miss —
/// and only a single distinct model counts: "opus가 짠 코드를 fable로 검토해"
/// names two and pins neither.
/// The punctuation a model id may carry besides letters and digits —
/// `gpt-5.6`, `claude_x`, `opus[1m]`. Everything else, a Korean particle
/// included, ends the word.
const MODEL_ID_PUNCTUATION: [char; 5] = ['.', '-', '_', '[', ']'];
/// Punctuation that may trail a name in prose (`fable.`, `opus-`) and is
/// not part of it.
const MODEL_ID_TRAILING_PUNCTUATION: [char; 2] = ['.', '-'];

#[must_use]
pub fn user_named_model(user_text: &str) -> Option<&'static str> {
    let mut named: Option<&'static str> = None;
    for word in user_text
        .split(|c: char| !(c.is_ascii_alphanumeric() || MODEL_ID_PUNCTUATION.contains(&c)))
        .map(|word| word.trim_matches(MODEL_ID_TRAILING_PUNCTUATION))
        .filter(|word| !word.is_empty())
    {
        let Some(model) = api::exact_model_reference(word) else {
            continue;
        };
        match named {
            None => named = Some(model),
            Some(first) if first == model => {}
            Some(_) => return None,
        }
    }
    named
}

/// A turn's difficulty as the keyword tables read it, asking no provider.
#[must_use]
pub fn assess_turn_deterministic(user_text: &str) -> RouteTaskComplexity {
    todays_rule("", user_text).0
}

/// The keyword tables' reading of a task's words — today's rule, the routing
/// seat's baseline (t-6342, t-6346): complexity and risk from the metadata
/// tables, and the neutral intent they never assign. A turn reads its own
/// words as the prompt, a spawn its description and prompt, as the judgment
/// reads them.
pub(super) fn todays_rule(
    description: &str,
    prompt: &str,
) -> (RouteTaskComplexity, runtime::RouteTaskRisk, runtime::RouteTaskIntent) {
    let role = infer_route_role(None, description, prompt);
    let metadata = classify_task_metadata(&TaskMetadataInput::new(None, description, prompt), role);
    (metadata.complexity, metadata.risk, runtime::RouteTaskIntent::Other)
}

/// [`assess_turn_deterministic`], and the routing seat's question about the
/// turn beside it (t-4727, t-6346): when the seat asks (any mode but `off`),
/// every turn is judged once, detached, under `attempt`. Its row is the record
/// the seat is judged by; a turn waits for no answer and runs on the tables'
/// reading.
#[must_use]
pub fn assess_turn(user_text: &str, attempt: &str) -> RouteTaskComplexity {
    // Automatic routing off is nobody's judgment to ask for — the seat's
    // included.
    if super::decision_shadow::asks_here()
        && super::settings::read_smart_runtime_settings().is_some_and(|settings| {
            settings.enabled && settings.auto_classifier != RouteAutoClassifierMode::Off
        })
    {
        let _ = super::decision_shadow::fire(
            &[("", user_text)],
            &[runtime::RoutingFacts::default()],
            &[],
            attempt,
            super::decision_shadow::DECISION_SHADOW_DEADLINE,
        );
    }
    assess_turn_deterministic(user_text)
}

/// Assess a turn's orchestration shape from smart-routing evidence (metadata
/// classifier + need planner + shape selector), reusing the exact pipeline the
/// per-agent router uses so the host and model layers agree on the taxonomy.
#[must_use]
pub fn assess_turn_orchestration(user_text: &str) -> TurnOrchestrationHint {
    let role = infer_route_role(None, "", user_text);
    let metadata = classify_task_metadata(&TaskMetadataInput::new(None, "", user_text), role);
    let needs = plan_agent_needs(&metadata);
    // The turn's text goes in as the DESCRIPTION, not as a brief: a brief is
    // what a parent hands a child (and may quote the person inside it, which
    // is why `requested_shape_haystack` refuses to read one), while these are
    // the person's own words about their own turn. Nothing else moves — the
    // evidence haystack holds the same text either way.
    let evidence = infer_route_shape_evidence(&RouteEvidenceInput {
        subagent_type: None,
        name: None,
        description: user_text,
        prompt: "",
        workflow_member: false,
        fanout_position: None,
        auto_classifier: RouteAutoClassifierMode::Deterministic,
    });
    // The user's explicitly requested shape (from the evidence pipeline) is
    // discarded by `select_route_shape`, which returns the natural shape — so
    // capture it here, whole.
    let decision = select_route_shape(&shape_input_with_evidence(&metadata, &needs, &evidence));
    TurnOrchestrationHint {
        shape: decision.shape,
        need_count: needs.len(),
        confidence: decision.confidence,
        requested_shape: evidence.requested_shape,
        user_named_model: user_named_model(user_text),
    }
}

/// What the HOST does with a turn before the model sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPrelude {
    /// Nothing: the model decides every spawn from its own delegation rubric.
    ModelLed,
    /// Split the turn into up to `width` independent read-only analyses, run
    /// them in parallel, and seat their findings in the turn's context before
    /// the model turn starts.
    Fanout { width: usize },
}

/// The host's orchestration decision for a turn, from its difficulty and its
/// shape.
///
/// A difficulty LADDER, not a keyword table: `Trivial`/`Small` never split
/// (coordination would cost more than the split saves), `Medium` stays
/// model-led (the model plans first and delegates what it must), `Large` is
/// broad enough that a parallel pre-analysis can pay for itself — but only
/// when the shape evidence already shows independent lanes. A broad turn
/// whose independence is unknown (a coupled migration, a serial change)
/// stays model-led until the model has a concrete plan; difficulty alone
/// used to buy every `Large` turn a planner call before the first main token
/// (t-3854). The width comes from the same projection the model-invoked
/// fan-out uses ([`fanout_width_for`]), so the host and the model never
/// disagree about how wide a difficulty is.
///
/// The person's own shape outranks the ladder in both directions: a request
/// for lanes is honored at the narrowest real split even where the ladder
/// would refuse; a request for any OTHER shape — one specialist, a sequence,
/// a repair loop — is a delegation the model leads, never a host split; and a
/// request for NO delegation wins over everything.
///
/// `nested` wins over all of it: a teammate's turn IS a delegation already —
/// its parent split the work and handed it this brief — so the host never
/// pre-analyses a child's brief. A brief that read as broad used to spawn a
/// decomposition helper, whose brief read as broad, whose … ("무한 스폰",
/// 2026-09-07).
#[must_use]
pub fn decide_host_prelude(
    policy: HostOrchestration,
    complexity: RouteTaskComplexity,
    hint: TurnOrchestrationHint,
    nested: bool,
) -> HostPrelude {
    if nested || !matches!(policy, HostOrchestration::Auto) {
        return HostPrelude::ModelLed;
    }
    let ladder_width = fanout_width_for(complexity);
    match hint.requested_shape {
        Some(requested) if shape_runs_lanes(requested) => HostPrelude::Fanout {
            width: ladder_width.unwrap_or(MIN_FANOUT_SUBTASKS),
        },
        Some(_) => HostPrelude::ModelLed,
        None => match (complexity, ladder_width) {
            (RouteTaskComplexity::Large, Some(width)) if shape_runs_lanes(hint.shape) => {
                HostPrelude::Fanout { width }
            }
            _ => HostPrelude::ModelLed,
        },
    }
}

#[cfg(test)]
mod host_prelude_tests {
    use super::{
        assess_turn_deterministic, assess_turn_orchestration, decide_host_prelude, user_named_model,
        HostOrchestration, HostPrelude, TurnOrchestrationHint,
    };
    use crate::fanout::{MAX_FANOUT_SUBTASKS, MIN_FANOUT_SUBTASKS};
    use runtime::{RouteShapeKind, RouteTaskComplexity as C};

    /// 「fable 검토 받아」 — the person named a model in their own words, and
    /// that name is a registry alias. It must come out as the canonical id so
    /// the spawn can pin it (live report 2026-09-09: the parent read "Fable"
    /// as a persona and spawned the reviewer on the default Opus).
    #[test]
    fn a_model_the_person_names_in_the_turn_is_read_as_its_canonical_id() {
        assert_eq!(
            user_named_model("제안한 방법으로 구현 계획 세워주고 fable 검토 받아"),
            Some("claude-fable-5-1")
        );
        // Korean particles glue onto the word; the boundary is the script change.
        assert_eq!(user_named_model("opus로 리뷰해줘"), Some("claude-opus-5"));
        assert_eq!(user_named_model("Sonnet 으로 돌려"), Some("claude-sonnet-5"));
        assert_eq!(user_named_model("use claude-fable-5-1 for this"), Some("claude-fable-5-1"));
    }

    /// No near-miss snapping in the person's prose: `table` is a table, not
    /// Fable. And two different models named at once is not a pin — the
    /// assistant's choice stands.
    #[test]
    fn prose_that_names_no_single_model_pins_nothing() {
        assert_eq!(user_named_model("table을 만들어 줘"), None);
        assert_eq!(user_named_model("이 파일 검토해줘"), None);
        assert_eq!(user_named_model("opus가 짠 코드를 fable로 검토해"), None);
        assert_eq!(user_named_model(""), None);
    }

    /// The hint carries the name so the spawn door can read it as a person pin.
    #[test]
    fn the_turn_hint_carries_the_person_named_model() {
        let hint = assess_turn_orchestration("구현 계획 세우고 fable 검토 받아");
        assert_eq!(hint.user_named_model, Some("claude-fable-5-1"));
        assert_eq!(assess_turn_orchestration("검토해줘").user_named_model, None);
    }

    /// A child's turn is already a delegation: even a broad brief that asks
    /// for parallel work stays model-led inside a teammate. The root beside it
    /// keeps the ladder's answer.
    #[test]
    fn a_nested_session_never_runs_the_host_prelude() {
        let hint = assess_turn_orchestration("split this into parallel lanes");
        assert_eq!(hint.requested_shape, Some(RouteShapeKind::ParallelLanes));
        assert_eq!(
            decide_host_prelude(HostOrchestration::Auto, C::Large, hint, true),
            HostPrelude::ModelLed
        );
        assert!(matches!(
            decide_host_prelude(HostOrchestration::Auto, C::Large, hint, false),
            HostPrelude::Fanout { .. }
        ));
    }

    fn plain_hint() -> TurnOrchestrationHint {
        assess_turn_orchestration("hello there")
    }

    /// A hint whose shape evidence found independent lanes, with no shape the
    /// person asked for.
    fn lanes_hint() -> TurnOrchestrationHint {
        TurnOrchestrationHint {
            shape: RouteShapeKind::ParallelLanes,
            ..plain_hint()
        }
    }

    #[test]
    fn the_ladder_splits_large_and_only_large() {
        for (complexity, expected) in [
            (C::Trivial, HostPrelude::ModelLed),
            (C::Small, HostPrelude::ModelLed),
            (C::Medium, HostPrelude::ModelLed),
            (C::Unknown, HostPrelude::ModelLed),
            (C::Large, HostPrelude::Fanout { width: MAX_FANOUT_SUBTASKS }),
        ] {
            assert_eq!(
                decide_host_prelude(HostOrchestration::Auto, complexity, lanes_hint(), false),
                expected,
                "{complexity:?}"
            );
        }
    }

    /// Difficulty alone does not buy a planner call: a `Large` turn whose
    /// evidence shows no independent lanes (a single serial change, a coupled
    /// sequence, one bounded specialist need) stays model-led — the planner
    /// call used to delay the first main token on every such turn (t-3854).
    #[test]
    fn a_large_turn_without_independent_lanes_stays_model_led() {
        for shape in [
            RouteShapeKind::Solo,
            RouteShapeKind::OneSpecialist,
            RouteShapeKind::SequentialWorkflow,
            RouteShapeKind::RepairLoop,
        ] {
            let hint = TurnOrchestrationHint { shape, ..plain_hint() };
            assert_eq!(
                decide_host_prelude(HostOrchestration::Auto, C::Large, hint, false),
                HostPrelude::ModelLed,
                "{shape:?}"
            );
        }
        assert_eq!(
            decide_host_prelude(
                HostOrchestration::Auto,
                C::Large,
                TurnOrchestrationHint { shape: RouteShapeKind::ParallelRepairLoop, ..plain_hint() },
                false
            ),
            HostPrelude::Fanout { width: MAX_FANOUT_SUBTASKS },
            "independent lanes with findings are still lanes"
        );
    }

    /// The person's shape is kept whole: "one specialist" is a delegation the
    /// model leads, never a host split — at any difficulty. Only a request for
    /// lanes earns the host's parallel pre-analysis.
    #[test]
    fn a_requested_non_lane_shape_is_model_led_at_any_difficulty() {
        let specialist = assess_turn_orchestration("one specialist is enough");
        assert_eq!(specialist.requested_shape, Some(RouteShapeKind::OneSpecialist));
        assert!(specialist.user_requested_delegation(), "the person's words still read as delegation");
        for complexity in [C::Small, C::Medium, C::Large] {
            assert_eq!(
                decide_host_prelude(HostOrchestration::Auto, complexity, specialist, false),
                HostPrelude::ModelLed,
                "one specialist at {complexity:?}"
            );
        }
        for requested in [RouteShapeKind::SequentialWorkflow, RouteShapeKind::RepairLoop] {
            let hint = TurnOrchestrationHint {
                requested_shape: Some(requested),
                ..lanes_hint()
            };
            assert_eq!(
                decide_host_prelude(HostOrchestration::Auto, C::Large, hint, false),
                HostPrelude::ModelLed,
                "the person's {requested:?} outranks lane evidence"
            );
        }
        let parallel_repair = TurnOrchestrationHint {
            requested_shape: Some(RouteShapeKind::ParallelRepairLoop),
            ..plain_hint()
        };
        assert_eq!(
            decide_host_prelude(HostOrchestration::Auto, C::Small, parallel_repair, false),
            HostPrelude::Fanout { width: MIN_FANOUT_SUBTASKS }
        );
    }

    #[test]
    fn only_the_auto_policy_lets_the_host_spawn() {
        for policy in [HostOrchestration::ModelLed, HostOrchestration::Off] {
            assert_eq!(
                decide_host_prelude(policy, C::Large, plain_hint(), false),
                HostPrelude::ModelLed
            );
        }
    }

    #[test]
    fn the_user_outranks_the_ladder_in_both_directions() {
        let parallel = assess_turn_orchestration("compare these two parsers in parallel");
        assert!(parallel.user_requested_delegation());
        assert_eq!(
            decide_host_prelude(HostOrchestration::Auto, C::Small, parallel, false),
            HostPrelude::Fanout { width: MIN_FANOUT_SUBTASKS },
            "an explicit parallel ask gets the narrowest real split"
        );
        let solo = assess_turn_orchestration("migrate every module in the whole repo, solo, no agents");
        assert!(solo.user_requested_solo());
        assert_eq!(
            decide_host_prelude(HostOrchestration::Auto, C::Large, solo, false),
            HostPrelude::ModelLed
        );
        let solo_over_lanes = TurnOrchestrationHint {
            requested_shape: Some(RouteShapeKind::Solo),
            ..lanes_hint()
        };
        assert_eq!(
            decide_host_prelude(HostOrchestration::Auto, C::Large, solo_over_lanes, false),
            HostPrelude::ModelLed,
            "an explicit solo outranks lane evidence"
        );
    }

    /// The prompt the hermetic e2e drives: pinned here so the screen test and
    /// the classifier can never drift apart on what counts as `Large` with
    /// independent lanes (two slash-joined modules).
    #[test]
    fn a_whole_repo_migration_across_named_lanes_classifies_large_and_fans_out() {
        let prompt = "레포 전체를 훑어서 parser/lexer 모듈을 모두 마이그레이션해줘. 여러 단계에 걸쳐 진행해야 한다.";
        let complexity = assess_turn_deterministic(prompt);
        assert_eq!(complexity, C::Large);
        let hint = assess_turn_orchestration(prompt);
        assert_eq!(hint.requested_shape, None, "the person asked for no shape");
        assert_eq!(hint.shape, RouteShapeKind::ParallelLanes);
        assert_eq!(
            decide_host_prelude(HostOrchestration::Auto, complexity, hint, false),
            HostPrelude::Fanout { width: MAX_FANOUT_SUBTASKS }
        );
    }

    /// The same migration with no independent lanes in evidence is still
    /// `Large`, and now reaches the main model without a planner call first.
    #[test]
    fn a_whole_repo_migration_without_lanes_is_large_but_model_led() {
        let prompt = "레포 전체를 훑어서 모든 모듈을 마이그레이션해줘. 여러 단계에 걸쳐 진행해야 한다.";
        let complexity = assess_turn_deterministic(prompt);
        assert_eq!(complexity, C::Large);
        let hint = assess_turn_orchestration(prompt);
        assert_eq!(hint.requested_shape, None);
        assert_ne!(hint.shape, RouteShapeKind::ParallelLanes);
        assert_eq!(
            decide_host_prelude(HostOrchestration::Auto, complexity, hint, false),
            HostPrelude::ModelLed
        );
    }
}

#[cfg(test)]
mod assess_turn_tests {
    use super::{assess_turn, assess_turn_deterministic, todays_rule};
    use runtime::RouteTaskComplexity as C;

    /// The r50 bench prompts whose words name documentation ("docstring", "the
    /// docs warn") read `Medium` all the same: their failing-test evidence says
    /// they are code work.
    #[test]
    fn the_r50_bench_prompts_with_a_failing_test_read_medium() {
        for prompt in [
            "./run_tests.sh fails. Make parse_csv in csvlite.py obey every rule in its docstring. \
             Do not import Python's csv module — this package exists because we need our own parser.",
            "./run_tests.sh fails. report.py reaches for three standard-library calls in ways the \
             docs warn against; find them and make the tests pass without rewriting the module.",
            "./run_tests.sh fails. The invoice totals are wrong; fix the rounding in money.py.",
        ] {
            assert_eq!(assess_turn_deterministic(prompt), C::Medium, "{prompt}");
        }
    }

    /// A machine that has never met Jev: an empty config home, no key. The
    /// routing seat reads its settings on every turn (t-6346), so a case
    /// that means "nothing asks" says whose settings are read.
    fn quiet_machine() -> (tempfile::TempDir, crate::tests::EnvGuard) {
        let home = tempfile::tempdir().expect("a config home");
        let env = crate::tests::EnvGuard::set(core_types::paths::ZO_CONFIG_HOME_ENV, &home.path().to_string_lossy())
            .set_also(core_types::paths::ZO_HOME_ENV, home.path())
            .set_also("HOME", home.path())
            .set_also(core_types::paths::ZO_STATE_DIR_ENV, home.path())
            .set_also(api::SYSTEMONE_API_KEY_ENV, "");
        (home, env)
    }

    /// No seat asks on a machine that never met Jev, so this asks no provider:
    /// the band is the tables' own.
    #[test]
    fn a_turn_nobody_judges_keeps_the_tables_band() {
        let _machine = quiet_machine();
        assert_eq!(assess_turn("이 함수의 버그를 수정해줘", ""), C::Medium);
        assert_eq!(assess_turn("design and build a landing page across the whole repo", ""), C::Large);
    }

    #[test]
    fn the_tables_never_assign_a_task_intent() {
        let prompts = [
            "랜딩 페이지 디자인 만들어줘",
            "Improve the design",
            "디자인 제작해줘",
            "Redesign the hero",
            "Create a polished pricing page",
            "Give the dashboard a cleaner visual hierarchy",
            "Make this checkout screen feel premium",
            "이 화면을 더 세련되게 디자인해줘",
            "모바일 앱 온보딩 화면을 만들어줘",
            "히어로 섹션을 새롭게 디자인해줘",
            "버튼과 타이포그래피를 전면 재디자인해줘",
            "Design and build a visually striking homepage for NOVA",
            "Design a responsive portfolio page",
            "implement the retry backoff",
            "이 함수의 버그를 수정해줘",
            "reproduce the flaky failure",
            "이 버그 재현해줘",
            "review the authentication changes",
            "verify the migration plan",
            "what does this flag do",
            "Explain the design of this trait",
            "Review the database schema design",
        ];
        for prompt in prompts {
            assert_eq!(
                todays_rule("", prompt).2,
                runtime::RouteTaskIntent::Other,
                "{prompt:?}: deterministic keyword roles must not assign intent"
            );
        }
    }

    /// The verbatim brief from the CC-vs-zo landing-page benchmark. The old
    /// deterministic path armed `Design` only because two keyword classifiers
    /// happened to disagree about "build". Intent is a model's judgment, so the
    /// tables must stay neutral.
    #[test]
    fn the_benchmark_landing_page_brief_does_not_arm_design_deterministically() {
        let (_, _, intent) = todays_rule(
            "",
            "Design and build a visually striking single-page landing page for \
             \"NOVA\", a fictional private spaceflight company offering commercial \
             journeys around the Moon.",
        );
        assert_eq!(
            intent,
            runtime::RouteTaskIntent::Other,
            "keyword text must not arm the model-owned design axis"
        );
    }
}
