//! The wire projection of render blocks: [`SerializableRenderBlock`] is
//! the JSON frame the IDE event channel (`ide::events`) streams for each
//! `runtime::RenderBlock`.

mod text;

/// Decode a wire permission-decision tag (`allow_once` / … / `deny_always`)
/// into a render-block [`runtime::message_stream::PermissionDecision`], for the
/// event channel's `permission.respond` handler.
pub use serializable::permission_decision_from_tag;
/// The wire projection of a render frame — the exact JSON the event channel
/// streams over the socket.
pub use serializable::SerializableRenderBlock;

/// Serializable projection of a [`runtime::message_stream::RenderBlock`] for
/// the wire.
///
/// Kept in the sinks module (not in `runtime::message_stream::types`)
/// so runtime does not gain a serde contract it does not own. The shape
/// mirrors the Claude Code `stream-json` contract: one object per line
/// with a `type` tag and variant-specific fields.
pub(crate) mod serializable {
    use runtime::message_stream::{
        AgentResultStatus, PermissionDecision, ProjectedRenderBlock, RenderBlock, SystemLevel,
        ToolCallStatus, project_render_block,
    };
    use serde::Serialize;

    /// Owned, serializable snapshot of a [`RenderBlock`].
    ///
    /// The projection is intentionally lossy (a *presentation* form for the
    /// window, not a clone).
    #[derive(Debug, Serialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum SerializableRenderBlock {
        /// Assistant text delta.
        TextDelta {
            /// Stable block id.
            id: u64,
            /// Text chunk.
            text: String,
            /// Whether the block has finished streaming.
            done: bool,
        },
        /// Assistant reasoning / chain-of-thought delta.
        Reasoning {
            /// Stable block id.
            id: u64,
            /// Reasoning chunk.
            text: String,
            /// Optional opaque signature.
            signature: Option<String>,
            /// Whether the block has finished streaming.
            done: bool,
        },
        /// Tool call lifecycle event.
        ToolCall {
            /// Stable block id.
            id: u64,
            /// Provider-neutral tool call id.
            tool_call_id: String,
            /// Canonical tool name.
            name: String,
            /// One-line summary of the tool input.
            summary: String,
            /// Lifecycle status tag (`pending`/`running`/`ok`/`errored`/`cancelled`).
            status: String,
        },
        /// Tool result event.
        ToolResult {
            /// Stable block id.
            id: u64,
            /// Provider-neutral tool call id.
            tool_call_id: String,
            /// Whether the tool returned an error.
            is_error: bool,
            /// Best-effort textual preview of the result body.
            content: String,
        },
        /// System notice (banner, divider, error).
        System {
            /// Stable block id.
            id: u64,
            /// Severity tag (`info`, `success`, `warn`, `error`,
            /// `housekeeping`, or `user` for a folded user message).
            level: String,
            /// Display text.
            text: String,
        },
        /// A `PushNotification` the surface delivered — the frame the window
        /// turns into an OS notification (t-2943).
        Notify {
            /// Stable block id.
            id: u64,
            /// Which zo is calling.
            title: String,
            /// The one-line body.
            body: String,
            /// Severity tag (`info` today).
            level: String,
            /// The road word: `window` or `terminal` (a skip is never sent).
            road: String,
        },
        /// Finished background sub-agent result — a first-class wire frame so a
        /// window can draw the same collapsible agent-result card as the local
        /// TUI, instead of a raw system wall.
        AgentResult {
            /// Stable block id.
            id: u64,
            /// Sub-agent display label.
            label: String,
            /// Completion status tag (`completed` | `failed`).
            status: String,
            /// What the run cost (`12 tool uses · 45.3k tokens · 1m 20s`).
            /// Absent on a run nothing was measured for.
            #[serde(skip_serializing_if = "Option::is_none")]
            summary: Option<String>,
            /// The agent's raw result markdown (shown when expanded).
            body: String,
        },
        /// Inline image attachment.
        Image {
            /// Stable block id.
            id: u64,
            /// MIME type, e.g. `"image/png"`.
            media_type: String,
            /// Byte length of the raw image data.
            byte_len: usize,
        },
        /// Permission prompt marker.
        ///
        /// Carries enough to drive a **live** modal in a window: `prompt_id`
        /// routes the window's `permission.respond` back to the responder, and
        /// `choices` lets the modal render the same options a local prompt
        /// would. The live oneshot responder itself never crosses the wire.
        PermissionPrompt {
            /// Stable block id (the modal's display id).
            id: u64,
            /// The id the window echoes in `permission.respond` so the channel
            /// resolves the right in-flight prompt.
            prompt_id: u64,
            /// Canonical tool name the prompt gates.
            tool_name: String,
            /// Display-safe file path. Absent when the prompt names none.
            #[serde(skip_serializing_if = "Option::is_none")]
            file_target: Option<String>,
            /// Human-readable justification.
            reasoning: String,
            /// Short audit line explaining risk and explicit unblock action.
            audit_hint: Option<String>,
            /// The call's risk level — `low`, `medium` or `high` — which the
            /// card states in words. Only with a tool prompt.
            #[serde(skip_serializing_if = "Option::is_none")]
            risk_level: Option<String>,
            /// Selectable options in display order.
            choices: Vec<SerializablePermissionChoice>,
            /// `true` when only a person may answer the prompt, and only for
            /// this call — a kill a person should allow, a schedule a person
            /// should approve. A window reads the key and does not infer it
            /// from the choices: a lasting allow can be missing for another
            /// reason. Written only when true, so every other prompt — and
            /// every frame older than the key — reads as false.
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            person_only: bool,
            /// What kind of prompt this is: `question` for a
            /// choice zo puts to the person itself (the refusal ladder's
            /// "switch models?"); absent for a tool call awaiting approval —
            /// which is what every frame older than the field is. A question
            /// has an empty `tool_name` and no `audit_hint`, and is answered
            /// the same way, by `permission.respond` (t-17474).
            #[serde(skip_serializing_if = "Option::is_none")]
            kind: Option<String>,
            /// What a question is about, as a stable word (`model_switch`,
            /// `declined_images`) — the key a window picks its own words by.
            /// Only with a question.
            #[serde(skip_serializing_if = "Option::is_none")]
            topic: Option<String>,
            /// A question's short English title — the pane shows it, and a
            /// window shows it for a topic it has no words for. Only with a
            /// question.
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<String>,
        },
        /// Blocking user question prompt.
        UserQuestionPrompt {
            /// Stable block id.
            id: u64,
            /// Human-readable question.
            question: String,
            /// Fixed choice labels, empty for free-form prompts.
            options: Vec<String>,
            /// Whether several options may be checked at once.
            multi_select: bool,
        },
        /// Real mid-turn usage snapshot — accurate token/cost telemetry for
        /// machine consumers (the live-ledger HUD counterpart).
        Usage {
            /// Absolute estimated context tokens after the latest response.
            ctx_tokens: u64,
            /// Session-cumulative input tokens.
            input_tokens: u32,
            /// Session-cumulative output tokens.
            output_tokens: u32,
            /// Session-cumulative cache-read input tokens.
            cache_read_tokens: u32,
            /// Session-cumulative cache-creation input tokens.
            cache_creation_tokens: u32,
            /// The size of the model's context window, in tokens: the number
            /// the channel's `session_status` names, so the IDE channel fills
            /// it in from its status card (`EventsChannel::publish`). A block
            /// alone knows no model and leaves the key out.
            #[serde(skip_serializing_if = "Option::is_none")]
            context_window: Option<u64>,
        },
        /// Unified 5h/7d rate-limit utilization (subscription / OAuth only).
        RateLimit {
            /// 5-hour rolling window utilization, `0.0..=1.0`, if present.
            five_hour_utilization: Option<f64>,
            /// 7-day rolling window utilization, `0.0..=1.0`, if present.
            seven_day_utilization: Option<f64>,
        },
        /// Where the model request stands: `request_sent` (nothing back yet)
        /// or `retrying` (a retryable failure, next attempt after `delay_secs`).
        StreamPhase {
            /// `request_sent` | `retrying`.
            phase: String,
            /// 1-based attempt number.
            attempt: u32,
            /// Seconds until the next attempt; only with `retrying`.
            delay_secs: Option<u64>,
        },
        /// Which model the request goes out on and why (`session`,
        /// `refusal_fallback`, `quota_fallback`, …): the footer's model field.
        WireModel {
            /// The model id on the wire.
            model: String,
            /// The reason tag (`WireModelSource::as_tag`).
            source: String,
        },
    }

    /// One selectable option on a [`SerializableRenderBlock::PermissionPrompt`].
    /// The mirror of [`runtime::message_stream::PermissionChoice`] with the
    /// decision lowered to a wire tag.
    #[derive(Debug, Clone, Serialize)]
    pub struct SerializablePermissionChoice {
        /// Single keyboard key (as a one-char string for JSON friendliness).
        pub key: String,
        /// Human-readable label.
        pub label: String,
        /// Decision tag: `allow_once` | `allow_always` | `deny` | `deny_always`.
        pub decision: String,
    }

    /// The `kind` a prompt frame carries when it is a question zo puts to the
    /// person itself and not a tool call awaiting approval (t-17474).
    pub const PROMPT_KIND_QUESTION: &str = "question";

    /// Lower a render-block [`PermissionDecision`] to its wire tag.
    fn permission_decision_tag(decision: PermissionDecision) -> &'static str {
        match decision {
            PermissionDecision::AllowOnce => "allow_once",
            PermissionDecision::AllowAlways => "allow_always",
            PermissionDecision::Deny => "deny",
            PermissionDecision::DenyAlways => "deny_always",
        }
    }

    /// Inverse of `permission_decision_tag`. Unknown tags fall back to the
    /// safe `Deny`, so a malformed wire decision never silently allows.
    ///
    /// Re-exported at [`crate::sinks`] so the event channel decodes a window's
    /// `permission.respond` tag with the words the wire frame is built from.
    #[must_use]
    pub fn permission_decision_from_tag(tag: &str) -> PermissionDecision {
        match tag {
            "allow_once" => PermissionDecision::AllowOnce,
            "allow_always" => PermissionDecision::AllowAlways,
            "deny_always" => PermissionDecision::DenyAlways,
            _ => PermissionDecision::Deny,
        }
    }

    impl SerializableRenderBlock {
        /// Project a borrowed [`RenderBlock`] into an owned serializable
        /// form.
        // A flat 1:1 exhaustive match over every variant; splitting it would
        // scatter the projection across helpers and hurt readability.
        #[allow(clippy::too_many_lines)] // flat RenderBlock to serializable mapping, one arm per block
        #[must_use]
        pub fn from_block(block: &RenderBlock) -> Self {
            match project_render_block(block) {
                ProjectedRenderBlock::TextDelta {
                    id,
                    text,
                    done,
                } => {
                    return Self::TextDelta {
                        id,
                        text: text.to_string(),
                        done,
                    };
                }
                ProjectedRenderBlock::ToolCall {
                    id,
                    tool_call_id,
                    name,
                    summary,
                    status,
                } => {
                    return Self::ToolCall {
                        id,
                        tool_call_id: tool_call_id.to_string(),
                        name: name.to_string(),
                        summary: summary.to_string(),
                        status: status_tag(status).to_string(),
                    };
                }
                ProjectedRenderBlock::ToolResult {
                    id,
                    tool_call_id,
                    is_error,
                    body,
                } => {
                    return Self::ToolResult {
                        id,
                        tool_call_id: tool_call_id.to_string(),
                        is_error,
                        content: super::text::tool_result_preview(body),
                    };
                }
                ProjectedRenderBlock::Other => {}
            }

            match block {
                RenderBlock::TextDelta { .. }
                | RenderBlock::ToolCall { .. }
                | RenderBlock::ToolResult { .. } => {
                    unreachable!("projected render block must return above")
                }
                RenderBlock::Reasoning {
                    id,
                    text,
                    signature,
                    done,
                } => Self::Reasoning {
                    id: id.0,
                    text: text.clone(),
                    signature: signature.clone(),
                    done: *done,
                },
                RenderBlock::Image {
                    id,
                    data,
                    media_type,
                } => Self::Image {
                    id: id.0,
                    media_type: media_type.clone(),
                    byte_len: data.len(),
                },
                RenderBlock::UserMessage { id, text } => Self::System {
                    id: id.0,
                    level: "user".to_string(),
                    text: text.clone(),
                },
                // A `send_to_user` push has no live payload, so — like `Card`
                // and folded user messages — it projects to a `System` notice on
                // the wire; a window sees the verbatim text.
                RenderBlock::UserNotice { id, message } => Self::System {
                    id: id.0,
                    level: "info".to_string(),
                    text: message.clone(),
                },
                RenderBlock::AgentResult {
                    id,
                    label,
                    status,
                    summary,
                    body,
                } => Self::AgentResult {
                    id: id.0,
                    label: label.clone(),
                    status: agent_status_tag(*status).to_string(),
                    summary: summary.clone(),
                    body: body.clone(),
                },
                RenderBlock::System { id, level, text } => Self::System {
                    id: id.0,
                    level: level_tag(*level).to_string(),
                    text: text.clone(),
                },
                RenderBlock::Notification {
                    id,
                    title,
                    body,
                    level,
                    road,
                } => Self::Notify {
                    id: id.0,
                    title: title.clone(),
                    body: body.clone(),
                    level: level_tag(*level).to_string(),
                    road: road.as_str().to_string(),
                },
                RenderBlock::PermissionPrompt(prompt) => Self::PermissionPrompt {
                    id: prompt.id.0,
                    // The socket prompter encodes the routing id in the block
                    // id, so the two coincide; carry it explicitly for clarity
                    // and forward compatibility.
                    prompt_id: prompt.id.0,
                    file_target: prompt.file_target.clone(),
                    tool_name: prompt.tool_name.clone(),
                    reasoning: prompt.reasoning.clone(),
                    audit_hint: prompt.audit_hint.clone(),
                    risk_level: prompt.risk_level.map(|level| level.as_str().to_string()),
                    choices: prompt
                        .choices
                        .iter()
                        .map(|c| SerializablePermissionChoice {
                            key: c.key.to_string(),
                            label: c.label.clone(),
                            decision: permission_decision_tag(c.decision).to_string(),
                        })
                        .collect(),
                    person_only: prompt.person_only,
                    kind: prompt.question.as_ref().map(|_| PROMPT_KIND_QUESTION.to_string()),
                    topic: prompt.question.as_ref().map(|question| question.topic.clone()),
                    title: prompt.question.as_ref().map(|question| question.title.clone()),
                },
                RenderBlock::UserQuestionPrompt(prompt) => Self::UserQuestionPrompt {
                    id: prompt.id.0,
                    question: prompt.question.clone(),
                    // Labels only: descriptions/header are modal presentation
                    // sugar; the durable record is the question + choices.
                    options: prompt.options.iter().map(|opt| opt.label.clone()).collect(),
                    multi_select: prompt.multi_select,
                },
                RenderBlock::Card { id, card } => Self::System {
                    id: id.0,
                    level: "info".to_string(),
                    text: card.plain_text(),
                },
                // Live-spinner-only heartbeat: the wire has no spinner, so
                // surface it as a plain info row (id 0 = ledger block, same
                // convention the layout uses for Usage).
                RenderBlock::CompactionProgress { streamed_chars } => Self::System {
                    id: 0,
                    level: "info".to_string(),
                    text: format!("Compacting conversation… {streamed_chars} chars streamed"),
                },
                RenderBlock::Usage {
                    ctx_tokens,
                    cumulative,
                    // Machine telemetry stays session-cumulative; the live ctx
                    // breakdown (`current`) is a TUI-only presentation concern.
                    current: _,
                } => Self::Usage {
                    ctx_tokens: *ctx_tokens,
                    input_tokens: cumulative.input_tokens,
                    output_tokens: cumulative.output_tokens,
                    cache_read_tokens: cumulative.cache_read_input_tokens,
                    cache_creation_tokens: cumulative.cache_creation_input_tokens,
                    context_window: None,
                },
                RenderBlock::WireModel(wire) => Self::WireModel {
                    model: wire.model.clone(),
                    source: wire.source.as_tag().to_string(),
                },
                RenderBlock::RateLimit(rl) => Self::RateLimit {
                    five_hour_utilization: rl.five_hour.map(|w| w.utilization),
                    seven_day_utilization: rl.seven_day.map(|w| w.utilization),
                },
                RenderBlock::StreamPhase(phase) => match phase {
                    runtime::message_stream::types::StreamPhase::RequestSent { attempt } => {
                        Self::StreamPhase {
                            phase: "request_sent".to_string(),
                            attempt: *attempt,
                            delay_secs: None,
                        }
                    }
                    runtime::message_stream::types::StreamPhase::Retrying {
                        attempt,
                        delay_secs,
                    } => Self::StreamPhase {
                        phase: "retrying".to_string(),
                        attempt: *attempt,
                        delay_secs: Some(*delay_secs),
                    },
                    runtime::message_stream::types::StreamPhase::QuietReasoning { since_secs } => {
                        Self::StreamPhase {
                            phase: "quiet_reasoning".to_string(),
                            attempt: 0,
                            delay_secs: Some(*since_secs),
                        }
                    }
                    runtime::message_stream::types::StreamPhase::QuietWaiting { since_secs } => {
                        Self::StreamPhase {
                            phase: "quiet_waiting".to_string(),
                            attempt: 0,
                            delay_secs: Some(*since_secs),
                        }
                    }
                    runtime::message_stream::types::StreamPhase::Compacting => Self::StreamPhase {
                        phase: "compacting".to_string(),
                        attempt: 0,
                        delay_secs: None,
                    },
                    runtime::message_stream::types::StreamPhase::CompactionEnded => {
                        Self::StreamPhase {
                            phase: "compaction_ended".to_string(),
                            attempt: 0,
                            delay_secs: None,
                        }
                    }
                },
            }
        }
    }

    const fn status_tag(status: ToolCallStatus) -> &'static str {
        match status {
            ToolCallStatus::Pending => "pending",
            ToolCallStatus::Running => "running",
            ToolCallStatus::Ok => "ok",
            ToolCallStatus::Errored => "errored",
            ToolCallStatus::Cancelled => "cancelled",
        }
    }

    const fn level_tag(level: SystemLevel) -> &'static str {
        match level {
            SystemLevel::Info => "info",
            SystemLevel::Success => "success",
            SystemLevel::Warn => "warn",
            SystemLevel::Error => "error",
            SystemLevel::Housekeeping => "housekeeping",
        }
    }

    /// Wire tag for an [`AgentResultStatus`].
    const fn agent_status_tag(status: AgentResultStatus) -> &'static str {
        match status {
            AgentResultStatus::Completed => "completed",
            AgentResultStatus::Failed => "failed",
            AgentResultStatus::Running => "running",
        }
    }
}

#[cfg(test)]
mod agent_result_wire_tests {
    use super::serializable::SerializableRenderBlock;
    use runtime::message_stream::{
        AgentResultStatus, BlockId, NotificationRoad, RenderBlock, SystemLevel,
    };

    /// A housekeeping notice keeps its level over the wire, so a window can
    /// keep it off its transcript the way zo's own screen does; the older tags
    /// are untouched.
    #[test]
    fn a_housekeeping_notice_keeps_its_level_over_the_wire() {
        let block = RenderBlock::System {
            id: BlockId(7),
            level: SystemLevel::Housekeeping,
            text: "Context trim · cleared 3 old tool result(s) (~12k tokens freed)".to_string(),
        };
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&block))
            .expect("serialize");
        assert_eq!(json["type"], "system");
        assert_eq!(json["level"], "housekeeping");
        assert_eq!(json["text"], "Context trim · cleared 3 old tool result(s) (~12k tokens freed)");
        for (level, tag) in [
            (SystemLevel::Info, "info"),
            (SystemLevel::Success, "success"),
            (SystemLevel::Warn, "warn"),
            (SystemLevel::Error, "error"),
        ] {
            let older = RenderBlock::System {
                id: BlockId(8),
                level,
                text: "older".to_string(),
            };
            let older = serde_json::to_value(SerializableRenderBlock::from_block(&older))
                .expect("serialize");
            assert_eq!(older["level"], tag, "an older tag moved");
        }
    }

    /// An agent-result card must reach the window as a first-class
    /// `AgentResult` frame — NOT be downcast to a raw System wall — so it can
    /// draw the same collapsible card. This is the regression the cross-model
    /// review caught.
    #[test]
    fn an_agent_result_is_a_frame_of_its_own_on_the_wire() {
        let block = RenderBlock::AgentResult {
            id: BlockId(42),
            label: "runtime-scout".to_string(),
            status: AgentResultStatus::Failed,
            summary: Some("2 tool uses · 1.2k tokens · 8s".to_string()),
            body: "line one\nline two".to_string(),
        };
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&block))
            .expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "type": "agent_result",
                "id": 42,
                "label": "runtime-scout",
                "status": "failed",
                "summary": "2 tool uses · 1.2k tokens · 8s",
                "body": "line one\nline two",
            })
        );
    }

    /// A `send_to_user` push has no live payload, so — like a `Card` — it folds
    /// to a `System` notice on the wire rather than a first-class frame. Mirrors
    /// the `Card`/user-message fold precedent; the window still sees the
    /// verbatim text.
    #[test]
    fn user_notice_folds_to_a_system_frame_over_the_wire() {
        let block = RenderBlock::UserNotice {
            id: BlockId(7),
            message: "verbatim finding".to_string(),
        };
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&block))
            .expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "type": "system",
                "id": 7,
                "level": "info",
                "text": "verbatim finding",
            })
        );
    }

    /// A delivered `PushNotification` crosses the wire as a `notify` frame —
    /// title, body, level and road — so a window reads exactly what the
    /// surface judged.
    #[test]
    fn a_notification_crosses_the_wire_as_a_notify_frame() {
        let block = RenderBlock::Notification {
            id: BlockId(9),
            title: "zo · api".to_string(),
            body: "Build is green".to_string(),
            level: SystemLevel::Info,
            road: NotificationRoad::Window,
        };
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&block))
            .expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "type": "notify",
                "id": 9,
                "title": "zo · api",
                "body": "Build is green",
                "level": "info",
                "road": "window",
            })
        );
    }

    /// A success notice must keep its level across the wire, or the window
    /// draws the green check as a plain info notice.
    #[test]
    fn a_success_notice_keeps_its_level_over_the_wire() {
        let block = RenderBlock::System {
            id: BlockId(11),
            level: SystemLevel::Success,
            text: "claude OAuth login successful!".to_string(),
        };
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&block))
            .expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "type": "system",
                "id": 11,
                "level": "success",
                "text": "claude OAuth login successful!",
            })
        );
    }
}

#[cfg(test)]
mod prompt_wire_tests {
    use super::serializable::SerializableRenderBlock;
    use runtime::message_stream::{
        BlockId, PermissionChoice, PermissionDecision, PermissionPrompt, RenderBlock, ToolCallId,
    };
    use runtime::permission::{PromptQuestion, RiskLevel};

    fn prompt(question: Option<PromptQuestion>) -> RenderBlock {
        let (responder, _unused) = tokio::sync::oneshot::channel();
        RenderBlock::PermissionPrompt(PermissionPrompt {
            id: BlockId(7),
            tool_call_id: ToolCallId(String::new()),
            file_target: None,
            tool_name: if question.is_some() { String::new() } else { "Bash".to_string() },
            reasoning: "run ls".to_string(),
            audit_hint: question.is_none().then(|| "risk: high; explicitly unblock".to_string()),
            risk_level: question.is_none().then_some(RiskLevel::High),
            choices: vec![PermissionChoice {
                key: 'o',
                label: "Once".to_string(),
                decision: PermissionDecision::AllowOnce,
            }],
            person_only: false,
            question,
            responder,
        })
    }

    /// A question zo puts to the person itself keeps its kind, its topic and its
    /// title across the wire (t-17474).
    #[test]
    fn a_question_keeps_its_kind_topic_and_title_over_the_wire() {
        let asked = PromptQuestion {
            topic: "model_switch".to_string(),
            title: "Switch models?".to_string(),
        };
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&prompt(Some(asked))))
            .expect("serialize");
        assert_eq!(json["kind"], "question");
        assert_eq!(json["topic"], "model_switch");
        assert_eq!(json["title"], "Switch models?");
        assert_eq!(json["tool_name"], "");
        assert!(json["audit_hint"].is_null(), "a question has no audit hint: {json}");
    }

    /// A tool prompt's frame has no key of a question, and no file when it
    /// names none.
    #[test]
    fn a_tool_prompt_gains_no_key_of_a_question() {
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&prompt(None)))
            .expect("serialize");
        for absent in ["kind", "topic", "title", "file_target"] {
            assert!(json.get(absent).is_none(), "`{absent}` on a tool prompt: {json}");
        }
        assert_eq!(json["tool_name"], "Bash");
    }

    #[test]
    fn a_permission_prompt_names_its_file_over_the_wire() {
        let RenderBlock::PermissionPrompt(mut asked) = prompt(None) else {
            panic!("the fixture is a permission prompt");
        };
        asked.tool_name = "Write".to_string();
        asked.file_target = Some("check-note.txt".to_string());
        let json = serde_json::to_value(SerializableRenderBlock::from_block(
            &RenderBlock::PermissionPrompt(asked),
        ))
        .expect("serialize");
        assert_eq!(json["file_target"], "check-note.txt", "{json}");
    }

    /// A prompt only a person may answer says so on its frame. No other
    /// prompt's frame has the key.
    #[test]
    fn a_person_only_prompt_says_so_over_the_wire_and_no_other_frame_does() {
        let RenderBlock::PermissionPrompt(mut asked) = prompt(None) else {
            panic!("the fixture is a permission prompt");
        };
        asked.person_only = true;
        let json = serde_json::to_value(SerializableRenderBlock::from_block(
            &RenderBlock::PermissionPrompt(asked),
        ))
        .expect("serialize");
        assert_eq!(json["person_only"], true, "{json}");

        let ordinary = serde_json::to_value(SerializableRenderBlock::from_block(&prompt(None)))
            .expect("serialize");
        assert!(ordinary.get("person_only").is_none(), "an ordinary prompt gains no key: {ordinary}");
    }

    /// A tool prompt's risk level crosses the wire, so the window's card states
    /// it as the local one does; a question carries none.
    #[test]
    fn a_tool_prompt_carries_its_risk_level_over_the_wire() {
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&prompt(None)))
            .expect("serialize");
        assert_eq!(json["risk_level"], "high", "{json}");
        let asked = PromptQuestion {
            topic: "model_switch".to_string(),
            title: "Switch models?".to_string(),
        };
        let json = serde_json::to_value(SerializableRenderBlock::from_block(&prompt(Some(asked))))
            .expect("serialize");
        assert!(json.get("risk_level").is_none(), "a question states no risk: {json}");
    }
}

#[cfg(test)]
mod usage_wire_tests {
    use super::serializable::SerializableRenderBlock;
    use runtime::message_stream::RenderBlock;
    use runtime::usage::TokenUsage;

    /// The window is the channel's to name, from its status card. A surface
    /// with no card writes the usage line it always wrote.
    #[test]
    fn a_usage_block_alone_names_no_window() {
        let block = RenderBlock::Usage {
            ctx_tokens: 13,
            cumulative: TokenUsage::default(),
            current: TokenUsage::default(),
        };

        let json = serde_json::to_value(SerializableRenderBlock::from_block(&block))
            .expect("serialize");

        assert_eq!(json["type"], "usage");
        assert!(json.get("context_window").is_none(), "{json}");
    }
}

/// The window gets one question per frame whatever the call asks (t-95970
/// C6): a question with a step serializes exactly as a lone one, so the
/// window's question card stays as it is and answers each in turn.
#[cfg(test)]
mod question_step_wire_tests {
    use super::serializable::SerializableRenderBlock;
    use runtime::message_stream::{BlockId, QuestionOption, QuestionStep, RenderBlock, UserQuestionPrompt};

    fn prompt(step: Option<QuestionStep>) -> RenderBlock {
        let (responder, _answer) = tokio::sync::oneshot::channel();
        RenderBlock::UserQuestionPrompt(UserQuestionPrompt {
            id: BlockId(3),
            question: "Which checks?".to_string(),
            header: Some("Checks".to_string()),
            options: vec![QuestionOption::plain("Unit"), QuestionOption::plain("e2e")],
            multi_select: false,
            step,
            moves: None,
            responder,
        })
    }

    #[test]
    fn a_question_of_several_reaches_the_window_as_a_lone_question() {
        let lone = serde_json::to_value(SerializableRenderBlock::from_block(&prompt(None))).expect("json");
        let step = QuestionStep {
            index: 1,
            headers: vec!["Cache".into(), "Checks".into()],
            answered: vec![("Which store?".into(), Some(vec!["Redis".into()])), ("Which checks?".into(), None)],
            ..QuestionStep::default()
        };
        let stepped = serde_json::to_value(SerializableRenderBlock::from_block(&prompt(Some(step)))).expect("json");
        assert_eq!(stepped, lone);
    }
}
