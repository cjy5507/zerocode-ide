//! Frontend adapter for one complete Antigravity task. agy owns its
//! conversation, tools, login and model calls. zo displays events and keeps an
//! account-scoped bookmark alongside its own transcript.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

use api::{managed_account, Antigravity, ManagedProvider};
use core_types::paths::{write_private_file, ParentDirPolicy};
use runtime::message_stream::{BlockIdGen, RenderBlock};
use runtime::{
    ContentBlock, ConversationMessage, HookAbortSignal, PermissionMode, TokenUsage, TurnSummary,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::Sender;
use zerocode_core::agy_wire::{
    self, agy_event_body, agy_step_text_delta, agy_user_message_payload, Access, AGENT,
    AGY_STREAM_CAP_BYTES, AGY_STREAM_WIRE_ROAD,
};
use zerocode_core::provider_session::{
    is_usable_session_id, resume_argv, ProviderSession, SessionKey,
};
use zerocode_core::{orchestration, process_tree};

use super::{PlainSession, ReplayCut, TurnAborted, DEFAULT_EFFORT};
use crate::session::stream::wait_for_abort;

const BOOKMARK: &str = "antigravity.json";

#[derive(Serialize, Deserialize)]
struct Bookmark {
    session: String,
    account: String,
    cut: ReplayCut,
    native: ProviderSession,
}

impl Bookmark {
    fn path(session: &PlainSession) -> PathBuf {
        session.handle.path.with_extension(BOOKMARK)
    }

    fn resume(session: &PlainSession, account: Option<&str>) -> Option<Vec<String>> {
        let account = account?;
        let bytes = std::fs::read(Self::path(session)).ok()?;
        let saved: Self = serde_json::from_slice(&bytes).ok()?;
        if saved.account != account
            || saved.session != session.handle.id
            || saved.cut != session.replay_cut()?
        {
            return None;
        }
        let args = resume_argv(AGENT, &saved.native)?;
        Some(args.into_iter().skip(1).collect())
    }

    fn save(
        session: &PlainSession,
        account: Option<String>,
        conversation: Option<String>,
    ) -> std::io::Result<()> {
        let (Some(account), Some(id), Some(cut)) = (account, conversation, session.replay_cut())
        else {
            return Ok(());
        };
        if account_id().as_deref() != Some(account.as_str())
            || managed_account::reload_pending(ManagedProvider::Google)
        {
            return Ok(());
        }
        let bookmark = Self {
            session: session.handle.id.clone(),
            account,
            cut,
            native: ProviderSession {
                key: SessionKey::ConversationId,
                id,
                transcript_path: None,
            },
        };
        write_private_file(
            &Self::path(session),
            &serde_json::to_vec(&bookmark)?,
            &ParentDirPolicy::LeaveParent,
        )
    }
}

fn account_id() -> Option<String> {
    managed_account::antigravity_account().map(|account| account.id)
}

impl PlainSession {
    pub(super) async fn run_antigravity_turn(
        &mut self,
        cli: Antigravity,
        input: &str,
        images: &[(String, String)],
        blocks: Sender<RenderBlock>,
        stop: &HookAbortSignal,
        cancelled: &AtomicBool,
    ) -> Result<TurnSummary, TurnAborted> {
        if !images.is_empty() {
            return Err(TurnAborted::Failed("Antigravity CLI stream input accepts text only. Use the Gemini API for image input.".into()));
        }
        if self.launch_allowed_tools.is_some() {
            return Err(TurnAborted::Failed("Antigravity owns its tools and cannot enforce --allowed-tools. Use the Gemini API for zo tools.".into()));
        }
        let switched = managed_account::take_reload_pending(ManagedProvider::Google);
        let account = account_id();
        let resume = if switched {
            None
        } else {
            Bookmark::resume(self, account.as_deref())
        };
        let origin = self.begin_task_continuity(input, &blocks).await;
        self.runtime.set_hook_abort_signal(stop.clone());
        self.install_turn_stop(stop);
        self.arm_turn_limits();
        let from = self.runtime.session().first_message_index().saturating_add(
            u32::try_from(self.runtime.session().messages.len()).unwrap_or(u32::MAX),
        );
        self.begin_workspace_checkpoint();
        let result = self
            .native_answer(cli, input, &blocks, stop, cancelled, resume, account)
            .await;
        self.finish_workspace_checkpoint(from);
        self.end_task_continuity(origin, matches!(result, Err(TurnAborted::UserCancelled)));
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn native_answer(
        &mut self,
        cli: Antigravity,
        input: &str,
        blocks: &Sender<RenderBlock>,
        stop: &HookAbortSignal,
        cancelled: &AtomicBool,
        resume: Option<Vec<String>>,
        account: Option<String>,
    ) -> Result<TurnSummary, TurnAborted> {
        let fail = |error: String| TurnAborted::Failed(error);
        if stop.is_aborted() || cancelled.load(Ordering::SeqCst) {
            return Err(TurnAborted::UserCancelled);
        }
        let attendance = if self.headless || self.runtime.is_autonomous_surface() {
            runtime::Attendance::Unattended
        } else {
            runtime::Attendance::Attended
        };
        let (deadline, _, _) = runtime::env_turn_budgets(attendance);
        let effort = self
            .effort
            .unwrap_or(DEFAULT_EFFORT)
            .level()
            .unwrap_or(api::EffortLevel::Low);
        let task = NativeTask {
            cwd: &self.cwd,
            model: &self.model,
            effort,
            permission: self.permission_mode,
            roots: &self.invocation.additional_roots,
            resume,
            account: account.as_deref(),
        };
        self.runtime
            .session_mut()
            .push_user_text(input)
            .map_err(|e| fail(e.to_string()))?;
        self.persist().map_err(|e| fail(e.to_string()))?;
        let expired = async {
            match deadline {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        let reply = tokio::select! {
            biased;
            () = wait_for_abort(stop) => return Err(if cancelled.load(Ordering::SeqCst) {
                TurnAborted::UserCancelled
            } else {
                fail("Antigravity turn interrupted".into())
            }),
            () = blocks.closed() => return Err(fail("Antigravity output closed".into())),
            () = expired => return Err(fail("Antigravity turn exceeded its time budget".into())),
            answer = task.run(cli, input, blocks) => answer.map_err(fail)?,
        };
        let message = ConversationMessage::assistant_with_usage(
            vec![ContentBlock::Text { text: reply.text }],
            Some(reply.usage),
        )
        .with_model(Some(reply.model));
        self.runtime
            .record_native_reply(message.clone())
            .map_err(|e| fail(e.to_string()))?;
        let summary = TurnSummary::host_reply(message, self.runtime.usage().cumulative_usage());
        let answer = self.finish_answer(summary)?;
        Bookmark::save(self, account, reply.conversation).map_err(|e| fail(e.to_string()))?;
        Ok(answer)
    }
}

struct NativeTask<'a> {
    cwd: &'a Path,
    model: &'a str,
    effort: api::EffortLevel,
    permission: PermissionMode,
    roots: &'a [PathBuf],
    resume: Option<Vec<String>>,
    account: Option<&'a str>,
}

impl NativeTask<'_> {
    async fn run(
        &self,
        cli: Antigravity,
        input: &str,
        blocks: &Sender<RenderBlock>,
    ) -> Result<Reply, String> {
        let probe = cli.clone();
        let rows = tokio::task::spawn_blocking(move || {
            runtime::model_discovery::antigravity_cli_rows(&probe)
        })
        .await
        .map_err(|e| e.to_string())??;
        let canonical = api::resolve_model_alias(self.model);
        let selected = rows.iter().find(|row| row.id.eq_ignore_ascii_case(&canonical))
            .and_then(|row| row.wire.as_ref())
            .and_then(|wire| api::resolve_discovered_wire(wire, self.effort))
            .ok_or_else(|| format!("{} is unavailable to the selected Antigravity account. Check {} and choose a listed model.", self.model, Antigravity::model_source()))?;
        let access = match self.permission {
            PermissionMode::ReadOnly | PermissionMode::Prompt | PermissionMode::Allow => {
                Access::ReadOnly
            }
            PermissionMode::WorkspaceWrite => Access::WorkspaceWrite,
            PermissionMode::DangerFullAccess => Access::Native,
        };
        let mut command = cli.command();
        command
            .current_dir(self.cwd)
            .args(AGY_STREAM_WIRE_ROAD.args)
            .args(agy_wire::turn_args(access))
            .args(orchestration::model_words(AGENT.slug(), &selected)?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for root in self.roots {
            command.arg("--add-dir").arg(root);
        }
        if let Some(resume) = &self.resume {
            command.args(resume);
        }
        process_tree::lead_own_tree(&mut command);
        if self.account != account_id().as_deref()
            || managed_account::reload_pending(ManagedProvider::Google)
        {
            return Err(
                "The Antigravity account changed before the turn started. Send the message again."
                    .into(),
            );
        }
        let mut child = NativeProcess(
            tokio::process::Command::from(command)
                .kill_on_drop(true)
                .spawn()
                .map_err(|error| format!("Antigravity could not start: {error}"))?,
        );
        child.run(input, selected, blocks).await
    }
}

struct NativeProcess(tokio::process::Child);

impl Drop for NativeProcess {
    fn drop(&mut self) {
        if let Some(pid) = self.0.id() {
            process_tree::start_ending_tree(pid);
        }
    }
}

impl NativeProcess {
    async fn run(
        &mut self,
        input: &str,
        model: String,
        blocks: &Sender<RenderBlock>,
    ) -> Result<Reply, String> {
        let mut stdin = self.0.stdin.take().ok_or("Antigravity stdin unavailable")?;
        let stdout = self
            .0
            .stdout
            .take()
            .ok_or("Antigravity stdout unavailable")?;
        let stderr = self
            .0
            .stderr
            .take()
            .ok_or("Antigravity stderr unavailable")?;
        let write_prompt = async move {
            let mut event =
                serde_json::to_vec(&agy_user_message_payload(input)).map_err(|e| e.to_string())?;
            event.push(b'\n');
            stdin.write_all(&event).await.map_err(|e| e.to_string())?;
            drop(stdin);
            Ok::<_, String>(())
        };
        let diagnostic = async move {
            let mut bytes = Vec::new();
            stderr
                .take(AGY_STREAM_CAP_BYTES as u64)
                .read_to_end(&mut bytes)
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(bytes)
        };
        let (sent, result, errors) =
            tokio::join!(write_prompt, read_stream(stdout, blocks), diagnostic);
        let status = self.0.wait().await.map_err(|e| e.to_string())?;
        if !status.success() || sent.is_err() {
            // Sign-in errors may precede the first stream frame. Use only
            // classified diagnostics and never echo untrusted CLI output.
            let errors = errors?;
            let detail = String::from_utf8_lossy(&errors);
            let failure = agy_wire::Failure::classify(&detail);
            if failure == agy_wire::Failure::Unavailable {
                result?;
            }
            return Err(Antigravity::failure_message(failure));
        }
        Ok(Reply { model, ..result? })
    }
}

#[derive(Default)]
struct Reply {
    text: String,
    model: String,
    conversation: Option<String>,
    usage: TokenUsage,
}

impl Reply {
    /// agy can put the answer entirely in deltas, entirely in the result,
    /// or both. Only append what the terminal has not already displayed.
    fn finish(&mut self, body: &Value) -> Result<String, String> {
        let result = agy_wire::TurnResult::read(body);
        if result.failed()
            || !result
                .status
                .is_some_and(|s| s.eq_ignore_ascii_case("success"))
        {
            return Err(Antigravity::failure(&body.to_string()));
        }
        let count = |n: Option<u64>| u32::try_from(n.unwrap_or_default()).unwrap_or(u32::MAX);
        let cached = count(result.cached_tokens);
        self.usage = TokenUsage {
            input_tokens: count(result.input_tokens).saturating_sub(cached),
            output_tokens: count(result.output_tokens),
            cache_read_input_tokens: cached,
            ..TokenUsage::default()
        };
        let Some(response) = result.response else {
            return Ok(String::new());
        };
        let unseen = if let Some(rest) = response.strip_prefix(&self.text) {
            rest.to_owned()
        } else if self.text.trim_end().ends_with(response.trim_end()) {
            String::new()
        } else {
            format!("\n{response}")
        };
        response.clone_into(&mut self.text);
        Ok(unseen)
    }
}

async fn read_stream(
    output: impl tokio::io::AsyncRead + Unpin,
    blocks: &Sender<RenderBlock>,
) -> Result<Reply, String> {
    let mut reader = BufReader::new(output);
    let mut line = Vec::new();
    let mut reply = Reply::default();
    let id = BlockIdGen::default().next();
    let mut finished = false;
    loop {
        line.clear();
        let count = (&mut reader)
            .take(AGY_STREAM_CAP_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        if count > AGY_STREAM_CAP_BYTES {
            return Err("Antigravity event exceeded the size limit".into());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let event: Value =
            serde_json::from_slice(&line).map_err(|_| "Malformed Antigravity stream event")?;
        let name = event["event"]
            .as_str()
            .ok_or("Missing Antigravity event type")?;
        let body = agy_event_body(&event, name);
        if finished {
            return Err("Unexpected event after the Antigravity result".into());
        }
        if let Some(value) = body["conversation_id"]
            .as_str()
            .or_else(|| event["conversation_id"].as_str())
        {
            if !is_usable_session_id(value)
                || reply
                    .conversation
                    .as_deref()
                    .is_some_and(|before| value != before)
            {
                return Err("Invalid Antigravity conversation id".into());
            }
            reply.conversation = Some(value.to_string());
        }
        let text = match name {
            "step_update" => {
                let step = body["step_type"].as_str().unwrap_or_default();
                if agy_wire::agy_step_is_tool(step, agy_wire::agy_step_tool_name(body))
                    || step == "user_input"
                {
                    continue;
                }
                let Some(delta) = agy_step_text_delta(body) else {
                    continue;
                };
                if delta.len() > AGY_STREAM_CAP_BYTES.saturating_sub(reply.text.len()) {
                    return Err("Antigravity reply exceeded the size limit".into());
                }
                reply.text.push_str(delta);
                delta.to_owned()
            }
            "result" => {
                finished = true;
                reply.finish(body)?
            }
            "error" => return Err(Antigravity::failure(&body.to_string())),
            _ => continue,
        };
        blocks
            .send(RenderBlock::TextDelta {
                id,
                text,
                done: finished,
            })
            .await
            .map_err(|_| "Antigravity output closed")?;
    }
    if !finished || reply.text.trim().is_empty() {
        return Err("Antigravity exited without a complete answer".into());
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_final_answer_never_repeats_a_streamed_suffix() {
        let mut reply = Reply::default();
        for (live, full, suffix) in [
            ("", "hello", "hello"),
            ("he", "hello", "llo"),
            ("hello", "hello", ""),
            ("Plan.\nhello\n", "hello", ""),
            ("Plan.", "Answer.", "\nAnswer."),
        ] {
            live.clone_into(&mut reply.text);
            let turn = json!({"status":"SUCCESS","response": full,"usage":{"input_tokens":12,"cache_read_tokens":3,"output_tokens":5}});
            assert_eq!(reply.finish(&turn).unwrap(), suffix);
            assert_eq!(reply.text, full);
            assert_eq!(reply.usage.input_tokens, 9);
            assert_eq!(reply.usage.cache_read_input_tokens, 3);
        }
    }

    #[tokio::test]
    async fn tool_and_user_steps_are_not_assistant_responses() {
        let bytes = [
            json!({"event":"step_update","step_update":{"step_type":"user_input","text_delta":"prompt"}}),
            json!({"event":"step_update","step_update":{"step_type":"run_command","text_delta":"private-output"}}),
            json!({"event":"result","result":{"status":"SUCCESS","response":"reply"}}),
        ].map(|event| event.to_string()).join("\n");
        let (sender, mut receiver) = tokio::sync::mpsc::channel(4);
        let reply = read_stream(bytes.as_bytes(), &sender).await.unwrap();
        assert_eq!(reply.text, "reply");
        assert!(
            matches!(receiver.try_recv(),Ok(RenderBlock::TextDelta { text,done:true,..}) if text=="reply")
        );
        assert!(receiver.try_recv().is_err());
    }
}
