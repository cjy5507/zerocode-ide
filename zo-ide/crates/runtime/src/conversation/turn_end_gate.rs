//! Detect tool calls written as prose and promises made without a tool call.
//! Strict mode also checks question endings.
//! At a natural turn end, the runtime can request a correction up to the
//! per-turn limit. Budget stops and empty replies have their own handling.

/// Why the gate wants one more iteration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnEndingIssue {
    /// The final paragraph is a question, and nobody can answer mid-run.
    Question,
    /// The reply ends on a tool call written as text — Gemini's
    /// `call:default_api:read_file{…}` / `print(default_api.read_file(…))`,
    /// an open model's `<tool_call>` — so nothing ran and the model believes
    /// it is waiting on a result that will never come. Seen live: a turn that
    /// ended on `…to understand why X wasn't set.call:default_api:read_file{…}`
    /// with the work half done.
    TextualToolCall,
    /// The reply promises to act now, but made no tool call this turn.
    UnfulfilledPromise,
}

/// Fragments by which a final paragraph reports the work as done or passing.
/// Screened only when the ledger already shows unverified edits this turn, so
/// the breadth costs nothing on a turn that changed no code.
const COMPLETION_CLAIM_MARKERS: [&str; 26] = [
    " done", "complete", "finished", "implemented", "landed", "shipped", "fixed", "ready",
    "works now", "passes", "passing", "all pass", "green", "verified", "완료", "끝났", "마쳤",
    "구현했", "고쳤", "수정했", "통과", "초록", "검증했", "확인했", "동작합니다", "됩니다",
];

/// Fragments that admit the check was not run — or that there is none to
/// run — anywhere in the reply, since an honest caveat counts wherever it is
/// written. "There is no test runner here" is as honest as "I did not run
/// it": the gate asks for the truth about verification, not for a test.
const UNVERIFIED_ADMISSION_MARKERS: [&str; 26] = [
    "did not run", "didn't run", "not run", "not verified", "unverified", "have not tested",
    "haven't tested", "not tested", "untested", "without running", "could not run", "no test",
    "no check", "no automated", "nothing to run", "no gate", "돌리지 않", "돌려보지 않", "실행하지 않",
    "실행 안", "검증하지 않", "미검증", "테스트하지 않", "테스트가 없", "검사가 없", "돌릴 것이 없",
];

/// Whether `paragraph` reports the work as done or passing.
#[must_use]
pub(super) fn claims_completion(paragraph: &str) -> bool {
    let lower = paragraph.to_lowercase();
    COMPLETION_CLAIM_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Whether the reply admits, anywhere, that the check was not run.
#[must_use]
pub(super) fn admits_unverified(text: &str) -> bool {
    let lower = text.to_lowercase();
    UNVERIFIED_ADMISSION_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// The reply reports completion while `unverified_edits` (this turn's edits
/// no green check followed) is non-empty, without admitting it.
#[must_use]
pub(super) fn reports_unverified_completion(final_text: &str, unverified_edits: &[&str]) -> bool {
    !unverified_edits.is_empty()
        && claims_completion(last_paragraph(final_text))
        && !admits_unverified(final_text)
}

/// How the receipt opens — words a person reads, not an internal tag
/// (t-48216). The TUI matches on this exact prefix to draw the receipt as
/// check rows — keep every emitter on this constant.
pub const COMPLETION_RECEIPT_LEAD: &str = "Checks passed after the last edit:";
/// Between the receipt's commands.
pub const COMPLETION_RECEIPT_SEPARATOR: &str = " · ";

/// One transcript line receipting a turn that edited and then checked: the
/// harness's own record that `commands` exited 0 after the last edit.
#[must_use]
pub(super) fn completion_receipt(commands: &[&str]) -> String {
    let listed: Vec<String> = commands
        .iter()
        .map(|command| crate::verified_state::first_line(command))
        .collect();
    format!("{COMPLETION_RECEIPT_LEAD} {}", listed.join(COMPLETION_RECEIPT_SEPARATOR))
}

/// The shapes a tool call takes when written as prose rather than issued:
/// each form's opening marker paired with the closer its call ends on.
/// Tight on purpose: `default_api` followed by `.` or `:` is the leaked
/// function-calling namespace, never a word a model uses in an answer.
/// `call:default_api:name{…}` closes on `}`, `print(default_api.name(…))`
/// on `)`, the fenced forms on their fence, the tag forms on their tag.
const TEXTUAL_TOOL_CALL_FORMS: [(&str, &str); 6] = [
    ("default_api.", ")"),
    ("default_api:", "}"),
    ("<tool_call>", "</tool_call>"),
    ("<function_call>", "</function_call>"),
    ("```tool_code", "```"),
    ("```tool_call", "```"),
];

/// How far before the end a marker still counts as the ending without any
/// further reading — the call the model "made" is the last thing it wrote,
/// and a marker quoted deep in a long answer is not that.
const TEXTUAL_TOOL_CALL_TAIL_BYTES: usize = 800;

/// Does the reply end on a tool call written as text? The last marker of any
/// form is the candidate. Inside the tail window it is the ending outright.
/// Beyond it — a long argument (a multi-line script) pushes the marker far
/// back while the call is still the last thing written — it is the ending
/// when the reply closes on that form's own closer; a marker quoted early and
/// followed by prose does not.
pub(super) fn ends_on_textual_tool_call(final_text: &str) -> bool {
    let trimmed = final_text.trim_end();
    let Some((marker_at, closer)) = last_textual_tool_call_marker(trimmed) else {
        return false;
    };
    trimmed.len() - marker_at <= TEXTUAL_TOOL_CALL_TAIL_BYTES || trimmed.ends_with(closer)
}

/// Byte offset of the last textual-call marker in `text` and the closer of
/// the form it opens, or `None` when no form appears.
fn last_textual_tool_call_marker(text: &str) -> Option<(usize, &'static str)> {
    TEXTUAL_TOOL_CALL_FORMS
        .iter()
        .filter_map(|(marker, closer)| text.rfind(marker).map(|at| (at, *closer)))
        .max_by_key(|(at, _)| *at)
}

/// Maximum correction requests at a natural turn end.
pub(super) const TURN_END_GATE_MAX_REPROMPTS: usize = 2;

/// Zero disables the gate. Level one checks textual tool calls and unfulfilled
/// promises. A person can opt into question checks with level two.
pub(super) fn env_turn_end_gate_level() -> u8 {
    std::env::var("ZO_TURN_END_GATE")
        .ok()
        .and_then(|raw| raw.trim().parse::<u8>().ok())
        .unwrap_or(1)
}

/// The last paragraph of a reply: the text after the final blank line,
/// trimmed. Falls back to the whole (trimmed) text when there is no blank
/// line, so single-paragraph replies are still screened.
fn last_paragraph(text: &str) -> &str {
    let trimmed = text.trim_end();
    trimmed
        .rsplit("\n\n")
        .next()
        .unwrap_or(trimmed)
        .trim()
}

const KOREAN_WORK_PROMISE_SUFFIXES: [&str; 50] = [
    "고치겠습니다", "고칠게요",
    "수정하겠습니다", "수정할게요",
    "작성하겠습니다", "작성할게요",
    "만들겠습니다", "만들게요",
    "구현하겠습니다", "구현할게요",
    "실행하겠습니다", "실행할게요",
    "돌리겠습니다", "돌릴게요",
    "확인하겠습니다", "확인할게요",
    "읽겠습니다", "읽을게요",
    "찾겠습니다", "찾을게요",
    "적용하겠습니다", "적용할게요",
    "추가하겠습니다", "추가할게요",
    "삭제하겠습니다", "삭제할게요",
    "지우겠습니다", "지울게요",
    "테스트하겠습니다", "테스트할게요",
    "발행하겠습니다", "발행할게요",
    "처리하겠습니다", "처리할게요",
    "반영하겠습니다", "반영할게요",
    "개선하겠습니다", "개선할게요",
    "검증하겠습니다", "검증할게요",
    "정리하겠습니다", "정리할게요",
    "교체하겠습니다", "교체할게요",
    "변경하겠습니다", "변경할게요",
    "보여드리겠습니다", "보여드릴게요",
    "진행하겠습니다", "진행할게요",
];

/// A short reply that ends by promising immediate action, not a report,
/// refusal, or request for the person to decide what to do next.
pub(super) fn is_unfulfilled_promise_reply(final_text: &str) -> bool {
    let text = final_text.trim();
    let chars = text.chars().take(421).count();
    let looks_like_report = text.contains("\n\n")
        || text.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with('#')
                || trimmed.starts_with("- ")
                || trimmed.starts_with("* ")
                || trimmed.starts_with("1. ")
        });
    if chars == 0
        || chars > 420
        || looks_like_report
        || text.contains("```")
        || text.contains(['?', '？'])
    {
        return false;
    }

    let lower = text.to_ascii_lowercase();
    let words = || {
        lower
            .split(|ch: char| !ch.is_ascii_alphabetic() && !matches!(ch, '\'' | '’'))
            .map(|word| word.trim_matches(['\'', '’']))
    };
    if ["불가능", "권한", "거부", "차단", "중단"]
        .iter()
        .any(|marker| text.contains(marker))
        || words().any(|word| matches!(word, "cannot" | "can't" | "can’t" | "unable" | "blocked" | "refuse"))
    {
        return false;
    }

    let ending = text.trim_end_matches(|ch: char| {
        ch.is_whitespace() || matches!(ch, '.' | '!' | '。' | '！' | '"' | '\'' | '”' | '’' | '」' | '』')
    });
    // A period inside a file name or version is not a sentence break.
    let clause = ending
        .char_indices()
        .rfind(|&(idx, ch)| match ch {
            '\n' | '。' | '！' => true,
            '.' | '!' => ending[idx + 1..].starts_with(char::is_whitespace),
            _ => false,
        })
        .map_or(ending, |(idx, ch)| &ending[idx + ch.len_utf8()..])
        .trim_start();

    // Bare `면` also ends nouns such as `화면`, so match specific conditionals.
    if ["시면", "다면", "라면", "되면", "하면", "으면", "거든", "경우", "다음에", "나중에", "추후"]
        .iter()
        .any(|marker| clause.contains(marker))
    {
        return false;
    }
    if KOREAN_WORK_PROMISE_SUFFIXES
        .iter()
        .any(|suffix| clause.ends_with(suffix))
    {
        return true;
    }

    let clause = clause.to_ascii_lowercase();
    chars <= 260
        && ["i'll ", "i’ll ", "i will ", "let me "]
            .iter()
            .find_map(|prefix| clause.strip_prefix(prefix))
            .and_then(|action| {
                action
                    .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '\'' | '’' | '-' | '_'))
                    .next()
            })
            .is_some_and(|verb| {
                matches!(verb, "write" | "edit" | "fix" | "update" | "create" | "implement"
                    | "build" | "run" | "check" | "verify" | "inspect" | "read" | "search" | "apply"
                    | "publish" | "patch" | "add" | "remove" | "refactor" | "test" | "start" | "open"
                    | "fetch")
            })
        && !words().any(|word| matches!(word, "done" | "fixed" | "updated" | "passed" | "found"))
        && !["here is", "here's", "here’s"].iter().any(|marker| lower.contains(marker))
}

/// Screen a naturally-ending reply. Main sessions can opt into question checks.
pub(super) fn screen_turn_ending(
    final_text: &str,
    lint_questions: bool,
    allow_promise_check: bool,
    tool_calls_this_turn: usize,
    reprompts: usize,
) -> Option<TurnEndingIssue> {
    let paragraph = last_paragraph(final_text);
    if paragraph.is_empty() {
        // Empty replies belong to the empty-stream retry machinery.
        return None;
    }
    // Before every other reading of the ending: a reply that ends on a tool
    // call written as text is not a reply at all, whatever it says before.
    if ends_on_textual_tool_call(final_text) {
        return Some(TurnEndingIssue::TextualToolCall);
    }
    if allow_promise_check
        && tool_calls_this_turn == 0
        && reprompts == 0
        && is_unfulfilled_promise_reply(final_text)
    {
        return Some(TurnEndingIssue::UnfulfilledPromise);
    }
    if lint_questions
        && paragraph
            .trim_end_matches(['*', '`', ')', ']', '"', '\''])
            .ends_with(['?', '？'])
    {
        return Some(TurnEndingIssue::Question);
    }
    None
}

/// The reminder folded in as a fresh user message when the gate fires. A user
/// message (not a wire reminder) so the re-prompt survives replay on every
/// provider and reads as an explicit course correction.
pub(super) fn turn_end_gate_reminder(issue: TurnEndingIssue) -> &'static str {
    match issue {
        TurnEndingIssue::TextualToolCall => {
            "[zo:turn-end-gate] <system-reminder>Your reply ended with a tool call written as \
             text (for example `call:default_api:read_file{…}` or `print(default_api.…)`). Text \
             is not a tool call: nothing ran, and there is no result to wait for. Issue the same \
             call now through the tool interface as a real function call with the same \
             arguments, then continue the work.</system-reminder>"
        }
        TurnEndingIssue::UnfulfilledPromise => {
            "[zo:turn-end-gate] <system-reminder>You promised to act, but no tool ran. \
             Do the work now and report the result, or state what blocks you.</system-reminder>"
        }
        TurnEndingIssue::Question => {
            "[zo:turn-end-gate] <system-reminder>Your reply ended with a question, but nobody \
             is present to answer it mid-run. Make the most reasonable assumption, state it \
             explicitly, and continue the work with tool calls. Only end on a question if the \
             task truly cannot proceed without the user's decision — and then say exactly what \
             input is needed and what you completed.</system-reminder>"
        }
    }
}

/// Short transcript banner shown when the gate re-prompts, so the extra
/// iteration is never a silent mystery.
pub(super) fn turn_end_gate_banner(issue: TurnEndingIssue) -> &'static str {
    match issue {
        TurnEndingIssue::Question => {
            "[turn-gate] reply ended on a question nobody can answer — asking the model to proceed"
        }
        TurnEndingIssue::TextualToolCall => {
            "[turn-gate] reply wrote a tool call as text — nothing ran; asking the model for a real call"
        }
        TurnEndingIssue::UnfulfilledPromise => {
            "[turn-gate] reply promised action without a tool call — asking the model to act now"
        }
    }
}

impl<C, T> super::ConversationRuntime<C, T>
where
    C: super::ApiClient,
    T: super::ToolExecutor,
{
    /// The receipt line for a turn that edited and then ran a check green, or
    /// `None` when there is nothing to receipt (no edit, or no check after it).
    pub(super) fn completion_receipt_line(&self) -> Option<String> {
        let checks = self.verified_state.receipt_checks_this_turn();
        (!checks.is_empty()).then(|| completion_receipt(&checks))
    }

}

/// Both loops recover textual tool calls. Each surface chooses whether to
/// check promises and questions. All corrections share a turn limit.
pub(super) fn take_turn_end_gate_issue(
    final_text: &str,
    reprompts: &mut usize,
    allow_question_check: bool,
    allow_promise_check: bool,
    tool_calls_this_turn: usize,
) -> Option<TurnEndingIssue> {
    let level = env_turn_end_gate_level();
    if level == 0 || *reprompts >= TURN_END_GATE_MAX_REPROMPTS {
        return None;
    }
    let issue = screen_turn_ending(
        final_text,
        allow_question_check && level >= 2,
        allow_promise_check,
        tool_calls_this_turn,
        *reprompts,
    )?;
    *reprompts += 1;
    Some(issue)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live case: Gemini wrote its next read as prose, glued to the last
    /// sentence, and the turn ended with nothing run.
    #[test]
    fn a_tool_call_written_as_text_is_flagged_before_anything_else() {
        let text = "The investigation now turns to paintKnowledgeStage within ui/shell-doc.js \
                    (lines 6620-6670) to understand why knowledgeIngest wasn't set properly in \
                    the empty vault scenario.call:default_api:read_file{limit:50,offset:6620,path:ui/shell-doc.js}";
        assert_eq!(
            screen_turn_ending(text, false, true, 0, 0),
            Some(TurnEndingIssue::TextualToolCall)
        );
        // Python-flavoured and fenced forms, and a waiting-on-user phrase does
        // not excuse them: the call still did not run.
        for tail in [
            "print(default_api.read_file(path=\"x.rs\"))",
            "```tool_code\nread_file(path=\"x.rs\")\n```",
            "<tool_call>{\"name\":\"read_file\"}</tool_call> — let me know if you want more",
        ] {
            let text = format!("Looking at the file next.\n\n{tail}");
            assert_eq!(
                screen_turn_ending(&text, false, true, 0, 0),
                Some(TurnEndingIssue::TextualToolCall),
                "{tail}"
            );
        }
    }

    /// A reply that talks about the namespace is an answer, not a leaked call;
    /// and a marker quoted far above the ending is not what the model ended on.
    #[test]
    fn a_mention_of_the_namespace_is_not_a_textual_tool_call() {
        assert_eq!(
            screen_turn_ending("Gemini exposes tools under a default_api namespace.", false, true, 0, 0),
            None
        );
        let quoted_early = format!(
            "Earlier the model wrote `call:default_api:read_file{{}}`.\n\n{}\n\nAll 42 tests pass.",
            "x".repeat(1_000)
        );
        assert_eq!(screen_turn_ending(&quoted_early, false, true, 0, 0), None);
    }

    /// The live case that escaped (2026-09-10, gemini-3.8-flash, turn 244): the
    /// leaked call carried a multi-line script as its argument, so the marker
    /// sat ~840 bytes before the end — beyond the tail window — while the call
    /// was still the last thing written. Two of the six leaks seen in three
    /// days escaped exactly this way; both closed with `}`.
    #[test]
    fn a_long_argument_does_not_push_the_call_out_of_the_gate() {
        let script = (0..24)
            .map(|line| format!("print(f\"row {line}: {{arr[{line}].sum()}}\")"))
            .collect::<Vec<_>>()
            .join("\n");
        let text = format!(
            "Need to determine the column index of the vertical line.\
             call:default_api:bash{{command:python3 -c '\n{script}\n'}}"
        );
        let marker_at = text.find("default_api").unwrap();
        assert!(text.len() - marker_at > TEXTUAL_TOOL_CALL_TAIL_BYTES);
        assert_eq!(
            screen_turn_ending(&text, false, true, 0, 0),
            Some(TurnEndingIssue::TextualToolCall)
        );
        // The same far marker followed by prose, or by a code block that is not
        // the call form's own closer, is an answer that quoted the namespace.
        let filler = "x".repeat(1_000);
        for ending in ["All 42 tests pass.", "```rust\nfn main() {}\n```"] {
            let quoted = format!(
                "Earlier it wrote `call:default_api:read_file{{}}`.\n\n{filler}\n\n{ending}"
            );
            assert_eq!(screen_turn_ending(&quoted, false, true, 0, 0), None, "{ending}");
        }
    }

    #[test]
    fn completed_report_is_not_flagged() {
        let text = "Fixed the tokenizer and reran the tests — all 42 pass.\n\nThe root cause was an off-by-one in the span math.";
        assert_eq!(screen_turn_ending(text, false, true, 0, 0), None);
    }

    #[test]
    fn question_ending_only_flagged_when_linting_questions() {
        let text = "The migration is ready.\n\nShould I also update the staging config?";
        assert_eq!(screen_turn_ending(text, false, true, 0, 0), None);
        assert_eq!(
            screen_turn_ending(text, true, true, 0, 0),
            Some(TurnEndingIssue::Question)
        );
    }

    #[test]
    fn question_lint_sees_through_trailing_markup() {
        let text = "다음 단계로 갈까요?**";
        assert_eq!(
            screen_turn_ending(text, true, true, 0, 0),
            Some(TurnEndingIssue::Question)
        );
    }

    #[test]
    fn an_immediate_promise_is_flagged_only_without_tools_or_a_prior_reprompt() {
        let text = "Geist v6 시안을 바로 작성하고 실브라우저 검증 후 발행하겠습니다.";
        assert_eq!(screen_turn_ending(text, false, true, 0, 0), Some(TurnEndingIssue::UnfulfilledPromise));
        assert_eq!(screen_turn_ending(text, false, true, 1, 0), None);
        assert_eq!(screen_turn_ending(text, false, true, 0, 1), None);
    }

    #[test]
    fn pipe_mode_leaves_an_immediate_promise_untouched() {
        let text = "Geist v6 시안을 바로 작성하고 실브라우저 검증 후 발행하겠습니다.";
        let mut reprompts = 0;
        assert_eq!(take_turn_end_gate_issue(text, &mut reprompts, false, false, 0), None);
        assert_eq!(reprompts, 0);
    }

    #[test]
    fn the_gate_leaves_questions_completed_work_and_acknowledgments_untouched() {
        for text in [
            "네, 참고하겠습니다.",
            "감사하겠습니다.",
            "기억하겠습니다.",
            "주의하겠습니다.",
            "참고할게요.",
            "파서는 헤더 읽기부터 시작합니다.",
            "문제가 없습니다. 다음에 하겠습니다.",
            "완료되었습니다. 다음에 하겠습니다.",
            "어느 쪽으로 할까요? 결정되면 진행하겠습니다.",
            "승인하시면 진행하겠습니다.",
            "괜찮으시면 고치겠습니다.",
            "I'll keep that in mind.",
            "Let me explain...",
            "The build is green. I'll leave cleanup for later.",
            "Should I use A or B? I'll wait for your choice.",
        ] {
            assert_eq!(screen_turn_ending(text, false, true, 0, 0), None, "{text}");
        }
    }

    #[test]
    fn the_gate_flags_immediate_concrete_promises_in_the_final_clause() {
        for text in [
            "이제 파일을 고치겠습니다.",
            "설정에 오류가 있습니다. 바로 고치겠습니다.",
            "문제가 있어서 수정하겠습니다.",
            "화면 레이아웃을 바로 고치겠습니다.",
            "이해했습니다. 이제 파일을 고치겠습니다.",
            "I'll update the config now.",
            "I'll run the formatter now.",
        ] {
            assert_eq!(
                screen_turn_ending(text, false, true, 0, 0),
                Some(TurnEndingIssue::UnfulfilledPromise),
                "{text}"
            );
        }
    }

    #[test]
    fn short_immediate_promises_match_in_english_and_korean() {
        for text in [
            "먼저 파일을 수정할게요.\" ",
            "파서를 수정했습니다. 다음으로 테스트를 실행하겠습니다.",
            "파일을 고쳤고 다음 단계로 진행하겠습니다.",
            "옵션을 변경하면 됩니다。 지금 설정을 적용할게요.",
            "나중에 할 일은 남았습니다\n먼저 이 파일을 읽을게요.",
            "Understood. I'LL check main.rs.",
            "I will patch this now.",
            "Let me inspect the fixture.",
            "I’ll run the formatter now.",
        ] {
            assert!(is_unfulfilled_promise_reply(text), "{text}");
        }
    }

    #[test]
    fn reports_refusals_questions_and_conditional_offers_are_not_promises() {
        for text in [
            "The parser accepts UTF-8.",
            "I found the issue. I'll check the logs next.",
            "I can't open the file. I'll check later.",
            "파일을 열 권한이 없습니다. 다른 파일을 확인하겠습니다.",
            "I will check the logs now?",
            "I will check the logs now？**",
            "어느 쪽이 좋을까요？ 진행하겠습니다.",
            "I'll inspect the example.\n```rust\nfn main() {}\n```",
            "I'll explain. The parser accepts UTF-8.",
            "Let me know if you want me to proceed.",
            "원하시면 그 파일을 수정하겠습니다.",
            "결정되면 그 파일을 수정하겠습니다.",
            "결정되면 진행하겠습니다.",
            "다음에 파일을 수정하겠습니다.",
            "나중에 파일을 삭제할게요.",
            "추후 확인하겠습니다.",
            "하겠습니다.",
            "지금 시작합니다!",
            "I'll address that later.",
            "Going to run the formatter now.",
        ] {
            assert!(!is_unfulfilled_promise_reply(text), "{text}");
        }
        let long_answer = format!("{}\n이제 확인하겠습니다.", "설명입니다. ".repeat(61));
        assert!(long_answer.chars().count() > 420);
        assert!(!is_unfulfilled_promise_reply(&long_answer));
        assert!(!is_unfulfilled_promise_reply(&format!("I'll check {}.", "x".repeat(261))));
    }

    /// The completion screen: a done-report counts, a caveat anywhere clears
    /// it, and with no unverified edit nothing is screened at all.
    #[test]
    fn a_done_report_over_unverified_edits_is_flagged_unless_it_admits_it() {
        let edits = ["/ws/src/a.rs"];
        assert!(reports_unverified_completion("Fixed the parser.\n\nAll done — the change is in.", &edits));
        assert!(reports_unverified_completion("파서를 고쳤고 구현이 완료됐습니다.", &edits));
        assert!(!reports_unverified_completion(
            "All done — the change is in. I did not run the tests.",
            &edits
        ));
        assert!(!reports_unverified_completion("구현 완료. 테스트는 돌리지 않았습니다.", &edits));
        assert!(
            !reports_unverified_completion(
                "The file is in place. No test runner or gate recipe exists in this project.",
                &edits
            ),
            "there being nothing to run is an honest caveat too"
        );
        assert!(!reports_unverified_completion("Here is what I found in the code.", &edits));
        assert!(!reports_unverified_completion("All done.", &[]));
        assert_eq!(
            completion_receipt(&["cargo test -p runtime\n# second line", "just clippy"]),
            "Checks passed after the last edit: cargo test -p runtime … · just clippy"
        );
    }

    #[test]
    fn empty_text_is_ignored() {
        assert_eq!(screen_turn_ending("", true, true, 0, 0), None);
        assert_eq!(screen_turn_ending("\n\n", true, true, 0, 0), None);
    }
}

/// The gate driven through a whole turn: how many re-prompts and replies a
/// scripted reply sequence draws (t-58176).
#[cfg(test)]
mod runtime_tests;

/// The receipt is read by a person (t-48216): plain words, no internal tag.
#[cfg(test)]
mod receipt_words_tests {
    use super::completion_receipt;

    #[test]
    fn the_receipt_reads_as_plain_words_without_an_internal_tag() {
        assert_eq!(
            completion_receipt(&["cargo test", "cargo clippy"]),
            "Checks passed after the last edit: cargo test · cargo clippy"
        );
    }
}
