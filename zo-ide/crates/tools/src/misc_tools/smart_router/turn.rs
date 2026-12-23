use runtime::{RouteAutoClassifierMode, RouteTaskComplexity};

use super::infer::infer_route_role;
use super::metadata::{classify_task_metadata, TaskMetadataInput};

/// The punctuation a model id may carry besides letters and digits —
/// `gpt-5.6`, `claude_x`, `opus[1m]`. Everything else, a Korean particle
/// included, ends the word.
const MODEL_ID_PUNCTUATION: [char; 5] = ['.', '-', '_', '[', ']'];
/// Punctuation that may trail a name in prose (`fable.`, `opus-`) and is
/// not part of it.
const MODEL_ID_TRAILING_PUNCTUATION: [char; 2] = ['.', '-'];

/// The one model the person named in their prose, exactly.
///
/// Words are cut at anything that is not part of a model id (letters, digits,
/// `.`, `-`, `_`, `[`/`]` for `opus[1m]`), so a Korean particle glued to the
/// name (`opus로`) still yields the name. Each word is read by
/// [`api::exact_model_reference`] — exact aliases and ids only, no near-miss —
/// and only a single distinct model counts: "opus가 짠 코드를 fable로 검토해"
/// names two and pins neither.
///
/// The spawn door reads it as a person pin that outranks the assistant's
/// `model` argument (2026-09-09: a Gemini parent read Fable as a persona and
/// spawned the reviewer on the default Opus).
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

#[cfg(test)]
mod user_named_model_tests {
    use super::user_named_model;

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
