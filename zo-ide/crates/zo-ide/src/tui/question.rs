//! `AskUserQuestion` 오버레이의 재료 — 정본은 codex
//! `tui/src/bottom_pane/request_user_input/`.
//!
//! 그 오버레이는 질문 여러 개를 한 번에 물어보고(`Question 1/2`), 보기마다
//! 메모를 달 수 있고(`tab to add notes`), 시간이 지나면 스스로 답을 낸다
//! (`auto-resolves in 1m 00s`). zo 의 `AskUserQuestion` 은 Claude Code 의
//! 모양대로 질문 1~4개를 받아(t-95970) 질문마다 한 장의 오버레이로 묻는다.
//! 여럿이면 위에 질문마다 탭과 끝의 `Submit` 탭이 서고, Claude Code 2.1.345
//! 처럼 ←/→ · Tab 으로 오가며 답을 바꿀 수 있다(t-174220, 잰 명세는 보고서
//! 폴더의 `CC-QUESTION-SPEC.md`). `Submit` 탭의 Enter 가 보낸다. 메모도 자동
//! 해소도 없다.
//!
//! 옮겨 온 것과 그 출처:
//!
//! | 화면 요소 | codex 출처 |
//! |---|---|
//! | `Question 1/1 (1 unanswered)` (dim) | `progress_prefix_text()` |
//! | ` · <chip>` 꼬리 | `render_ui_at` 의 countdown 꼬리(`" · ".dim()`) |
//! | 질문 줄이 시안 | `render_ui_at`: `if answered { plain } else { cyan }` |
//! | `› 1. <label>  <설명>` 행 | `option_rows()` + `render_rows` |
//! | 마지막 `None of the above` 행 | `is_other` + `idx == options.len()` |
//! | `[x]`/`[ ]` 표시 | `multi_select_picker.rs::build_rows` |
//! | `a | b | c` 푸터 | `footer_tips()` + `TIP_SEPARATOR` |
//!
//! **다중 선택**: codex 의 `request_user_input` 에는 쌍둥이가 없다 — 질문
//! 하나에 답 하나다(`option_rows` 의 `selected_idx: Option<usize>`,
//! `select_current_option`). 있다고 지어내지 않고, codex 가 여럿을 고르게 할
//! 때 쓰는 위젯(`bottom_pane/multi_select_picker.rs`)의 문법만 최소한으로
//! 얹었다: 라벨 앞의 `[x]`/`[ ]` 와 space 토글이다("Each row shows:
//! `› [x] Item Name` where `›` indicates cursor position and `[x]` or `[ ]`
//! indicates enabled/disabled state"). 번호는 `request_user_input` 쪽에서
//! 그대로 온다 — 파이프 로드가 이미 번호로 답을 받기 때문이다
//! (`ide::prompt::parse_question_answer`).

use runtime::message_stream::questions::{parse_questions, DISMISSED_WITHOUT_ANSWER};
use runtime::message_stream::{QuestionOption, QuestionStep, SystemLevel, UserQuestionPrompt};
use serde_json::Value;

use super::ansi::Line;
use super::cells;
use super::strings;
use super::view::{PickerRow, Question, QuestionCall, QuestionTab, Tip};

const OTHER_OPTION_LABEL: &str = "None of the above";
const OTHER_OPTION_DESCRIPTION: &str = "Type your own answer.";

/// 파킹된 질문 하나의 진행 줄. codex `progress_prefix_text()` 는 답이 없는
/// 동안 `(N unanswered)` 를 달고, zo 는 언제나 질문 하나가 파킹된 상태다.
/// `chip` 은 `AskUserQuestion` 의 `header` — codex 에는 없는 자리라
/// 진행 줄의 꼬리(countdown 이 앉는 그 자리, `" · "` dim)에 붙인다.
#[must_use]
pub fn progress(chip: Option<&str>) -> String {
    progress_at(0, 1, chip)
}

/// [`progress`] for question `index` (from 0) of `total`: `Question 2/3 (2
/// unanswered) · Checks`.
#[must_use]
pub fn progress_at(index: usize, total: usize, chip: Option<&str>) -> String {
    let base = format!("Question {}/{total} ({} unanswered)", index + 1, total - index);
    match chip.map(str::trim).filter(|chip| !chip.is_empty()) {
        Some(chip) => format!("{base} · {chip}"),
        None => base,
    }
}

/// What a question is called on a tab, the gathering screen and the
/// scrollback row: its chip, or its first line when it has none.
#[must_use]
pub fn label(header: Option<&str>, question: &str) -> String {
    let chip = header.map(str::trim).filter(|chip| !chip.is_empty());
    crate::util::ansi::sanitize_inline(chip.unwrap_or_else(|| question.lines().next().unwrap_or_default().trim()))
}

/// Replay has the submitted answers, never the drafts on the live tabs.
pub(super) fn saved_cell(input: &Value, output: &str, is_error: bool, width: usize) -> Option<Vec<Line>> {
    let mut answers = if is_error {
        if output != DISMISSED_WITHOUT_ANSWER { return None; }
        serde_json::Map::new()
    } else {
        let mut result: Value = serde_json::from_str(output).ok()?;
        if result["status"] != "answered" { return None; }
        let Value::Object(answers) = result.get_mut("answers")?.take() else { return None };
        answers
    };
    let questions = parse_questions(input).ok()?;
    let mut rows = Vec::with_capacity(questions.len());
    for question in questions {
        let label = label(question.header.as_deref(), &question.question);
        let picks = match answers.remove(&question.question) {
            Some(Value::String(answer)) => Some(vec![answer]),
            Some(Value::Array(choices)) => Some(choices.into_iter().map(|choice| {
                if let Value::String(text) = choice { Some(text) } else { None }
            }).collect::<Option<Vec<_>>>()?),
            None => None,
            _ => return None,
        };
        rows.push((label, picks));
    }
    if is_error && rows.len() > 1 {
        // The receipt cannot tell which tabs were filled before dismissal.
        let labels = rows.into_iter().map(|(label, _)| label).collect::<Vec<_>>().join(" · ");
        return Some(cells::system_cell(SystemLevel::Info, &format!("Questions (interrupted) · {labels}"), width));
    }
    Some(cells::question_cell(&rows, is_error, width))
}

/// Every question of `step` with its label and its answer as it stands.
#[must_use]
pub fn answered(step: &QuestionStep) -> Vec<(String, Option<Vec<String>>)> {
    step.answered
        .iter()
        .enumerate()
        .map(|(index, (question, answers))| {
            (label(step.headers.get(index).map(String::as_str), question), answers.clone())
        })
        .collect()
}

/// What question `index` of `step` is called before its words are known:
/// its chip, or `Question N` when it has none.
#[must_use]
pub fn label_at(step: &QuestionStep, index: usize) -> String {
    label(step.headers.get(index).map(String::as_str), &format!("Question {}", index + 1))
}

fn tabs(step: &QuestionStep, question: &str) -> Vec<QuestionTab> {
    step.headers
        .iter()
        .enumerate()
        .map(|(index, header)| QuestionTab {
            label: if index == step.index {
                label(Some(header.as_str()), question)
            } else {
                label_at(step, index)
            },
            answered: step.answered.get(index).is_some_and(|(_, answer)| answer.is_some()),
        })
        .collect()
}

/// 보기를 피커 행으로. 설명이 없으면 오른쪽 열은 비운다 — codex 의
/// `option_rows` 도 `description` 을 그대로 흘린다. 고정 보기가 하나라도 있으면
/// zo 스키마에 없는 `is_other` 를 항상 켠 것으로 읽어 마지막 자유 입력 행을 붙인다.
#[must_use]
pub fn rows(options: &[QuestionOption]) -> Vec<PickerRow> {
    let mut rows = options
        .iter()
        .map(|option| PickerRow {
            label: crate::util::ansi::sanitize_inline(&option.label),
            description: option
                .description
                .as_deref()
                .map(crate::util::ansi::sanitize_inline)
                .unwrap_or_default(),
            ..PickerRow::default()
        })
        .collect::<Vec<_>>();
    if !rows.is_empty() {
        rows.push(PickerRow {
            label: OTHER_OPTION_LABEL.to_string(),
            description: OTHER_OPTION_DESCRIPTION.to_string(),
            ..PickerRow::default()
        });
    }
    rows
}

/// Where the cursor stands on a question, for the row of tips under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipsFor {
    /// A single-select option, or the `Submit` tab; `switch` when ←/→ move
    /// between the call's questions.
    Select { switch: bool },
    /// A multi-select option.
    Toggle { switch: bool },
    /// The own-answer row, its input open.
    OwnAnswer,
    /// A multi-select question's `Next` row.
    Next,
    /// A question with no options: the composer takes the answer.
    Freeform,
}

/// 푸터 힌트. 문법은 codex `footer_tips()` — 지금 눌러야 할 키 하나만
/// 강조하고(`FooterTip::highlighted`) 나머지는 dim 이다. 글은 Claude Code
/// 의 것이다(t-174220 명세 H9). Every row a question shows is one of these
/// constants, so no frame builds one.
#[must_use]
pub fn tips(at: TipsFor) -> &'static [Tip] {
    const NAVIGATE: Tip = Tip::new(strings::QUESTION_NAVIGATE);
    const SWITCH: Tip = Tip::new(strings::QUESTION_SWITCH);
    const SELECT: Tip = Tip::highlighted(strings::QUESTION_SELECT);
    const TOGGLE: Tip = Tip::highlighted(strings::QUESTION_TOGGLE);
    const SUBMIT: Tip = Tip::highlighted(strings::QUESTION_SUBMIT);
    const CONFIRM: Tip = Tip::highlighted(strings::QUESTION_CONFIRM);
    const CANCEL: Tip = Tip::new(strings::QUESTION_CANCEL);
    match at {
        TipsFor::Select { switch: false } => &[NAVIGATE, SELECT, CANCEL],
        TipsFor::Select { switch: true } => &[NAVIGATE, SWITCH, SELECT, CANCEL],
        TipsFor::Toggle { switch: false } => &[NAVIGATE, TOGGLE, CANCEL],
        TipsFor::Toggle { switch: true } => &[NAVIGATE, SWITCH, TOGGLE, CANCEL],
        TipsFor::OwnAnswer => &[NAVIGATE, SUBMIT, CANCEL],
        TipsFor::Next => &[NAVIGATE, CONFIRM, CANCEL],
        TipsFor::Freeform => &[SUBMIT, CANCEL],
    }
}

/// 파킹할 질문의 화면 — 전에 준 답이 있으면 그 답이 고른 채로 선다(명세
/// T3 · T4 · T5): 한 개 고르기는 고른 보기에 커서가, 여러 개 고르기는 켠
/// 상자가, 자유 답은 그 행의 글이.
#[must_use]
pub fn view(prompt: &UserQuestionPrompt) -> Question {
    let rows = rows(&prompt.options);
    let has_options = !rows.is_empty();
    let multi_select = has_options && prompt.multi_select;
    let step = prompt.step.as_ref();
    let any_preview = prompt.options.iter().any(|option| option.preview.is_some());
    let moves = step.is_some() && prompt.moves.is_some();
    let answer = step.and_then(|step| step.answered.get(step.index)).and_then(|(_, answer)| answer.clone());
    let label_of = |text: &str| prompt.options.iter().position(|option| option.label == text);
    let typed = answer
        .iter()
        .flatten()
        .find(|text| label_of(text.as_str()).is_none())
        .cloned()
        .unwrap_or_default();
    let draft = step
        .and_then(|step| step.drafts.get(step.index))
        .filter(|draft| !draft.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| typed.clone());
    let selected = answer
        .as_ref()
        .filter(|_| !multi_select)
        .and_then(|answer| answer.first())
        .and_then(|first| label_of(first.as_str()))
        .unwrap_or(0);
    Question {
        progress: step.map_or_else(
            || progress(prompt.header.as_deref()),
            |step| progress_at(step.index, step.total(), prompt.header.as_deref()),
        ),
        // Each line keeps its own row; a line break is not a control
        // character to flatten here, the head wraps each line on its own.
        question: prompt
            .question
            .trim_end()
            .split('\n')
            .map(|line| crate::util::ansi::sanitize_inline(line.trim_end_matches('\r')))
            .collect::<Vec<_>>()
            .join("\n"),
        checked: if multi_select {
            prompt
                .options
                .iter()
                .map(|option| answer.iter().flatten().any(|picked| *picked == option.label))
                .collect()
        } else {
            Vec::new()
        },
        other_index: has_options.then_some(prompt.options.len()),
        other_input: false,
        draft,
        // What a multi-select question was answered in its own words is
        // the part of its answer no option carries.
        own_answer: (multi_select && !typed.is_empty()).then_some(typed),
        next_row: multi_select.then_some(if step.is_some() { "Next" } else { "Submit" }),
        rows,
        selected,
        tips: tips(match (has_options, multi_select) {
            (false, _) => TipsFor::Freeform,
            (true, true) => TipsFor::Toggle { switch: moves },
            (true, false) => TipsFor::Select { switch: moves },
        }),
        call: QuestionCall {
            tabs: step.map(|step| tabs(step, &prompt.question)).unwrap_or_default(),
            index: step.map_or(0, |step| step.index),
            previews: if any_preview && !multi_select {
                prompt.options.iter().map(|option| option.preview.clone()).collect()
            } else {
                Vec::new()
            },
            answered: step.map(answered).unwrap_or_default(),
            drafts: step.map(|step| step.drafts.clone()).unwrap_or_default(),
            label: label(prompt.header.as_deref(), &prompt.question),
            answer,
            moves,
            review: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{progress, rows, tips, view, TipsFor};
    use runtime::message_stream::{BlockId, QuestionOption, UserQuestionPrompt};

    fn prompt(options: Vec<QuestionOption>, multi: bool) -> UserQuestionPrompt {
        let (responder, _rx) = tokio::sync::oneshot::channel();
        UserQuestionPrompt {
            id: BlockId(7),
            question: "Which auth method?".to_string(),
            header: Some("Auth".to_string()),
            options,
            multi_select: multi,
            step: None,
            moves: None,
            responder,
        }
    }

    #[test]
    fn the_progress_row_is_the_codex_one_plus_our_chip() {
        assert_eq!(progress(None), "Question 1/1 (1 unanswered)");
        assert_eq!(progress(Some("  ")), "Question 1/1 (1 unanswered)");
        assert_eq!(progress(Some("Auth")), "Question 1/1 (1 unanswered) · Auth");
    }

    #[test]
    fn a_row_carries_the_label_and_its_one_line() {
        let built = rows(&[
            QuestionOption {
                label: "OAuth".to_string(),
                description: Some("Browser flow.".to_string()),
                preview: None,
            },
            QuestionOption::plain("API key"),
        ]);
        assert_eq!(built[0].label, "OAuth");
        assert_eq!(built[0].description, "Browser flow.");
        assert_eq!(built[1].label, "API key");
        assert_eq!(built[1].description, "");
    }

    #[test]
    fn an_option_question_renders_the_codex_other_row_last() {
        let view = view(&prompt(
            vec![QuestionOption::plain("OAuth"), QuestionOption::plain("API key")],
            false,
        ));

        let plain = view
            .lines(80, 24)
            .iter()
            .map(super::super::ansi::Line::plain)
            .collect::<Vec<_>>();

        assert!(
            plain.iter().any(|line| line.contains("3. None of the above")),
            "other row was missing from {plain:?}"
        );
    }

    /// Claude Code's words under the list (t-174220 명세 H9); ←/→ only
    /// where they move between questions.
    #[test]
    fn the_tips_are_claude_codes() {
        let words = |at: TipsFor| tips(at).iter().map(|tip| tip.text).collect::<Vec<_>>();
        let select = TipsFor::Select { switch: false };
        assert_eq!(words(select), ["↑/↓ to navigate", "enter to select", "esc to cancel"]);
        assert_eq!(words(TipsFor::Toggle { switch: false }), ["↑/↓ to navigate", "space to toggle", "esc to cancel"]);
        assert_eq!(
            words(TipsFor::Select { switch: true }),
            ["↑/↓ to navigate", "←/→ to switch", "enter to select", "esc to cancel"]
        );
        assert_eq!(words(TipsFor::OwnAnswer), ["↑/↓ to navigate", "enter to submit", "esc to cancel"]);
        assert_eq!(words(TipsFor::Next), ["↑/↓ to navigate", "enter to confirm", "esc to cancel"]);
        assert!(tips(select)[1].highlight, "the select key is the lit one");
        assert!(!tips(select)[0].highlight);
    }

    #[test]
    fn a_multi_select_view_starts_with_every_box_empty() {
        let view = view(&prompt(
            vec![QuestionOption::plain("a"), QuestionOption::plain("b")],
            true,
        ));
        assert!(view.is_multi());
        assert_eq!(view.checked, vec![false, false]);
        assert_eq!(view.standing_answer(), None, "켠 상자가 없으면 답도 없다");
    }

    #[test]
    fn a_freeform_view_has_no_rows_and_no_toggle_hint() {
        let view = view(&prompt(Vec::new(), false));
        assert!(view.is_freeform());
        assert!(!view.is_multi());
        assert_eq!(
            view.tips.iter().map(|tip| tip.text).collect::<Vec<_>>(),
            vec!["enter to submit", "esc to cancel"]
        );
    }

    /// 다중 선택으로 왔어도 보기가 없으면 자유 서술이다 — 켤 상자가 없다.
    #[test]
    fn multi_select_without_options_is_still_freeform() {
        let view = view(&prompt(Vec::new(), true));
        assert!(view.is_freeform());
        assert!(!view.is_multi());
    }
}
