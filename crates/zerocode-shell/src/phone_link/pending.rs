//! A paired phone can answer a structured request from a live agent.
//! Provider IDs and option values stay on the PC. No terminal keys are sent.

use serde::Serialize;
use serde_json::{Value, json};
use zerocode_core::ask::{AskOption, AskPrompt, AskQuestion, AskSelection};

use super::review::clean;
use super::view::{self, QuestionView};
use crate::wire_runtime::{WireAsk, WireOption};

pub(super) const PREFIX: &str = "work-";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pending {
    #[serde(flatten)]
    pub(super) card: QuestionView,
    pub(super) kind: &'static str,
    allow_other: Vec<bool>,
    #[serde(skip)]
    origin: String,
    #[serde(skip)]
    prompt: AskPrompt,
    #[serde(skip)]
    decisions: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reply {
    Decision(String),
    Answers(Vec<Vec<String>>),
}

// If a label would have to be changed, it cannot reliably identify a choice.
// Never turn an incomplete or masked command into a mobile approval.
pub(super) fn displayed(raw: &str, limit: usize) -> Option<String> {
    let words = raw.trim();
    let visible = clean(words, limit);
    (!words.is_empty()
        && visible == words
        && !words.contains(['\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}']))
    .then_some(visible)
}

/// A single decision must identify one option, never an alias for a wider grant.
pub(super) fn approval_option_id(
    options: &[WireOption],
    confirm: bool,
    always: bool,
) -> Option<&str> {
    let kind = match (confirm, always) {
        (false, _) => "reject_once",
        (true, true) => "allow_always",
        (true, false) => "allow_once",
    };
    let mut matches = options.iter().filter(|opt| opt.kind == kind);
    let option = matches.next()?;
    if option.id.is_empty()
        || matches.next().is_some()
        || options.iter().filter(|opt| opt.id == option.id).count() != 1
    {
        return None;
    }
    Some(&option.id)
}

pub(super) fn approval_target(raw: &str) -> Option<String> {
    // The existing CLI approval summary ends with an ellipsis when clipped.
    let target = displayed(raw, 2048)?;
    (!target.ends_with('…') && !target.contains("[redacted]")).then_some(target)
}

impl Pending {
    pub(super) fn waiting(&self) -> &'static str {
        if self.kind == "approval" {
            "permission"
        } else {
            "question"
        }
    }

    fn build(
        origin: String,
        kind: &'static str,
        mut questions: Vec<AskQuestion>,
        allow_other: Vec<bool>,
        decisions: Vec<String>,
    ) -> Option<Self> {
        if questions.is_empty() || questions.len() > 12 || allow_other.len() != questions.len() {
            return None;
        }
        for (question, &free) in questions.iter_mut().zip(&allow_other) {
            if question.options.len() > 32 || (!free && question.options.is_empty()) {
                return None;
            }
            question.question = displayed(&question.question, 2048)?;
            let mut labels = std::collections::HashSet::new();
            question.header = question.header.as_deref().map(|v| clean(v, 96));
            for option in &mut question.options {
                let label = displayed(&option.label, 512)?;
                if label != option.label || !labels.insert(label) {
                    return None;
                }
                option.description = option.description.as_deref().map(|v| clean(v, 512));
            }
        }
        let prompt = AskPrompt { questions };
        if serde_json::to_vec(&prompt).ok()?.len() > super::instruction::MAX_TEXT_BYTES {
            return None;
        }
        Some(Self {
            card: QuestionView {
                question_id: String::new(),
                questions: view::items(&prompt),
            },
            origin,
            kind,
            allow_other,
            prompt,
            decisions,
        })
    }

    fn approval(origin: String, tool: &str, target: &str, deny: &str, allow: &str) -> Option<Self> {
        if deny.is_empty() || allow.is_empty() || deny == allow {
            return None;
        }
        let question = AskQuestion {
            header: Some(displayed(tool, 96)?),
            question: approval_target(target)?,
            multi_select: false,
            options: ["deny", "allow_once"]
                .into_iter()
                .map(|label| AskOption {
                    label: label.into(),
                    description: None,
                })
                .collect(),
        };
        Self::build(
            origin,
            "approval",
            vec![question],
            vec![false],
            vec![deny.into(), allow.into()],
        )
    }

    /// The device grant signs this exact launch, question and choice mapping.
    pub(super) fn binding(&self, identity: &str) -> String {
        json!([
            "pending",
            identity,
            self.origin,
            self.kind,
            self.prompt,
            self.allow_other,
            self.decisions
        ])
        .to_string()
    }

    pub(super) fn answer(&self, selections: &[AskSelection]) -> Option<Reply> {
        if selections.len() != self.prompt.questions.len()
            || !view::validate_phone_selections(&self.prompt, selections)
        {
            return None;
        }
        if !self.decisions.is_empty() {
            let [selection] = selections else {
                return None;
            };
            let [index] = selection.indices.as_slice() else {
                return None;
            };
            if !selection.other.is_empty() {
                return None;
            }
            return self.decisions.get(*index).cloned().map(Reply::Decision);
        }
        let mut responses = Vec::new();
        for ((row, q), free) in selections
            .iter()
            .zip(&self.prompt.questions)
            .zip(&self.allow_other)
        {
            let mut values: Vec<_> = row
                .indices
                .iter()
                .map(|&i| q.options[i].label.clone())
                .collect();
            let other = row.other.trim();
            if !other.is_empty() {
                if !*free || (!q.multi_select && !values.is_empty()) {
                    return None;
                }
                values.push(other.to_string());
            }
            if values.is_empty() {
                return None;
            }
            responses.push(values);
        }
        Some(Reply::Answers(responses))
    }

    pub(super) fn wire(ask: &WireAsk) -> Option<Self> {
        let origin = json!([ask.phone_id, ask.method]).to_string();
        match ask.kind {
            "question" => {
                let mut ids = std::collections::HashSet::new();
                if ask
                    .questions
                    .iter()
                    .any(|q| q.secret || q.id.is_empty() || !ids.insert(&q.id))
                {
                    return None;
                }
                let questions = ask
                    .questions
                    .iter()
                    .map(|q| AskQuestion {
                        header: (!q.header.is_empty()).then(|| q.header.clone()),
                        question: q.question.clone(),
                        multi_select: q.multi_select,
                        options: q
                            .options
                            .iter()
                            .map(|o| AskOption {
                                label: o.label.clone(),
                                description: (!o.description.is_empty())
                                    .then(|| o.description.clone()),
                            })
                            .collect(),
                    })
                    .collect();
                let other = ask
                    .questions
                    .iter()
                    .map(|q| q.other || q.options.is_empty())
                    .collect();
                Self::build(origin, "question", questions, other, vec![])
            }
            // Plan, file-diff and expanded permission profiles need the full desktop review.
            "approval"
                if ask.plan.is_none()
                    && ask.edits.is_empty()
                    && !matches!(
                        ask.method.as_str(),
                        "item/permissions/requestApproval" | "item/fileChange/requestApproval"
                    ) =>
            {
                Self::approval(
                    origin,
                    &ask.tool,
                    ask.summary.as_deref()?,
                    approval_option_id(&ask.options, false, false)?,
                    approval_option_id(&ask.options, true, false)?,
                )
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ZoPrompt {
    pub(super) id: u64,
    pub(super) epoch: u64,
    pub(super) request: Pending,
}

impl ZoPrompt {
    fn parse(epoch: u64, frame: &Value) -> Option<Self> {
        let id = frame
            .get("prompt_id")?
            .as_u64()
            .filter(|id| *id != u64::MAX)?;
        let origin = json!([epoch, id]).to_string();
        let request = match frame["type"].as_str()? {
            "user_question_prompt" => {
                let options = frame["options"]
                    .as_array()?
                    .iter()
                    .map(|opt| {
                        Some(AskOption {
                            label: opt.as_str()?.to_string(),
                            description: None,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?;
                let q = AskQuestion {
                    header: None,
                    question: frame["question"].as_str()?.to_owned(),
                    multi_select: frame["multi_select"].as_bool().unwrap_or(false),
                    options,
                };
                Pending::build(origin, "question", vec![q], vec![true], vec![])?
            }
            "permission_prompt"
                if frame["person_only"] != false && !frame["person_only"].is_null() =>
            {
                return None;
            }
            "permission_prompt" if frame["kind"].is_null() => {
                let choices = frame["choices"].as_array()?;
                if !["allow_once", "deny"]
                    .iter()
                    .all(|tag| choices.iter().any(|c| c["decision"] == *tag))
                {
                    return None;
                }
                let reason = frame["reasoning"].as_str()?.trim();
                let target = frame["file_target"].as_str().unwrap_or("").trim();
                let detail = [reason, target]
                    .into_iter()
                    .filter(|v| !v.is_empty())
                    .map(approval_target)
                    .collect::<Option<Vec<_>>>()?
                    .join(" · ");
                Pending::approval(
                    origin,
                    frame["tool_name"].as_str()?,
                    &detail,
                    "deny",
                    "allow_once",
                )?
            }
            _ => return None,
        };
        Some(Self { id, epoch, request })
    }

    pub(crate) fn observe(current: &mut Option<Self>, epoch: u64, frame: &Value) {
        match frame["type"].as_str() {
            Some("permission_prompt" | "user_question_prompt") => {
                *current = Self::parse(epoch, frame)
            }
            Some("prompt_resolved")
                if current.as_ref().is_some_and(|p| frame["prompt_id"] == p.id) =>
            {
                *current = None
            }
            Some("turn") => *current = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection(indices: &[usize], other: &str) -> AskSelection {
        AskSelection {
            indices: indices.to_vec(),
            other: other.into(),
        }
    }

    #[test]
    fn only_offered_single_call_decisions_from_the_current_prompt() {
        let mut event = json!({"type":"permission_prompt", "prompt_id":7, "tool_name":"Read",
        "reasoning":"Read the file", "file_target":"README.md", "choices":[
            {"decision":"allow_always"}, {"decision":"allow_once"}, {"decision":"deny"}
        ]});
        let mut current = None;
        ZoPrompt::observe(&mut current, 5, &event);
        let request = &current.as_ref().unwrap().request;
        assert_eq!(
            request.answer(&[selection(&[0], "")]),
            Some(Reply::Decision("deny".into()))
        );
        assert_eq!(
            request.answer(&[selection(&[1], "")]),
            Some(Reply::Decision("allow_once".into()))
        );
        assert_eq!(request.answer(&[selection(&[2], "")]), None);
        assert_eq!(request.answer(&[selection(&[], "allow_always")]), None);
        assert_ne!(
            request.binding("pane"),
            ZoPrompt::parse(6, &event).unwrap().request.binding("pane")
        );
        let card = serde_json::to_string(request).unwrap();
        assert!(!card.contains("allow_always") && !card.contains("prompt_id"));
        ZoPrompt::observe(
            &mut current,
            5,
            &json!({"type":"prompt_resolved","prompt_id":6}),
        );
        assert!(current.is_some());
        ZoPrompt::observe(
            &mut current,
            5,
            &json!({"type":"prompt_resolved","prompt_id":7}),
        );
        assert!(current.is_none());
        for (key, value) in [
            ("person_only", json!(true)),
            ("kind", json!("question")),
            (
                "choices",
                json!([{"decision":"allow_always"},{"decision":"deny"}]),
            ),
            ("prompt_id", json!(u64::MAX)),
        ] {
            let mut disabled = event.clone();
            disabled[key] = value;
            assert!(ZoPrompt::parse(5, &disabled).is_none());
        }
        event["reasoning"] = json!("hidden suffix…");
        assert!(ZoPrompt::parse(5, &event).is_none());
        event["reasoning"] = json!("x".repeat(2049));
        assert!(ZoPrompt::parse(5, &event).is_none());
    }

    #[test]
    fn answer_the_questions_in_order_and_retire_on_turn_change() {
        let event = json!({"type":"user_question_prompt", "prompt_id":3, "question":"Which?",
            "options":["A","B"],"multi_select":true});
        let mut current = None;
        ZoPrompt::observe(&mut current, 1, &event);
        let request = &current.as_ref().unwrap().request;
        assert_eq!(
            request.answer(&[selection(&[1, 0], "C")]),
            Some(Reply::Answers(vec![vec![
                "B".into(),
                "A".into(),
                "C".into()
            ]]))
        );
        assert_eq!(request.answer(&[selection(&[1, 1], "")]), None);
        assert_eq!(request.answer(&[selection(&[], "")]), None);
        ZoPrompt::observe(&mut current, 1, &json!({"type":"turn"}));
        assert!(current.is_none());
    }
}
