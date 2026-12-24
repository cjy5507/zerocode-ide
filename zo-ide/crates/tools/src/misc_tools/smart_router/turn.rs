use runtime::RouteTaskComplexity;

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
pub fn assess_turn(user_text: &str) -> RouteTaskComplexity {
    let role = infer_route_role(None, "", user_text);
    classify_task_metadata(&TaskMetadataInput::new(None, "", user_text), role).complexity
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
    use super::assess_turn;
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
            assert_eq!(assess_turn(prompt), C::Medium, "{prompt}");
        }
    }
}
