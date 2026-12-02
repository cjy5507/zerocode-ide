//! Streaming-turn helpers — permission prompter adapter and tool summary
//! formatters used by [`ConversationRuntime::run_turn_streaming`].
//!
//! Two responsibilities live here:
//!
//! 1. The [`CapturePrompter`] adapter that converts the synchronous
//!    permission-prompter trait into something the async streaming path
//!    can `.await` against (per `.zo/code-rules.md` R3 — no `block_on`
//!    inside async context).
//! 2. The pure functions that build [`ToolPreview`] / single-line tool
//!    summary strings from the tool name + raw JSON input. These never
//!    touch ratatui types — they live in the runtime layer so both the
//!    streaming path and any non-TUI consumer get the same canonical
//!    summary.

use std::cell::RefCell;

use core_types::tool_names::CoreTool;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::message_stream::anthropic::tools::{preview_tool_input, tool_input_print};
use crate::message_stream::types::ToolPreview;
use crate::permission::{
    PermissionChoice as AsyncPermissionChoice, PermissionDecision as AsyncPermissionDecision,
    PermissionRequest as AsyncPermissionRequest, PromptQuestion as AsyncPromptQuestion,
    RiskLevel as AsyncRiskLevel,
};
use crate::permissions::{
    PermissionPromptDecision, PermissionPrompter, PermissionRequest as SyncPermissionRequest,
};

/// Sync `PermissionPrompter` adapter used internally by the streaming
/// path. Records the decision-request that the policy engine would
/// have asked a human about and answers with a tentative fixed reply
/// so the synchronous `authorize_with_context` call can complete
/// without blocking. After the call returns, the streaming loop
/// inspects the captured request and, if present, awaits the real
/// async prompter — this is how we satisfy R3 (no `block_on` inside
/// async context).
pub(crate) struct CapturePrompter {
    captured: RefCell<Option<SyncPermissionRequest>>,
    fake_answer: PermissionPromptDecision,
}

impl CapturePrompter {
    pub(crate) fn new(fake_answer: PermissionPromptDecision) -> Self {
        Self {
            captured: RefCell::new(None),
            fake_answer,
        }
    }

    pub(crate) fn take(&self) -> Option<SyncPermissionRequest> {
        self.captured.borrow_mut().take()
    }
}

impl PermissionPrompter for CapturePrompter {
    fn decide(&mut self, request: &SyncPermissionRequest) -> PermissionPromptDecision {
        *self.captured.borrow_mut() = Some(request.clone());
        self.fake_answer.clone()
    }
}

pub(crate) fn default_permission_choices() -> Vec<AsyncPermissionChoice> {
    vec![
        AsyncPermissionChoice {
            key: 'y',
            label: "Allow".to_string(),
            decision: AsyncPermissionDecision::Allow,
        },
        AsyncPermissionChoice {
            key: 'o',
            label: "Allow once".to_string(),
            decision: AsyncPermissionDecision::AllowOnce,
        },
        AsyncPermissionChoice {
            key: 'n',
            label: "Deny".to_string(),
            decision: AsyncPermissionDecision::Deny,
        },
    ]
}

/// The answers to a call only a person may allow (t-80732): this once, or
/// not at all. No lasting allow is offered — the next such call is asked
/// again. A front-end that decides in a person's absence reads a tool call
/// with no lasting allow as one only a person may answer, and refuses it;
/// every other call it approves by the allow-once answer alone (t-81117).
pub(crate) fn person_only_choices() -> Vec<AsyncPermissionChoice> {
    default_permission_choices()
        .into_iter()
        .filter(|choice| choice.decision != AsyncPermissionDecision::Allow)
        .collect()
}

/// One question the refusal ladder asks the person (t-6747). It goes through
/// the prompt every permission question uses, but it is not a tool: it names
/// none and carries no risk, and `question` — the ladder's own
/// [`refusal_switch_prompt`] or [`declined_images_prompt`] — is what the pane
/// titles it by and the window dresses it by (t-17474).
pub(crate) fn refusal_question(
    question: AsyncPromptQuestion,
    summary: String,
    reasoning: String,
    choices: Vec<AsyncPermissionChoice>,
) -> AsyncPermissionRequest {
    AsyncPermissionRequest {
        tool: String::new(),
        input_hash: format!("{:x}", Sha256::digest(summary.as_bytes())),
        input_summary: summary,
        reasoning,
        choices,
        risk_level: AsyncRiskLevel::Low,
        person_only: false,
        question: Some(question),
    }
}

/// What the ladder asks before it leaves the model the person chose.
pub(crate) fn refusal_switch_prompt() -> AsyncPromptQuestion {
    AsyncPromptQuestion {
        topic: core_types::retry_signal::REFUSAL_SWITCH_TOPIC.to_string(),
        title: core_types::retry_signal::REFUSAL_SWITCH_TITLE.to_string(),
    }
}

/// What the ladder asks about the declined request's images.
pub(crate) fn declined_images_prompt() -> AsyncPromptQuestion {
    AsyncPromptQuestion {
        topic: core_types::retry_signal::DECLINED_IMAGES_TOPIC.to_string(),
        title: core_types::retry_signal::DECLINED_IMAGES_TITLE.to_string(),
    }
}

/// The answers to leaving the chosen model: for this turn, from now on for
/// this model, or not at all.
pub(crate) fn refusal_switch_choices(from: &str) -> Vec<AsyncPermissionChoice> {
    vec![
        AsyncPermissionChoice {
            key: 'y',
            label: "Switch, and from now on".to_string(),
            decision: AsyncPermissionDecision::Allow,
        },
        AsyncPermissionChoice {
            key: 'o',
            label: "Switch for this turn".to_string(),
            decision: AsyncPermissionDecision::AllowOnce,
        },
        AsyncPermissionChoice {
            key: 'n',
            label: format!("Stay on {from}"),
            decision: AsyncPermissionDecision::Deny,
        },
    ]
}

/// The answers to the declined request's images: send it again without them,
/// or keep them.
pub(crate) fn declined_images_choices() -> Vec<AsyncPermissionChoice> {
    vec![
        AsyncPermissionChoice {
            key: 'o',
            label: "Retry without them".to_string(),
            decision: AsyncPermissionDecision::AllowOnce,
        },
        AsyncPermissionChoice {
            key: 'n',
            label: "Keep them".to_string(),
            decision: AsyncPermissionDecision::Deny,
        },
    ]
}

pub(crate) fn risk_from_tool_name(tool_name: &str) -> AsyncRiskLevel {
    let lower = tool_name.to_ascii_lowercase();
    if lower.contains("write")
        || lower.contains("edit")
        || lower.contains("bash")
        || lower.contains("shell")
        || lower.contains("exec")
    {
        AsyncRiskLevel::High
    } else if lower.contains("read") || lower.contains("grep") || lower.contains("glob") {
        AsyncRiskLevel::Low
    } else {
        AsyncRiskLevel::Medium
    }
}

/// Build the typed [`ToolPreview`] for a tool dispatch.
///
/// Parses the raw JSON input and routes it through the canonical
/// [`preview_tool_input`] builder so the dispatch path emits the same
/// typed previews (`Bash`/`Read`/`Grep`/…) as the streaming parser —
/// the TUI then renders `Ran rg -n …` / `Explored read keys.rs` instead
/// of leaking a truncated raw-JSON `Generic` summary. Unparseable input
/// falls back to the legacy `Generic` + truncated-text shape.
pub(crate) fn tool_preview_from(tool_name: &str, input: &str) -> ToolPreview {
    if let Ok(parsed) = serde_json::from_str::<Value>(input) {
        return preview_tool_input(tool_name, &parsed);
    }
    let summary = if input.chars().count() > 120 {
        format!("{}…", truncate_chars(input, 120))
    } else {
        input.to_string()
    };
    ToolPreview::Generic {
        name: tool_name.to_string(),
        input_summary: summary,
    }
}

/// The print of a dispatched call's whole input ([`tool_input_print`]), read
/// the way the streaming parser reads the input — as JSON, else as the text
/// it is — so one call prints alike on both roads.
pub(crate) fn tool_input_print_from(input: &str) -> String {
    let parsed =
        serde_json::from_str::<Value>(input).unwrap_or_else(|_| Value::String(input.to_string()));
    tool_input_print(&parsed)
}

pub(crate) fn tool_summary_line(tool_name: &str, input: &str) -> String {
    if let Some(summary) = extract_tool_summary(tool_name, input, false) {
        return summary;
    }
    let trimmed = input.trim();
    // `{}` is not an argument. Rendering it verbatim gave every argument-less
    // tool a `Name({})` row (and a bare `{}` wherever only the summary is
    // shown); the tool's own name is the whole story for such a call.
    let argumentless = serde_json::from_str::<Value>(trimmed)
        .is_ok_and(|value| crate::message_stream::anthropic::tools::json_is_argumentless(&value));
    if trimmed.is_empty() || argumentless {
        tool_name.to_string()
    } else if trimmed.chars().count() > 80 {
        // Never ship a mid-JSON cut: the TUI re-parses this summary
        // (`extract_call_json`) and a truncated `{"command": "rg -n \"…`
        // fails that parse, leaking raw JSON into the transcript. An
        // empty summary lets the typed preview drive the row instead.
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            String::new()
        } else {
            format!("{tool_name}({}…)", truncate_chars(trimmed, 80))
        }
    } else {
        format!("{tool_name}({trimmed})")
    }
}

/// Build the permission UI's deliberately narrow input summary. Known tools
/// expose only their canonical command/path/query preview; unknown payloads are
/// withheld rather than leaking short JSON values verbatim.
fn permission_input_summary(tool_name: &str, input: &str) -> String {
    extract_tool_summary(tool_name, input, true).unwrap_or_else(|| "Input details hidden".to_string())
}

fn extract_tool_summary(tool_name: &str, input: &str, full_file_path: bool) -> Option<String> {
    let v: Value = serde_json::from_str(input).ok()?;
    // The core tools under any of their names (`core_types::tool_names`).
    if let Some(tool) = CoreTool::of(tool_name) {
        return core_tool_summary(tool, &v, full_file_path);
    }
    let summary = match tool_name {
        "Agent" => v.get("description").and_then(Value::as_str)?.to_string(),
        "TaskUpdate" => {
            let id = v.get("id").and_then(Value::as_str).unwrap_or("?");
            let status = v.get("status").and_then(Value::as_str).unwrap_or("?");
            format!("#{id} → {status}")
        }
        "WebFetch" => {
            let url = v.get("url").and_then(Value::as_str)?;
            let short = truncate_chars(url, 50);
            short.to_string()
        }
        "WebSearch" => {
            let query = v.get("query").and_then(Value::as_str)?;
            format!("\"{query}\"")
        }
        // The `questions` array names each decision by its chip; a call of
        // one flat question shows the question, as before.
        "AskUserQuestion" if v.get("questions").is_some() => {
            let chips: Vec<&str> = v
                .get("questions")?
                .as_array()?
                .iter()
                .map(|question| {
                    question
                        .get("header")
                        .or_else(|| question.get("question"))
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                })
                .collect();
            truncate_chars(&chips.join(" · "), 50).to_string()
        }
        "AskUserQuestion" => {
            let q = v.get("question").and_then(Value::as_str)?;
            let short = truncate_chars(q, 50);
            if q.chars().count() > 50 {
                format!("\"{short}…\"")
            } else {
                format!("\"{short}\"")
            }
        }
        "SpawnMultiAgent" => {
            let agents = v.get("agents").and_then(Value::as_array)?;
            format!("{} agents", agents.len())
        }
        _ => return None,
    };
    Some(summary)
}

/// A core tool's call in the permission line: the file's name, the command
/// cut to sixty characters, or the pattern searched. An approval asks
/// about the full path, so two files with the same name stay distinguishable.
fn core_tool_summary(tool: CoreTool, v: &Value, full_file_path: bool) -> Option<String> {
    Some(match tool {
        CoreTool::Read | CoreTool::Edit | CoreTool::MultiEdit | CoreTool::Write => {
            let path = v
                .get("file_path")
                .or_else(|| v.get("path"))
                .and_then(Value::as_str)?;
            let shown = if full_file_path { path } else { path.rsplit('/').next().unwrap_or(path) };
            shown.to_string()
        }
        CoreTool::Bash => {
            let cmd = v.get("command").and_then(Value::as_str)?;
            let short = truncate_chars(cmd.trim(), 60);
            if cmd.trim().chars().count() > 60 {
                format!("{short}…")
            } else {
                short.to_string()
            }
        }
        CoreTool::Grep => {
            let pattern = v.get("pattern").and_then(Value::as_str)?;
            let path = v
                .get("path")
                .and_then(Value::as_str)
                .map(|p| p.rsplit('/').next().unwrap_or(p));
            match path {
                Some(p) => format!("/{pattern}/ in {p}"),
                None => format!("/{pattern}/"),
            }
        }
        CoreTool::Glob => v.get("pattern").and_then(Value::as_str)?.to_string(),
    })
}

fn truncate_chars(input: &str, max_chars: usize) -> &str {
    if input.chars().count() <= max_chars {
        return input;
    }
    let end = input
        .char_indices()
        .nth(max_chars)
        .map_or(input.len(), |(idx, _)| idx);
    &input[..end]
}

pub(crate) fn build_async_permission_request(
    sync_request: &SyncPermissionRequest,
) -> AsyncPermissionRequest {
    AsyncPermissionRequest {
        tool: sync_request.tool_name.clone(),
        input_summary: permission_input_summary(&sync_request.tool_name, &sync_request.input),
        input_hash: format!("{:x}", Sha256::digest(sync_request.input.as_bytes())),
        reasoning: sync_request.reason.clone().unwrap_or_else(|| {
            format!(
                "tool '{}' requires approval to run while mode is {}",
                core_types::tool_names::wire_tool_name(&sync_request.tool_name),
                sync_request.current_mode.as_str()
            )
        }),
        choices: if sync_request.person_only {
            person_only_choices()
        } else {
            default_permission_choices()
        },
        risk_level: risk_from_tool_name(&sync_request.tool_name),
        person_only: sync_request.person_only,
        question: None,
    }
}

#[cfg(test)]
mod permission_metadata_tests {
    use super::build_async_permission_request;
    use crate::permissions::{PermissionMode, PermissionRequest};

    #[test]
    fn permission_metadata_exposes_summary_and_hash_not_full_unknown_payload() {
        let full_input = r#"{"token":"do-not-publish","nested":{"value":42}}"#;
        let request = build_async_permission_request(&PermissionRequest {
            tool_name: "CustomNetworkTool".to_string(),
            input: full_input.to_string(),
            current_mode: PermissionMode::Prompt,
            required_mode: PermissionMode::Allow,
            reason: None,
            deny_reason: None,
            person_only: false,
        });
        assert_eq!(request.input_summary, "Input details hidden");
        assert_eq!(request.input_hash.len(), 64);
        assert!(!request.input_hash.contains("do-not-publish"));

        let bash = build_async_permission_request(&PermissionRequest {
            tool_name: "Bash".to_string(),
            input: r#"{"command":"cargo test -p runtime","description":"ignored"}"#.to_string(),
            current_mode: PermissionMode::Prompt,
            required_mode: PermissionMode::Allow,
            reason: None,
            deny_reason: None,
            person_only: false,
        });
        assert_eq!(bash.input_summary, "cargo test -p runtime");
    }

    #[test]
    fn file_approval_uses_the_path_and_the_call_row_uses_the_name() {
        let input = r#"{"file_path":"notes/check-note.txt","content":"Calendar checked"}"#;
        assert_eq!(
            super::permission_input_summary("Write", input),
            "notes/check-note.txt"
        );
        assert_eq!(super::tool_summary_line("Write", input), "check-note.txt");
    }

    /// t-80732: a `kill_guard` question offers this once or not at all, so an
    /// unattended front-end finds no lasting allow to approve it with.
    #[test]
    fn kill_guard_question_offers_no_lasting_allow() {
        let request = |person_only| PermissionRequest {
            tool_name: "bash".to_string(),
            input: r#"{"command":"kill \"$TARGET\""}"#.to_string(),
            current_mode: PermissionMode::DangerFullAccess,
            required_mode: PermissionMode::DangerFullAccess,
            reason: Some("a person should say yes first".to_string()),
            deny_reason: None,
            person_only,
        };
        let lasting = |person_only| {
            build_async_permission_request(&request(person_only))
                .choices
                .iter()
                .any(|choice| choice.decision == crate::permission::PermissionDecision::Allow)
        };
        assert!(!lasting(true));
        assert!(lasting(false), "an ordinary question keeps its lasting allow");
        assert!(
            build_async_permission_request(&request(true)).person_only,
            "the request says it, so no front-end infers it from the choices"
        );
        assert!(!build_async_permission_request(&request(false)).person_only);
        let offered = build_async_permission_request(&request(true)).choices;
        assert!(
            offered.iter().any(|choice| choice.decision == crate::permission::PermissionDecision::AllowOnce)
                && offered.iter().any(|choice| choice.decision == crate::permission::PermissionDecision::Deny),
            "{offered:?}"
        );
    }
}

#[cfg(test)]
mod refusal_question_tests {
    use super::{
        declined_images_choices, declined_images_prompt, refusal_question, refusal_switch_choices,
        refusal_switch_prompt,
    };

    /// The ladder's questions are not tool permissions (t-17474): the prompt
    /// said "Allow safety-classifier decline" with a risk line, and the window
    /// showed its tool modal, "Run this tool?", with that string as the tool.
    /// A question names no tool, carries no risk line, and says what it is
    /// about by a topic and a short title.
    #[test]
    fn a_refusal_question_names_no_tool_and_carries_its_topic_and_title() {
        let switch = refusal_question(
            refusal_switch_prompt(),
            "claude-sonnet-5-5 → claude-opus-5-5".to_string(),
            "Continue this turn on claude-opus-5-5?".to_string(),
            refusal_switch_choices("claude-sonnet-5-5"),
        );
        assert_eq!(switch.tool, "", "a question puts no tool to the person: {switch:?}");
        assert_eq!(switch.prompt_audit_hint(), None, "and no risk line");
        let asked = switch.question.as_ref().expect("a question says so");
        assert_eq!((asked.topic.as_str(), asked.title.as_str()), ("model_switch", "Switch models?"));

        let images = refusal_question(
            declined_images_prompt(),
            "2 image(s) in the declined request".to_string(),
            "Retry without the 2?".to_string(),
            declined_images_choices(),
        );
        assert_eq!(images.tool, "");
        assert_eq!(images.prompt_audit_hint(), None);
        let asked = images.question.as_ref().expect("the same kind of thing");
        assert_eq!(
            (asked.topic.as_str(), asked.title.as_str()),
            ("declined_images", "Retry without the images?")
        );
    }
}
