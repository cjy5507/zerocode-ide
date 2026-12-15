//! What one pane looks like on the phone, and when the phone is told.
//!
//! The projection keeps four facts — which agent, which checkout (by its
//! folder name, as the window's own notices call it), what it waits on, since
//! when — and drops everything a pane holds besides: the full path, the
//! command line, its environment, the agent's words and the screen.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sha2::{Digest as _, Sha256};
use zerocode_core::ask::{AskPrompt, AskSelection};
use zerocode_core::board::{BoardCardAutonomy, Bucket};

use super::server::PaneView;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuestionView {
    pub(crate) question_id: String,
    pub(crate) questions: Vec<QuestionItemView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuestionItemView {
    pub(crate) question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) header: Option<String>,
    pub(crate) multi_select: bool,
    pub(crate) options: Vec<QuestionOptionView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuestionOptionView {
    pub(crate) label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
}

/// Maximum byte length accepted for a phone answer's free-text `other` field.
pub(crate) const MAX_PHONE_OTHER_BYTES: usize = 2048;

/// Strictly validate phone-submitted `selections` against `prompt` before any
/// keystrokes or text reach a terminal PTY.
pub(crate) fn validate_phone_selections(prompt: &AskPrompt, selections: &[AskSelection]) -> bool {
    if prompt.questions.is_empty()
        || selections.is_empty()
        || selections.len() > prompt.questions.len()
    {
        return false;
    }
    for (question, selection) in prompt.questions.iter().zip(selections.iter()) {
        if !question.multi_select && selection.indices.len() > 1 {
            return false;
        }
        let mut seen = HashSet::with_capacity(selection.indices.len());
        for &idx in &selection.indices {
            if idx >= question.options.len() || !seen.insert(idx) {
                return false;
            }
        }
        if selection.other.len() > MAX_PHONE_OTHER_BYTES
            || selection.other.chars().any(|c| c.is_control() && c != '\n')
        {
            return false;
        }
    }
    zerocode_core::ask::has_answer(prompt, selections)
}

pub(crate) fn waiting_since_ms(state_started_at: i64, at: i64) -> i64 {
    if state_started_at > 0 {
        state_started_at
    } else {
        at
    }
}

pub(crate) fn question_id(
    term: u32,
    agent: &str,
    prompt: &AskPrompt,
    waiting_since_ms: i64,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(term.to_le_bytes());
    hasher.update([0]);
    hasher.update(agent.as_bytes());
    hasher.update([0]);
    hasher.update(waiting_since_ms.to_le_bytes());
    hasher.update([0]);
    hasher.update(serde_json::to_string(prompt).unwrap_or_default().as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Everything the window hands over about one pane; most of it stays here.
#[derive(Debug, Clone, Default)]
pub(crate) struct RawPane<'a> {
    pub(crate) term: u32,
    pub(crate) agent: &'a str,
    pub(crate) state: &'a str,
    /// The ledger's word for the pane's worker, empty when no ledger seated it.
    pub(crate) ledger: &'a str,
    pub(crate) autonomy: Option<&'a BoardCardAutonomy>,
    pub(crate) at: i64,
    pub(crate) state_started_at: i64,
    pub(crate) worktree: Option<&'a str>,
    pub(crate) task_id: Option<&'a str>,
    pub(crate) approval: bool,
    pub(crate) ask_from_hook: bool,
    pub(crate) ask: Option<&'a AskPrompt>,
}

/// The last segment of a checkout path — the word a window notice already
/// uses for it.
pub(crate) fn place_of(worktree: &str) -> String {
    worktree
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_string()
}

/// A task id the ledger minted (`t-123`), or nothing: free text from a
/// briefing never reaches the phone.
fn task_word(task_id: Option<&str>) -> Option<String> {
    let id = task_id?.trim();
    let digits = id.strip_prefix("t-")?;
    (!digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| id.to_string())
}

/// The pane's name on the phone: its checkout's folder, else its agent.
fn name_of(raw: &RawPane<'_>) -> String {
    let name = raw.worktree.map(place_of).unwrap_or_default();
    if name.is_empty() {
        raw.agent.to_string()
    } else {
        name
    }
}

pub(crate) fn project(raw: &RawPane<'_>) -> Option<PaneView> {
    let bucket = match Bucket::of_pane(raw.state, raw.ledger, raw.autonomy) {
        // The phone has no idle column, so a finished turn with a pause behind it stays done.
        Bucket::Idle if Bucket::of_word(raw.state) == Bucket::Done => Bucket::Done,
        bucket => bucket,
    };
    let group = match bucket {
        Bucket::Attention => "attention",
        Bucket::Working => "working",
        Bucket::Done => "done",
        Bucket::Idle => return None,
    };
    let name = name_of(raw);
    let since_ms = waiting_since_ms(raw.state_started_at, raw.at);
    let question = if bucket == Bucket::Attention && !raw.approval && raw.ask_from_hook {
        raw.ask
            .filter(|prompt| !prompt.questions.is_empty())
            .map(|prompt| QuestionView {
                question_id: question_id(raw.term, raw.agent, prompt, since_ms),
                questions: prompt
                    .questions
                    .iter()
                    .map(|item| QuestionItemView {
                        question: item.question.clone(),
                        header: item.header.clone(),
                        multi_select: item.multi_select,
                        options: item
                            .options
                            .iter()
                            .map(|opt| QuestionOptionView {
                                label: opt.label.clone(),
                                description: opt.description.clone(),
                            })
                            .collect(),
                    })
                    .collect(),
            })
    } else {
        None
    };
    Some(PaneView {
        id: format!("term-{}", raw.term),
        agent: raw.agent.to_string(),
        name,
        task: task_word(raw.task_id),
        group,
        waiting: (bucket == Bucket::Attention).then_some(if raw.approval {
            "permission"
        } else {
            "question"
        }),
        since_ms,
        question,
    })
}

/// A pane at rest that [`project`] leaves off, for a phone allowed to send
/// work: the agents such work goes to, in an `idle` group of their own.
pub(crate) fn resting(raw: &RawPane<'_>) -> PaneView {
    PaneView {
        id: format!("term-{}", raw.term),
        agent: raw.agent.to_string(),
        name: name_of(raw),
        task: task_word(raw.task_id),
        group: "idle",
        waiting: None,
        since_ms: waiting_since_ms(raw.state_started_at, raw.at),
        question: None,
    }
}

/// Rings from one pane inside this long fold into the next notice.
pub(crate) const FOLD_MS: i64 = 2 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Send now; `more` rings from this pane were folded since the last one.
    Send { more: u32 },
    /// A notice for this pane went out moments ago; this one is counted.
    Fold,
    /// The person is at the window: the phone stays quiet.
    Present,
}

/// When a phone is told: never while the person is at the window, and once
/// per pane per [`FOLD_MS`] — the push service's `Topic` replaces an
/// undelivered notice of the same pane, and this counts the ones in between.
#[derive(Debug, Default)]
pub(crate) struct Gate {
    panes: HashMap<u32, (i64, u32)>,
}

impl Gate {
    pub(crate) fn judge(&mut self, term: u32, present: bool, now_ms: i64) -> Verdict {
        if present {
            return Verdict::Present;
        }
        match self.panes.get_mut(&term) {
            Some((sent, folded)) if now_ms.saturating_sub(*sent) < FOLD_MS => {
                *folded += 1;
                Verdict::Fold
            }
            Some((sent, folded)) => {
                let more = *folded;
                *sent = now_ms;
                *folded = 0;
                Verdict::Send { more }
            }
            None => {
                self.panes.insert(term, (now_ms, 0));
                Verdict::Send { more: 0 }
            }
        }
    }
}

/// The notice's payload. The phone's service worker words it in the
/// phone's own language; no sentence is composed here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Notice {
    pub(crate) v: u8,
    pub(crate) kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pane: Option<String>,
    pub(crate) more: u32,
}

impl Notice {
    pub(crate) fn for_pane(view: &PaneView, more: u32) -> Self {
        Self {
            v: 1,
            kind: view.waiting.unwrap_or("question"),
            agent: Some(view.agent.clone()),
            name: Some(view.name.clone()),
            task: view.task.clone(),
            pane: Some(view.id.clone()),
            more,
        }
    }

    pub(crate) fn test() -> Self {
        Self {
            v: 1,
            kind: "test",
            agent: None,
            name: None,
            task: None,
            pane: None,
            more: 0,
        }
    }

    /// RFC 8030 `Topic`: one per pane, so the push service keeps only the
    /// newest undelivered notice of it.
    pub(crate) fn topic(&self) -> String {
        self.pane.as_deref().map_or_else(
            || "zerocode-test".to_string(),
            |pane| format!("zerocode-{pane}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw<'a>(state: &'a str) -> RawPane<'a> {
        RawPane {
            term: 7,
            agent: "claude",
            state,
            ledger: "",
            autonomy: None,
            at: 50,
            state_started_at: 40,
            worktree: Some("/srv/fixture/secret-client/checkout-a"),
            task_id: Some("t-123"),
            approval: false,
            ask_from_hook: true,
            ask: None,
        }
    }

    #[test]
    fn a_pane_keeps_only_the_folder_name_and_never_the_path() {
        let view = project(&raw("waiting")).expect("attention");
        assert_eq!(view.name, "checkout-a");
        let text = serde_json::to_string(&view).unwrap();
        assert!(!text.contains("/srv"));
        assert!(!text.contains("secret-client"));
        assert!(!text.contains('/'));
        assert_eq!(view.group, "attention");
        assert_eq!(view.waiting, Some("question"));
        assert_eq!(view.since_ms, 40);
        assert_eq!(view.task.as_deref(), Some("t-123"));
    }

    #[test]
    fn a_windows_path_is_cut_the_same_way() {
        let mut pane = raw("working");
        pane.worktree = Some(r"C:\work\fixture\checkout-b\");
        assert_eq!(project(&pane).unwrap().name, "checkout-b");
    }

    #[test]
    fn a_permission_wait_is_named_as_one() {
        let mut pane = raw("awaiting-permission");
        pane.approval = true;
        assert_eq!(project(&pane).unwrap().waiting, Some("permission"));
    }

    #[test]
    fn idle_panes_are_left_off_and_finished_ones_kept() {
        assert!(project(&raw("idle")).is_none());
        assert_eq!(project(&raw("done")).unwrap().group, "done");
        assert_eq!(project(&raw("working")).unwrap().waiting, None);
    }

    #[test]
    fn a_resting_pane_is_drawn_idle_by_its_folder_name_alone() {
        let view = resting(&raw("idle"));
        assert_eq!(view.id, "term-7");
        assert_eq!(view.group, "idle");
        assert_eq!(view.name, "checkout-a");
        assert_eq!(view.task.as_deref(), Some("t-123"));
        assert_eq!(view.waiting, None);
        assert!(view.question.is_none());
        let text = serde_json::to_string(&view).unwrap();
        assert!(!text.contains('/'), "{text}");
    }

    #[test]
    fn free_text_never_passes_as_a_task() {
        let mut pane = raw("working");
        pane.task_id = Some("deploy /etc/passwd");
        assert_eq!(project(&pane).unwrap().task, None);
        pane.task_id = Some("t-12a");
        assert_eq!(project(&pane).unwrap().task, None);
    }

    #[test]
    fn rings_from_one_pane_fold_and_the_next_notice_counts_them() {
        let mut gate = Gate::default();
        assert_eq!(gate.judge(1, false, 0), Verdict::Send { more: 0 });
        assert_eq!(gate.judge(1, false, 1_000), Verdict::Fold);
        assert_eq!(gate.judge(1, false, 2_000), Verdict::Fold);
        assert_eq!(
            gate.judge(2, false, 2_500),
            Verdict::Send { more: 0 },
            "another pane is its own"
        );
        assert_eq!(gate.judge(1, false, FOLD_MS + 1), Verdict::Send { more: 2 });
        assert_eq!(gate.judge(1, false, FOLD_MS + 2), Verdict::Fold);
    }

    #[test]
    fn nothing_is_sent_while_the_person_is_at_the_window() {
        let mut gate = Gate::default();
        assert_eq!(gate.judge(1, true, 0), Verdict::Present);
        assert_eq!(
            gate.judge(1, false, 1),
            Verdict::Send { more: 0 },
            "a quiet ring is not counted as sent"
        );
    }

    #[test]
    fn the_notice_carries_names_only() {
        let view = project(&raw("waiting")).unwrap();
        let notice = Notice::for_pane(&view, 3);
        let text = serde_json::to_string(&notice).unwrap();
        assert!(!text.contains('/'));
        assert_eq!(notice.topic(), "zerocode-term-7");
        assert!(notice.topic().len() <= 32);
        assert_eq!(Notice::test().kind, "test");
    }

    #[test]
    fn question_projects_only_for_non_approval_attention_with_questions() {
        use zerocode_core::ask::{AskOption, AskQuestion};

        let prompt = AskPrompt {
            questions: vec![AskQuestion {
                question: "Pick one?".into(),
                header: Some("Choice".into()),
                multi_select: false,
                options: vec![AskOption {
                    label: "Alpha".into(),
                    description: Some("First".into()),
                }],
            }],
        };

        let mut pane = raw("waiting");
        pane.ask = Some(&prompt);
        let view = project(&pane).expect("attention");
        let q = view.question.expect("question projected");
        assert_eq!(q.question_id, question_id(7, "claude", &prompt, 40));
        assert_eq!(q.question_id.len(), 16);
        assert!(
            q.question_id
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(q.questions.len(), 1);
        assert_eq!(q.questions[0].question, "Pick one?");
        assert_eq!(q.questions[0].options[0].label, "Alpha");

        let mut scraped = raw("waiting");
        scraped.ask_from_hook = false;
        scraped.ask = Some(&prompt);
        assert!(
            project(&scraped).unwrap().question.is_none(),
            "screen-scraped menu must never project as a phone question"
        );

        let mut permission = raw("waiting");
        permission.approval = true;
        permission.ask = Some(&prompt);
        assert!(project(&permission).unwrap().question.is_none());

        let mut working = raw("working");
        working.ask = Some(&prompt);
        assert!(project(&working).unwrap().question.is_none());

        let empty_prompt = AskPrompt {
            questions: Vec::new(),
        };
        let mut empty = raw("waiting");
        empty.ask = Some(&empty_prompt);
        assert!(project(&empty).unwrap().question.is_none());

        assert_ne!(
            question_id(7, "claude", &prompt, 40),
            question_id(8, "claude", &prompt, 40)
        );
        assert_ne!(
            question_id(7, "claude", &prompt, 40),
            question_id(7, "codex", &prompt, 40)
        );
        assert_ne!(
            question_id(7, "claude", &prompt, 40),
            question_id(7, "claude", &prompt, 41),
            "repeated identical question at a later timestamp gets a fresh id"
        );
    }

    #[test]
    fn phone_selection_validation_enforces_bounds_uniqueness_and_control_chars() {
        use zerocode_core::ask::{AskOption, AskQuestion};

        let single_prompt = AskPrompt {
            questions: vec![AskQuestion {
                question: "Pick one?".into(),
                header: None,
                multi_select: false,
                options: vec![
                    AskOption {
                        label: "A".into(),
                        description: None,
                    },
                    AskOption {
                        label: "B".into(),
                        description: None,
                    },
                ],
            }],
        };

        assert!(validate_phone_selections(
            &single_prompt,
            &[AskSelection {
                indices: vec![0],
                other: String::new(),
            }]
        ));
        assert!(validate_phone_selections(
            &single_prompt,
            &[AskSelection {
                indices: Vec::new(),
                other: "line one\nline two".into(),
            }]
        ));
        assert!(validate_phone_selections(
            &single_prompt,
            &[AskSelection {
                indices: Vec::new(),
                other: "a".repeat(MAX_PHONE_OTHER_BYTES),
            }]
        ));

        // 1) Empty or more selections than questions.
        assert!(!validate_phone_selections(&single_prompt, &[]));
        assert!(!validate_phone_selections(
            &single_prompt,
            &[
                AskSelection {
                    indices: vec![0],
                    other: String::new(),
                },
                AskSelection {
                    indices: vec![1],
                    other: String::new(),
                },
            ]
        ));
        assert!(!validate_phone_selections(
            &single_prompt,
            &[AskSelection {
                indices: Vec::new(),
                other: "   ".into(),
            }]
        ));

        // 2) Out-of-range index (including huge values that would overflow/OOM).
        for bad_idx in [2, 4_000_000_000] {
            assert!(
                !validate_phone_selections(
                    &single_prompt,
                    &[AskSelection {
                        indices: vec![bad_idx],
                        other: String::new(),
                    }]
                ),
                "bad index {bad_idx}"
            );
        }

        // 3) Multiple indices on single-select question.
        assert!(!validate_phone_selections(
            &single_prompt,
            &[AskSelection {
                indices: vec![0, 1],
                other: String::new(),
            }]
        ));

        // 3b) Duplicate indices on multi-select question.
        let multi_prompt = AskPrompt {
            questions: vec![AskQuestion {
                question: "Pick many?".into(),
                header: None,
                multi_select: true,
                options: vec![
                    AskOption {
                        label: "A".into(),
                        description: None,
                    },
                    AskOption {
                        label: "B".into(),
                        description: None,
                    },
                ],
            }],
        };
        assert!(validate_phone_selections(
            &multi_prompt,
            &[AskSelection {
                indices: vec![0, 1],
                other: String::new(),
            }]
        ));
        assert!(!validate_phone_selections(
            &multi_prompt,
            &[AskSelection {
                indices: vec![0, 0],
                other: String::new(),
            }]
        ));

        // 4) Over-length `other` and control characters other than `\n`.
        assert!(!validate_phone_selections(
            &single_prompt,
            &[AskSelection {
                indices: Vec::new(),
                other: "a".repeat(MAX_PHONE_OTHER_BYTES + 1),
            }]
        ));
        for bad_other in [
            "\x03", "\x1b[A", "\x04", "\r", "\0", "\t", "\x7f", "\u{009b}",
        ] {
            assert!(
                !validate_phone_selections(
                    &single_prompt,
                    &[AskSelection {
                        indices: Vec::new(),
                        other: bad_other.into(),
                    }]
                ),
                "control char should be rejected: {bad_other:?}"
            );
        }
    }
}
