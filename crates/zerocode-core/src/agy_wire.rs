//! Antigravity's public headless interface, shared by the window and zo.
//! A user event contains one complete task. Only agy interprets tool steps.

use crate::process_tree::Ran;
use crate::{AgentKind, process_tree};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub const AGENT: AgentKind = AgentKind::Antigravity;
const MODEL_PROBE_LIMIT: Duration = Duration::from_secs(20);
const MODELS: &str = "models";

pub const AGY_STREAM_CAP_BYTES: usize = 512 * 1024;

pub const PROBE_AUTO_UPDATE_ENV: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// Verified bidirectional stream-json wire road for Antigravity CLI when the
/// installed binary supports `--input-format stream-json`.
pub const AGY_STREAM_WIRE_ROAD: crate::agent::WireRoad = crate::agent::WireRoad {
    protocol: "agy-stream",
    args: &[
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
    ],
    resume: None,
};

pub fn agy_event_body<'a>(message: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
    message.get(key).unwrap_or(message)
}

pub fn agy_step_tool_name(body: &serde_json::Value) -> &str {
    body.get("tool_name")
        .or_else(|| body.pointer("/tool_info/tool_name"))
        .or_else(|| body.pointer("/tool_info/name"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

pub fn agy_step_is_tool(step_type: &str, tool_name: &str) -> bool {
    !tool_name.is_empty()
        || (!step_type.is_empty()
            && !matches!(
                step_type,
                "user_input" | "agent_response" | "text" | "assistant" | "response"
            ))
}

pub fn agy_step_text_delta(body: &serde_json::Value) -> Option<&str> {
    body.get("text_delta")
        .or_else(|| body.get("delta"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
}

pub fn agy_user_message_payload(content: &str) -> serde_json::Value {
    serde_json::json!({
        "event": "user",
        "message": { "role": "user", "content": content }
    })
}

/// Fields common to the nested and flat result envelopes emitted by agy.
/// Keep missing counts distinct from a measured zero.
pub struct TurnResult<'a> {
    pub status: Option<&'a str>,
    pub finished_reason: Option<&'a str>,
    pub response: Option<&'a str>,
    pub error: Option<&'a str>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
}

impl<'a> TurnResult<'a> {
    #[must_use]
    pub fn read(body: &'a serde_json::Value) -> Self {
        let field = |key: &str| body[key].as_str().filter(|s| !s.trim().is_empty());
        let usage = &body["usage"];
        Self {
            status: field("status"),
            finished_reason: field("finished_reason"),
            response: field("response"),
            error: field("error"),
            input_tokens: usage["input_tokens"].as_u64(),
            output_tokens: usage["output_tokens"].as_u64(),
            cached_tokens: usage["cache_read_tokens"]
                .as_u64()
                .or_else(|| usage["cached_tokens"].as_u64()),
        }
    }

    #[must_use]
    pub fn failed(&self) -> bool {
        self.finished_reason == Some("print_timeout")
            || self.error.is_some()
            || self.status.is_some_and(|s| {
                s.eq_ignore_ascii_case("error") || s.eq_ignore_ascii_case("failed")
            })
    }
}

/// The host's own agent. Never resolve a relative PATH entry against an
/// untrusted project when looking up a login-bearing executable.
pub fn resolve_binary(
    path: Option<&std::ffi::OsStr>,
    home: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let mut entries: Vec<_> = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .collect();
    if let Some(home) = home.filter(|home| home.is_absolute()) {
        entries.push(home.join(".local").join("bin"));
    }
    let search = std::env::join_paths(entries).ok()?;
    crate::agent::resolve_on_path(Some(&search), AGENT.command())
}

/// All subscription operations are mediated by the installed CLI. Inherited
/// keys or ADC overrides must not redirect a selected account to a billed API.
pub fn use_native_login(command: &mut Command) {
    command.env(PROBE_AUTO_UPDATE_ENV.0, PROBE_AUTO_UPDATE_ENV.1);
    for key in [
        "GOOGLE_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "GOOGLE_CLOUD_PROJECT",
        "GOOGLE_CLOUD_LOCATION",
        "GOOGLE_ACCESS_TOKEN",
    ] {
        command.env_remove(key);
    }
}

#[derive(Clone, Copy)]
pub enum Access {
    ReadOnly,
    WorkspaceWrite,
    Native,
}

/// A fresh embedded server uses the current slot. These settings apply to
/// this process only and never grant blanket tool approval.
#[must_use]
pub fn turn_args(access: Access) -> Vec<String> {
    use serde_json::json;
    let mut settings = json!({"allowNonWorkspaceAccess":false,"toolPermission":"request-review"});
    match access {
        Access::ReadOnly => {
            settings["agentMode"] = json!("");
            settings["permissions"] = json!({"deny":[
                "write_file(*)","command(*)","unsandboxed(*)","execute_url(*)","mcp(*)"
            ]});
        }
        Access::WorkspaceWrite => settings["agentMode"] = json!("accept-edits"),
        Access::Native => {}
    }
    vec![
        "--no-server".into(),
        "--sandbox".into(),
        "--disable-slash-commands".into(),
        "--settings".into(),
        settings.to_string(),
    ]
}

#[must_use]
pub fn model_source() -> String {
    format!("{} {MODELS}", AGENT.command())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Restricted,
    SignIn,
    TimedOut,
    Unavailable,
}

impl Failure {
    /// Never expose CLI diagnostics: those may include sign-in URLs or prompts.
    #[must_use]
    pub fn classify(detail: &str) -> Self {
        let lower = detail.to_ascii_lowercase();
        if lower.contains("tos_violation") || lower.contains("disabled in this account") {
            Self::Restricted
        } else if lower.contains("authentication")
            || lower.contains("sign in")
            || lower.contains("login")
        {
            Self::SignIn
        } else if lower.contains("timeout") || lower.contains("timed out") {
            Self::TimedOut
        } else {
            Self::Unavailable
        }
    }
}

/// Native discovery for a full agent turn or the model picker.
/// Only id and display name are shared. Effort folding belongs to zo's catalog.
pub fn list_models(binary: &Path) -> Result<Vec<(String, String)>, Failure> {
    let mut command = Command::new(binary);
    use_native_login(&mut command);
    process_tree::as_a_question(&mut command)
        .arg(MODELS)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match process_tree::run_bounded(&mut command, MODEL_PROBE_LIMIT) {
        Ran::Ended {
            code: Some(0),
            stdout: Some(text),
            ..
        } => parse_models(&text),
        Ran::TimedOut => Err(Failure::TimedOut),
        Ran::Ended { stderr, stdout, .. } => Err(Failure::classify(&format!(
            "{} {}",
            stderr.unwrap_or_default(),
            stdout.unwrap_or_default()
        ))),
        Ran::NotStarted(_) => Err(Failure::Unavailable),
    }
}

fn parse_models(text: &str) -> Result<Vec<(String, String)>, Failure> {
    let models: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let (id, name) = line.split_once('\t')?;
            let (id, name) = (id.trim(), name.trim());
            (!name.is_empty()
                && !id.is_empty()
                && !id.starts_with('-')
                && !id.chars().any(|c| c.is_whitespace() || c.is_control()))
            .then(|| (id.to_owned(), name.to_owned()))
        })
        .collect();
    if models.is_empty() {
        return Err(Failure::classify(text));
    }
    Ok(models)
}
