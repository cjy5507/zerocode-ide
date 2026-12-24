use super::{
    ChatCompletionChunk, DEFAULT_OPENAI_BASE_URL, OPENAI_REASONING_BLOCK_INDEX,
    OpenAiCompatClient, OpenAiCompatConfig, OpenAiSseParser, StreamState,
    build_chat_completion_request, chat_completions_endpoint, next_sse_frame,
    normalize_finish_reason, openai_tool_choice, openai_tool_definition, parse_sse_frame,
    parse_tool_arguments, reasoning_effort_for,
};
use crate::error::ApiError;
use crate::types::{
    ContentBlockDelta, ContentBlockDeltaEvent, ContentBlockStartEvent, ContentBlockStopEvent,
    ImageSource, InputContentBlock, InputMessage, MessageRequest, OutputContentBlock, StreamEvent,
    ToolChoice, ToolDefinition, ToolResultContentBlock,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;

#[test]
fn request_translation_uses_openai_compatible_shape() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "user".to_string(),
                content: vec![
                    InputContentBlock::Text {
                        text: "hello".to_string(),
                        cache_control: None,
                    },
                    InputContentBlock::ToolResult {
                        tool_use_id: "tool_1".to_string(),
                        content: vec![ToolResultContentBlock::Json {
                            value: json!({"ok": true}),
                        }],
                        is_error: false,
                                            cache_control: None,
                    },
                ],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: Some(crate::types::system_from_string("be helpful")),
            tools: Some(vec![ToolDefinition {
                name: "weather".to_string(),
                description: Some("Get weather".to_string()),
                input_schema: json!({"type": "object"}),
            }]),
            tool_choice: Some(ToolChoice::Auto),
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    assert_eq!(payload["messages"][0]["role"], json!("system"));
    assert_eq!(payload["messages"][1]["role"], json!("user"));
    assert_eq!(payload["messages"][2]["role"], json!("tool"));
    assert_eq!(payload["tools"][0]["type"], json!("function"));
    assert_eq!(payload["tool_choice"], json!("auto"));
}

/// The system message carries the shared non-Anthropic identity override so an
/// OpenAI-compatible-served model (xAI here) does not introduce itself as
/// Claude, and the original Claude-authored body is preserved beneath it.
#[test]
fn system_message_carries_identity_override_for_first_party_provider() {
    let mut request = effort_request("grok-3", None);
    request.system = Some(crate::types::system_from_string(
        "You are Claude Code, Anthropic's official CLI for Claude.",
    ));
    let payload = build_chat_completion_request(&request, OpenAiCompatConfig::xai());
    let content = payload["messages"][0]["content"]
        .as_str()
        .expect("system content is a string");
    assert!(
        content.contains("You are grok-3, a large language model made by xAI"),
        "xAI identity override present: {content}"
    );
    assert!(content.contains("do not claim to be another assistant or to be made by another company"));
    assert!(
        !content.contains("Claude") && !content.contains("Anthropic"),
        "the manual's Claude Code line is replaced, not carried: {content}"
    );
}

/// A user-defined (custom) OpenAI-compatible provider has no known maker, so the
/// override still corrects the Claude claim but uses neutral wording rather than
/// mislabeling the model's origin.
#[test]
fn system_message_identity_override_is_neutral_for_custom_provider() {
    let custom = OpenAiCompatConfig::from_user("LM Studio", "http://localhost:1234/v1", None, true);
    let mut request = effort_request("local-model", None);
    request.system = Some(crate::types::system_from_string("Operating manual."));
    let payload = build_chat_completion_request(&request, custom);
    let content = payload["messages"][0]["content"]
        .as_str()
        .expect("system content is a string");
    assert!(
        content.contains("You are local-model, a large language model, operating"),
        "neutral identity override present: {content}"
    );
    assert!(
        !content.contains("made by OpenAI")
            && !content.contains("made by xAI")
            && !content.contains("made by Google"),
        "custom provider must not get a false maker: {content}"
    );
    assert!(content.contains("do not claim to be another assistant"));
}

/// Every OpenAI-compatible road — OpenAI, xAI, Google's Gemini API, the
/// built-in `DeepSeek` provider, a person's own endpoint, Ollama — opens its
/// system message with the served model's identity, never the manual's Claude
/// Code line, and names neither Claude Code nor Anthropic.
#[test]
fn no_openai_compatible_road_opens_its_system_message_as_claude_code() {
    let manual = format!(
        "{}\nYou carry out software engineering tasks.\n\n# System\n - Work.",
        crate::providers::CLAUDE_CODE_IDENTITY_LINE
    );
    let deepseek = OpenAiCompatConfig::from_user(
        "DeepSeek",
        "https://api.deepseek.com",
        Some("DEEPSEEK_API_KEY"),
        false,
    );
    let own = OpenAiCompatConfig::from_user("Acme", "http://192.0.2.10:8000/v1", None, true);
    for (config, model) in [
        (OpenAiCompatConfig::openai(), "gpt-6.1-sol"),
        (OpenAiCompatConfig::xai(), "grok-5"),
        (OpenAiCompatConfig::google(), "gemini-4-argon"),
        (deepseek, "deepseek-v4-flash"),
        (own, "acme-coder"),
        (OpenAiCompatConfig::ollama(), "qwen3-coder"),
    ] {
        let mut request = effort_request(model, None);
        request.system = Some(crate::types::system_from_string(manual.clone()));
        let payload = build_chat_completion_request(&request, config);
        let system = payload["messages"]
            .as_array()
            .and_then(|messages| {
                messages
                    .iter()
                    .find(|message| matches!(message["role"].as_str(), Some("system" | "developer")))
            })
            .and_then(|message| message["content"].as_str())
            .unwrap_or_else(|| panic!("{}: a system message", config.provider_name));
        let first_line = system.lines().next().unwrap_or_default();
        assert!(
            first_line.starts_with(&format!("You are {model}, a large language model")),
            "{}: {first_line}",
            config.provider_name
        );
        assert!(
            !system.contains("Claude Code") && !system.contains("Anthropic"),
            "{}: {system}",
            config.provider_name
        );
        assert!(system.contains("You carry out software engineering tasks."));
    }
}

#[test]
fn request_translation_preserves_assistant_tool_call_arguments() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "assistant".to_string(),
                content: vec![InputContentBlock::ToolUse {
                    id: "tool_42".to_string(),
                    name: "read_file".to_string(),
                    input: json!({"path": "src/main.rs"}),
                                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    assert_eq!(payload["messages"][0]["role"], json!("assistant"));
    assert_eq!(
        payload["messages"][0]["tool_calls"][0]["id"],
        json!("tool_42")
    );
    assert_eq!(
        payload["messages"][0]["tool_calls"][0]["function"]["name"],
        json!("read_file")
    );
    assert_eq!(
        payload["messages"][0]["tool_calls"][0]["function"]["arguments"],
        json!(r#"{"path":"src/main.rs"}"#)
    );
}

#[test]
fn request_translation_preserves_mixed_assistant_text_and_multiple_tool_calls() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "assistant".to_string(),
                content: vec![
                    InputContentBlock::Text {
                        text: "I'll inspect both files.".to_string(),
                        cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "tool_a".to_string(),
                        name: "read_file".to_string(),
                        input: json!({"path": "a.rs"}),
                                            cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "tool_b".to_string(),
                        name: "grep_search".to_string(),
                        input: json!({"pattern": "TODO"}),
                                            cache_control: None,
                    },
                ],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    let message = &payload["messages"][0];
    assert_eq!(message["role"], json!("assistant"));
    assert_eq!(message["content"], json!("I'll inspect both files."));
    assert_eq!(message["tool_calls"][0]["id"], json!("tool_a"));
    assert_eq!(
        message["tool_calls"][0]["function"],
        json!({"name": "read_file", "arguments": "{\"path\":\"a.rs\"}"})
    );
    assert_eq!(message["tool_calls"][1]["id"], json!("tool_b"));
    assert_eq!(
        message["tool_calls"][1]["function"],
        json!({"name": "grep_search", "arguments": "{\"pattern\":\"TODO\"}"})
    );
}

/// A text-only assistant turn must omit `tool_calls` entirely: OpenAI-compatible
/// servers such as `DeepSeek` reject a present-but-empty `tool_calls` array with a
/// 400 ("Expected an array with minimum length 1, but got an empty array").
#[test]
fn request_translation_omits_tool_calls_for_text_only_assistant_message() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "deepseek-chat".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "assistant".to_string(),
                content: vec![InputContentBlock::Text {
                    text: "Hello there!".to_string(),
                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::from_user(
            "deepseek",
            "https://api.deepseek.com",
            Some("DEEPSEEK_API_KEY"),
            true,
        ),
    );

    let message = &payload["messages"][0];
    assert_eq!(message["role"], json!("assistant"));
    assert_eq!(message["content"], json!("Hello there!"));
    assert!(
        message.get("tool_calls").is_none(),
        "text-only assistant message must omit tool_calls, got: {message}"
    );
}

/// The text blocks of one assistant turn collapse into one `content` string a
/// blank line apart, never glued: glued, a carried passport's last line ran
/// into the next label (`**T1**[earlier reasoning]`), the shape gpt-6.1-sol
/// copied on 2026-11-09. An empty block adds no gap.
#[test]
fn request_translation_keeps_an_assistant_turns_text_blocks_a_blank_line_apart() {
    let text = |value: &str| InputContentBlock::Text {
        text: value.to_string(),
        cache_control: None,
    };
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "deepseek-chat".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "assistant".to_string(),
                content: vec![
                    text("[earlier reasoning]\n**Checking the budget**"),
                    text(""),
                    text("Reading the file."),
                ],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::from_user(
            "deepseek",
            "https://api.deepseek.com",
            Some("DEEPSEEK_API_KEY"),
            true,
        ),
    );

    assert_eq!(
        payload["messages"][0]["content"],
        json!("[earlier reasoning]\n**Checking the budget**\n\nReading the file.")
    );
}

#[test]
fn request_translation_splits_user_text_around_ordered_tool_results() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "user".to_string(),
                content: vec![
                    InputContentBlock::Text {
                        text: "before".to_string(),
                        cache_control: None,
                    },
                    InputContentBlock::ToolResult {
                        tool_use_id: "tool_a".to_string(),
                        content: vec![ToolResultContentBlock::Text {
                            text: "ok".to_string(),
                        }],
                        is_error: false,
                                            cache_control: None,
                    },
                    InputContentBlock::ToolResult {
                        tool_use_id: "tool_b".to_string(),
                        content: vec![
                            ToolResultContentBlock::Json {
                                value: json!({"failed": true}),
                            },
                            ToolResultContentBlock::Image {
                                source: ImageSource {
                                    kind: "base64".to_string(),
                                    media_type: "image/png".to_string(),
                                    data: "abc123".to_string(),
                                },
                            },
                        ],
                        is_error: true,
                                            cache_control: None,
                    },
                    InputContentBlock::Text {
                        text: "after".to_string(),
                        cache_control: None,
                    },
                ],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    let messages = payload["messages"].as_array().expect("messages array");
    assert_eq!(messages[0], json!({"role": "user", "content": "before"}));
    assert_eq!(messages[1]["role"], json!("tool"));
    assert_eq!(messages[1]["tool_call_id"], json!("tool_a"));
    assert_eq!(messages[1]["content"], json!("ok"));
    assert!(messages[1].get("is_error").is_none());
    assert_eq!(messages[2]["role"], json!("tool"));
    assert_eq!(messages[2]["tool_call_id"], json!("tool_b"));
    assert_eq!(
        messages[2]["content"],
        json!("{\"failed\":true}\n[image image/png]")
    );
    assert!(messages[2].get("is_error").is_none());
    assert_eq!(messages[3], json!({"role": "user", "content": "after"}));
}

fn chat_request(model: &str, messages: Vec<InputMessage>) -> MessageRequest {
    MessageRequest {
        model: model.to_string(),
        max_tokens: 64,
        messages,
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    }
}

fn png(data: &str) -> ToolResultContentBlock {
    ToolResultContentBlock::Image {
        source: ImageSource {
            kind: "base64".to_string(),
            media_type: "image/png".to_string(),
            data: data.to_string(),
        },
    }
}

fn result_of(call: &str, content: Vec<ToolResultContentBlock>) -> InputContentBlock {
    InputContentBlock::ToolResult {
        tool_use_id: call.to_string(),
        content,
        is_error: false,
        cache_control: None,
    }
}

fn message_of(role: &str, content: Vec<InputContentBlock>) -> InputMessage {
    InputMessage {
        role: role.to_string(),
        content,
        thought_signature: None,
        reasoning_replay: None,
    }
}

/// An assistant message that calls `read_file` once per id in `calls`.
fn step_calling(calls: &[&str]) -> InputMessage {
    message_of(
        "assistant",
        calls
            .iter()
            .map(|call| InputContentBlock::ToolUse {
                id: (*call).to_string(),
                name: "read_file".to_string(),
                input: json!({"path": "board.png"}),
                cache_control: None,
            })
            .collect(),
    )
}

/// A custom endpoint whose operator said it takes `image_url` parts.
fn endpoint_that_reads_pictures() -> OpenAiCompatConfig {
    let mut config = OpenAiCompatConfig::from_user("VLM", "https://vlm.example/v1", None, false);
    config.supports_vision = true;
    config
}

fn roles(payload: &serde_json::Value) -> Vec<&str> {
    payload["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .map(|message| message["role"].as_str().expect("role"))
        .collect()
}

/// The picture message of a step: the label line, then one `image_url` part per
/// picture, in the order given.
fn pictures_message(line: &str, data: &[&str]) -> serde_json::Value {
    let mut content = vec![json!({"type": "text", "text": line})];
    content.extend(data.iter().map(|data| {
        json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{data}")}})
    }));
    json!({"role": "user", "content": content})
}

/// The step every test below lowers: two calls in one assistant message, the
/// first answered with a picture, the second with text.
fn a_step_whose_first_result_is_a_picture() -> Vec<InputMessage> {
    vec![
        InputMessage::user_text("what is on the board?"),
        step_calling(&["call_a", "call_b"]),
        message_of(
            "user",
            vec![
                result_of(
                    "call_a",
                    vec![
                        ToolResultContentBlock::Json { value: json!({"staged": true}) },
                        png("AAAA"),
                    ],
                ),
                result_of("call_b", vec![ToolResultContentBlock::Text { text: "ok".to_string() }]),
            ],
        ),
    ]
}

#[test]
fn a_tools_picture_follows_the_run_of_tool_messages_it_came_with() {
    // The newest thing in the history is the step's results — the request the
    // model reads the picture in. Both `tool` messages stand together behind
    // the assistant message that called them; the picture comes after the run,
    // and the result it came with keeps its text.
    let payload = build_chat_completion_request(
        &chat_request("vlm-1", a_step_whose_first_result_is_a_picture()),
        endpoint_that_reads_pictures(),
    );

    assert_eq!(roles(&payload), ["user", "assistant", "tool", "tool", "user"]);
    let messages = payload["messages"].as_array().expect("messages array");
    assert_eq!(
        messages[2],
        json!({"role": "tool", "tool_call_id": "call_a", "content": "{\"staged\":true}\n[image image/png]"})
    );
    assert_eq!(messages[3], json!({"role": "tool", "tool_call_id": "call_b", "content": "ok"}));
    assert_eq!(
        messages[4],
        pictures_message("[zo:tool-images] The image returned by the tool call above.", &["AAAA"])
    );
}

#[test]
fn pictures_of_results_lowered_as_separate_messages_wait_for_the_whole_run() {
    // One step's results can arrive as one message or as one message each. A
    // picture written after ITS result would split the run (`tool`, `user`,
    // `tool`), which a Chat endpoint refuses: the assistant message's calls must
    // be answered by `tool` messages standing together.
    let payload = build_chat_completion_request(
        &chat_request(
            "vlm-1",
            vec![
                step_calling(&["call_a", "call_b"]),
                message_of("user", vec![result_of("call_a", vec![png("AAAA")])]),
                message_of("user", vec![result_of("call_b", vec![png("BBBB")])]),
                message_of(
                    "assistant",
                    vec![InputContentBlock::Text { text: "Both read.".to_string(), cache_control: None }],
                ),
            ],
        ),
        endpoint_that_reads_pictures(),
    );

    assert_eq!(roles(&payload), ["assistant", "tool", "tool", "user", "assistant"]);
    assert_eq!(
        payload["messages"][3],
        pictures_message(
            "[zo:tool-images] The 2 images returned by the tool calls above, in the order of their results.",
            &["AAAA", "BBBB"],
        )
    );
}

#[test]
fn an_assistant_message_that_lowers_to_nothing_does_not_end_the_run() {
    // Reasoning blocks never go to this wire, so an assistant message holding
    // only those is not in the request — and must not let a picture out between
    // two `tool` messages either.
    let payload = build_chat_completion_request(
        &chat_request(
            "vlm-1",
            vec![
                step_calling(&["call_a", "call_b"]),
                message_of("user", vec![result_of("call_a", vec![png("AAAA")])]),
                message_of(
                    "assistant",
                    vec![InputContentBlock::Thinking {
                        thinking: "…".to_string(),
                        signature: "sig".to_string(),
                    }],
                ),
                message_of(
                    "user",
                    vec![result_of("call_b", vec![ToolResultContentBlock::Text { text: "ok".to_string() }])],
                ),
            ],
        ),
        endpoint_that_reads_pictures(),
    );

    assert_eq!(roles(&payload), ["assistant", "tool", "tool", "user"]);
    assert_eq!(
        payload["messages"][3],
        pictures_message("[zo:tool-images] The image returned by the tool call above.", &["AAAA"])
    );
}

#[test]
fn an_endpoint_that_takes_no_pictures_gets_the_request_it_always_got() {
    // A custom endpoint reads no pictures until its operator says so, and one
    // `image_url` part makes such a server refuse the whole request. Its request
    // is what it was before tool pictures were carried: no part, no extra
    // message, the placeholder in the result's text.
    let config = OpenAiCompatConfig::from_user("DeepSeek", "https://api.deepseek.com/v1", None, false);
    assert!(!config.supports_vision, "custom providers default vision off");

    let payload = build_chat_completion_request(
        &chat_request("deepseek-chat", a_step_whose_first_result_is_a_picture()),
        config,
    );

    assert_eq!(roles(&payload), ["user", "assistant", "tool", "tool"]);
    assert_eq!(
        payload["messages"][2],
        json!({"role": "tool", "tool_call_id": "call_a", "content": "{\"staged\":true}\n[image image/png]"})
    );
    let body = payload.to_string();
    assert!(!body.contains("image_url"), "{body}");
    assert!(!body.contains("[zo:tool-images]"), "{body}");
}

#[test]
fn results_without_a_picture_lower_as_they_always_did_on_an_endpoint_that_reads_pictures() {
    let payload = build_chat_completion_request(
        &chat_request(
            "vlm-1",
            vec![
                step_calling(&["call_a", "call_b"]),
                message_of(
                    "user",
                    vec![
                        result_of("call_a", vec![ToolResultContentBlock::Json { value: json!({"lines": 3}) }]),
                        result_of("call_b", vec![ToolResultContentBlock::Text { text: "ok".to_string() }]),
                        InputContentBlock::Text { text: "after".to_string(), cache_control: None },
                    ],
                ),
            ],
        ),
        endpoint_that_reads_pictures(),
    );

    let messages = payload["messages"].as_array().expect("messages array");
    assert_eq!(
        messages[1..],
        [
            json!({"role": "tool", "tool_call_id": "call_a", "content": "{\"lines\":3}"}),
            json!({"role": "tool", "tool_call_id": "call_b", "content": "ok"}),
            json!({"role": "user", "content": "after"}),
        ]
    );
}

#[test]
fn a_model_that_reads_no_pictures_is_not_sent_a_tools_picture() {
    // The endpoint takes `image_url`, the model does not (its catalog row says
    // `no_vision`): the picture stays the placeholder in the result's text.
    assert!(!crate::providers::model_supports_vision("gpt-5.3-codex-spark"));
    let payload = build_chat_completion_request(
        &chat_request("gpt-5.3-codex-spark", a_step_whose_first_result_is_a_picture()),
        endpoint_that_reads_pictures(),
    );

    assert_eq!(roles(&payload), ["user", "assistant", "tool", "tool"]);
    assert!(!payload.to_string().contains("image_url"));
}

#[test]
fn a_person_endpoint_that_takes_pictures_still_sends_none_to_a_model_that_reads_none() {
    // The person says their endpoint takes `image_url` for every model behind
    // it; this model's catalog row says `no_vision`. A tool's picture is
    // nobody's choice, so the row still keeps it out.
    struct ClearProviders;
    impl Drop for ClearProviders {
        fn drop(&mut self) {
            let _ = crate::providers::refresh_custom_providers_from_json("[]");
        }
    }
    let _lock = crate::test_env_lock();
    let _clear = ClearProviders;
    crate::providers::refresh_custom_providers_from_json(
        r#"[{"name":"Fixture","base_url":"https://vlm.example/v1","requires_auth":false,
             "supports_vision":true,"models":["gpt-5.3-codex-spark"]}]"#,
    )
    .unwrap();
    let config = crate::providers::custom_provider_for_model("Fixture/gpt-5.3-codex-spark")
        .expect("the person's provider")
        .config;
    assert!(config.supports_vision && config.is_declared_by_the_person());
    assert!(!crate::providers::model_supports_vision("gpt-5.3-codex-spark"));
    // The runtime sends the model half of `Fixture/gpt-5.3-codex-spark`.
    let payload = build_chat_completion_request(
        &chat_request("gpt-5.3-codex-spark", a_step_whose_first_result_is_a_picture()),
        config,
    );

    assert_eq!(roles(&payload), ["user", "assistant", "tool", "tool"]);
    assert!(!payload.to_string().contains("image_url"), "{payload}");
}

#[test]
fn zos_own_endpoints_are_not_sent_a_tools_picture() {
    // xAI, OpenAI and Google take `image_url`, but that is said of the endpoint
    // and not of each model behind it (no catalog row describes an xAI model).
    // A picture a tool returns is nobody's choice the way a pasted one is, so
    // there it stays the placeholder it always was; only an endpoint the person
    // declared as reading pictures is sent one.
    for (config, model) in [
        (OpenAiCompatConfig::xai(), "grok-3"),
        (OpenAiCompatConfig::openai(), "gpt-5.5"),
        (OpenAiCompatConfig::google(), "gemini-3.6-flash"),
    ] {
        assert!(config.supports_vision, "{model}: the endpoint itself takes pictures");
        assert!(!config.is_declared_by_the_person(), "{model}");
        let payload = build_chat_completion_request(
            &chat_request(model, a_step_whose_first_result_is_a_picture()),
            config,
        );

        assert_eq!(roles(&payload), ["user", "assistant", "tool", "tool"], "{model}");
        assert!(!payload.to_string().contains("image_url"), "{model}");
    }
    assert!(endpoint_that_reads_pictures().is_declared_by_the_person());
}

/// The reasoning of the step in [`a_step_with_its_own_reasoning`].
const OWN_REASONING: &str = "Jena is installed. Run arq against the saved query.";

/// One tool step the way a reasoning model behind a person's endpoint leaves
/// it in the history: its reasoning (unsigned — the lowering hands this wire
/// no other kind), a line of commentary, one call, and the call's result.
fn a_step_with_its_own_reasoning(signature: &str) -> Vec<InputMessage> {
    vec![
        InputMessage::user_text("run the saved query"),
        message_of(
            "assistant",
            vec![
                InputContentBlock::Thinking {
                    thinking: OWN_REASONING.to_string(),
                    signature: signature.to_string(),
                },
                InputContentBlock::Text {
                    text: "Running the saved query.".to_string(),
                    cache_control: None,
                },
                InputContentBlock::ToolUse {
                    id: "call_1".to_string(),
                    name: "bash".to_string(),
                    input: json!({"command": "arq --query q.rq"}),
                    cache_control: None,
                },
            ],
        ),
        message_of(
            "user",
            vec![result_of(
                "call_1",
                vec![ToolResultContentBlock::Text {
                    text: "3 rows".to_string(),
                }],
            )],
        ),
    ]
}

/// A tool step with no reasoning block: the model went straight to the call,
/// or the step is another model's (its reasoning, if any, is passport text).
fn a_step_without_reasoning(call: &str) -> Vec<InputMessage> {
    vec![
        message_of(
            "assistant",
            vec![InputContentBlock::ToolUse {
                id: call.to_string(),
                name: "bash".to_string(),
                input: json!({"command": "wc -l out.csv"}),
                cache_control: None,
            }],
        ),
        message_of(
            "user",
            vec![result_of(
                call,
                vec![ToolResultContentBlock::Text {
                    text: "3 out.csv".to_string(),
                }],
            )],
        ),
    ]
}

/// An endpoint a person declared, under `base_url`. The answers an endpoint
/// gives about the field are kept per base URL and model (in a temporary home
/// under test), so a test that sends anything names a base URL of its own.
fn a_persons_endpoint(base_url: &'static str) -> OpenAiCompatConfig {
    OpenAiCompatConfig::from_user("Gateway", base_url, None, false)
}

/// The `reasoning_content` of each assistant message in a request body, in
/// order: `None` where the message has no such field.
fn reasoning_fields(payload: &serde_json::Value) -> Vec<Option<&str>> {
    payload["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|message| message["role"] == "assistant")
        .map(|message| message.get("reasoning_content").and_then(serde_json::Value::as_str))
        .collect()
}

#[test]
fn a_models_own_reasoning_goes_back_in_reasoning_content_on_an_endpoint_the_person_declared() {
    let config = a_persons_endpoint("https://gateway.example/v1");
    assert!(config.takes_its_reasoning_back());
    let payload = build_chat_completion_request(
        &chat_request("acme-reasoner-1", a_step_with_its_own_reasoning("")),
        config,
    );

    assert_eq!(roles(&payload), ["user", "assistant", "tool"]);
    let step = &payload["messages"][1];
    assert_eq!(
        step["reasoning_content"],
        json!(OWN_REASONING),
        "the reasoning rides in the field it arrived in: {step}"
    );
    assert_eq!(step["content"], json!("Running the saved query."), "the answer is not touched");
    assert_eq!(step["tool_calls"].as_array().map(Vec::len), Some(1));
    assert!(
        !payload.to_string().contains("[earlier reasoning]"),
        "and it is not written out a second time as text in the model's own voice"
    );
}

#[test]
fn every_assistant_message_carries_the_field_once_one_of_them_does() {
    // The endpoint takes no step of the turn without the field (measured: one
    // step of three without it is a 400). A step that reasoned nothing carries
    // an empty one.
    let mut history = a_step_with_its_own_reasoning("");
    history.extend(a_step_without_reasoning("call_2"));
    let payload = build_chat_completion_request(
        &chat_request("acme-reasoner-1", history),
        a_persons_endpoint("https://gateway.example/v1"),
    );

    assert_eq!(roles(&payload), ["user", "assistant", "tool", "assistant", "tool"]);
    assert_eq!(reasoning_fields(&payload), [Some(OWN_REASONING), Some("")]);
}

#[test]
fn a_request_with_no_reasoning_to_send_carries_no_field() {
    // An endpoint that never sent reasoning is not sent a field it may not
    // know: the request is byte for byte what it was.
    let mut history = vec![InputMessage::user_text("count the rows")];
    history.extend(a_step_without_reasoning("call_1"));
    let payload = build_chat_completion_request(
        &chat_request("acme-plain-1", history),
        a_persons_endpoint("https://gateway.example/v1"),
    );

    assert_eq!(reasoning_fields(&payload), [None]);
    assert!(!payload.to_string().contains("reasoning_content"));
}

#[test]
fn zos_own_endpoints_are_handed_reasoning_as_text_and_no_field() {
    // What xAI, OpenAI and Google do with a `reasoning_content` they did not
    // send is not known here. A model outside their lineups served through
    // one of them (a base URL set in the environment) is carried its reasoning
    // as the passport text, as before.
    for config in [
        OpenAiCompatConfig::xai(),
        OpenAiCompatConfig::openai(),
        OpenAiCompatConfig::google(),
    ] {
        assert!(!config.takes_its_reasoning_back(), "{}", config.provider_name);
        let payload = build_chat_completion_request(
            &chat_request("acme-reasoner-1", a_step_with_its_own_reasoning("")),
            config,
        );
        assert_eq!(reasoning_fields(&payload), [None], "{}", config.provider_name);
        assert_eq!(
            payload["messages"][1]["content"],
            json!(format!("[earlier reasoning]\n{OWN_REASONING}\n\nRunning the saved query.")),
            "{}",
            config.provider_name
        );
    }
}

#[test]
fn a_signed_reasoning_block_is_never_lowered_onto_the_chat_wire() {
    // A signature marks another provider's sealed reasoning (Anthropic's):
    // opaque here, on any endpoint, as a field and as text.
    let payload = build_chat_completion_request(
        &chat_request("acme-reasoner-1", a_step_with_its_own_reasoning("sig-from-another-provider")),
        a_persons_endpoint("https://gateway.example/v1"),
    );

    assert_eq!(roles(&payload), ["user", "assistant", "tool"]);
    assert_eq!(payload["messages"][1]["content"], json!("Running the saved query."));
    assert!(!payload.to_string().contains("reasoning_content"));
}

#[test]
fn reasoning_alone_makes_no_assistant_message() {
    // A stored turn that holds nothing but reasoning lowers to nothing where
    // the field rides: the field goes with an answer or with calls, never
    // alone.
    let payload = build_chat_completion_request(
        &chat_request(
            "acme-reasoner-1",
            vec![
                InputMessage::user_text("hello"),
                message_of(
                    "assistant",
                    vec![InputContentBlock::Thinking {
                        thinking: "nothing to say yet".to_string(),
                        signature: String::new(),
                    }],
                ),
            ],
        ),
        a_persons_endpoint("https://gateway.example/v1"),
    );

    assert_eq!(roles(&payload), ["user"]);
    assert!(!payload.to_string().contains("reasoning_content"));
}

/// One whole HTTP request off `conn`: the head, then as much body as its
/// `content-length` says.
async fn read_http_request(conn: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;

    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 8192];
    loop {
        let n = conn.read(&mut chunk).await.unwrap();
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&bytes);
        if let Some(head_end) = text.find("\r\n\r\n") {
            let length = text[..head_end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if bytes.len() >= head_end + 4 + length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// What an endpoint under test says to one request body: `None` takes it,
/// `Some(message)` refuses it with 400 and that message.
type EndpointRule = fn(&serde_json::Value) -> Option<&'static str>;

/// The rule measured on deepseek-flash (2026-11-14): after the last user
/// message, every assistant message carries `reasoning_content`.
fn the_measured_rule(body: &serde_json::Value) -> Option<&'static str> {
    let messages = body["messages"].as_array().expect("messages");
    let turn_start = messages.iter().rposition(|message| message["role"] == "user").unwrap_or(0);
    let kept = messages[turn_start..]
        .iter()
        .filter(|message| message["role"] == "assistant")
        .all(|message| message.get("reasoning_content").is_some_and(serde_json::Value::is_string));
    (!kept).then_some("The `reasoning_content` in the thinking mode must be passed back to the API.")
}

/// A strict server: a message field it does not know is an error.
fn no_field_it_does_not_know(body: &serde_json::Value) -> Option<&'static str> {
    body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .any(|message| message.get("reasoning_content").is_some())
        .then_some("extra inputs are not permitted")
}

/// A server that refuses the request whatever it carries.
#[allow(clippy::unnecessary_wraps)] // an `EndpointRule` answers `Option`; this one always refuses
fn nothing_is_taken(_: &serde_json::Value) -> Option<&'static str> {
    Some("this model's maximum context length is 8 tokens")
}

/// An endpoint that answers `requests` requests in turn by `rule` — an empty
/// stream for one it takes — and hands back the bodies it was sent.
async fn endpoint(
    rule: EndpointRule,
    requests: usize,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<Vec<serde_json::Value>>) {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut seen = Vec::new();
        for _ in 0..requests {
            let (mut conn, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut conn).await;
            let body: serde_json::Value =
                serde_json::from_str(request.split_once("\r\n\r\n").map_or("", |(_, body)| body)).expect("a JSON body");
            let answer = match rule(&body) {
                None => "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n\
                         data: {\"id\":\"c1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
                    .to_string(),
                Some(message) => {
                    let refusal = json!({"error": {"message": message, "type": "invalid_request_error"}}).to_string();
                    format!(
                        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\nconnection: close\r\n\
                         content-length: {}\r\n\r\n{refusal}",
                        refusal.len()
                    )
                }
            };
            seen.push(body);
            conn.write_all(answer.as_bytes()).await.unwrap();
            conn.flush().await.unwrap();
        }
        seen
    });
    (addr, server)
}

#[tokio::test]
async fn an_endpoint_that_takes_no_step_without_the_field_takes_a_turn_whose_second_step_reasoned_nothing() {
    // One request, taken: the step that reasoned nothing carried an empty
    // field. Without it the endpoint refuses the turn (400), as deepseek-flash
    // does a step whose call id it does not remember.
    let config = a_persons_endpoint("http://keeps-the-measured-rule.example/v1");
    let mut history = a_step_with_its_own_reasoning("");
    history.extend(a_step_without_reasoning("call_2"));
    let request = chat_request("ruled-1", history);
    let (addr, server) = endpoint(the_measured_rule, 1).await;
    let config = OpenAiCompatConfig { default_base_url: super::leak(&format!("http://{addr}/v1")), ..config };
    let client = OpenAiCompatClient::new("token", config).with_base_url(format!("http://{addr}/v1"));

    let _ = client.stream_message(&request).await.expect("the endpoint takes the turn as first sent");

    let seen = server.await.unwrap();
    assert_eq!(reasoning_fields(&seen[0]), [Some(OWN_REASONING), Some("")]);
}

#[tokio::test]
async fn an_endpoint_that_asks_for_the_field_is_sent_the_request_again_with_it() {
    // A turn of steps with no reasoning to send (another model's, handed over
    // mid-turn) goes out with no field; the endpoint refuses it by name, the
    // same request goes again with an empty field on every assistant message,
    // and the endpoint's model is sent one from then on.
    let config = a_persons_endpoint("http://asks-for-the-field.example/v1");
    let mut history = vec![InputMessage::user_text("count the rows")];
    history.extend(a_step_without_reasoning("toolu_1"));
    history.extend(a_step_without_reasoning("toolu_2"));
    let request = chat_request("asker-1", history);
    let (addr, server) = endpoint(the_measured_rule, 2).await;
    let config = OpenAiCompatConfig { default_base_url: super::leak(&format!("http://{addr}/v1")), ..config };
    let client = OpenAiCompatClient::new("token", config).with_base_url(format!("http://{addr}/v1"));

    let _ = client.stream_message(&request).await.expect("the stream opens on the second send");

    let seen = server.await.unwrap();
    assert_eq!(reasoning_fields(&seen[0]), [None, None], "the first send carried none");
    assert_eq!(reasoning_fields(&seen[1]), [Some(""), Some("")], "the second carried one on every step");
    assert_eq!(
        reasoning_fields(&build_chat_completion_request(&request, config)),
        [Some(""), Some("")],
        "and later requests to this endpoint's model carry it from the first send"
    );
    super::note_reasoning_answer(&config, "asker-1", None);
}

#[tokio::test]
async fn an_endpoint_that_refuses_reasoning_content_is_sent_the_request_again_without_it() {
    // The first refusal of a request that carried the reasoning back is
    // answered with the same request, field off — the reasoning still reaches
    // the model as the text it was always carried as. The endpoint took that
    // one, so its model goes on without the field.
    let config = a_persons_endpoint("http://refuses-reasoning.example/v1");
    let request = chat_request("refuser-1", a_step_with_its_own_reasoning(""));
    let (addr, server) = endpoint(no_field_it_does_not_know, 2).await;
    let config = OpenAiCompatConfig { default_base_url: super::leak(&format!("http://{addr}/v1")), ..config };
    let client = OpenAiCompatClient::new("token", config).with_base_url(format!("http://{addr}/v1"));

    let _ = client.stream_message(&request).await.expect("the stream opens on the second send");

    let seen = server.await.unwrap();
    assert_eq!(reasoning_fields(&seen[0]), [Some(OWN_REASONING)], "the first send carried it");
    assert_eq!(reasoning_fields(&seen[1]), [None], "the second did not");
    assert_eq!(
        seen[1]["messages"][1]["content"],
        json!(format!("[earlier reasoning]\n{OWN_REASONING}\n\nRunning the saved query.")),
        "the reasoning went as text instead"
    );
    assert_eq!(
        reasoning_fields(&build_chat_completion_request(&request, config)),
        [None],
        "and later requests to this endpoint's model leave the field out"
    );
    // another model behind the same endpoint is not judged by this one
    assert_eq!(
        reasoning_fields(&build_chat_completion_request(
            &chat_request("refuser-other", a_step_with_its_own_reasoning("")),
            config
        )),
        [Some(OWN_REASONING)]
    );
    super::note_reasoning_answer(&config, "refuser-1", None);
}

#[tokio::test]
async fn a_refusal_that_is_not_about_the_reasoning_leaves_it_riding() {
    // The same request without the field is refused as well: the field was
    // not why, the error is the caller's, and nothing is learnt.
    let config = a_persons_endpoint("http://refuses-everything.example/v1");
    let request = chat_request("refuser-2", a_step_with_its_own_reasoning(""));
    let (addr, server) = endpoint(nothing_is_taken, 2).await;
    let config = OpenAiCompatConfig { default_base_url: super::leak(&format!("http://{addr}/v1")), ..config };
    let client = OpenAiCompatClient::new("token", config).with_base_url(format!("http://{addr}/v1"));

    let refused = client.stream_message(&request).await;

    assert!(refused.is_err(), "the refusal reaches the caller");
    assert_eq!(server.await.unwrap().len(), 2, "one send with the field, one without");
    assert_eq!(
        reasoning_fields(&build_chat_completion_request(&request, config)),
        [Some(OWN_REASONING)],
        "the reasoning still rides to this endpoint"
    );
}

#[tokio::test]
async fn a_refusal_that_does_not_name_the_field_is_not_answered_with_one() {
    // A request with no reasoning to send, refused for something else: one
    // send, and the error is the caller's.
    let config = a_persons_endpoint("http://refuses-for-another-reason.example/v1");
    let mut history = vec![InputMessage::user_text("count the rows")];
    history.extend(a_step_without_reasoning("call_1"));
    let request = chat_request("refuser-3", history);
    let (addr, server) = endpoint(nothing_is_taken, 1).await;
    let config = OpenAiCompatConfig { default_base_url: super::leak(&format!("http://{addr}/v1")), ..config };
    let client = OpenAiCompatClient::new("token", config).with_base_url(format!("http://{addr}/v1"));

    let refused = client.stream_message(&request).await;

    assert!(refused.is_err(), "the refusal reaches the caller");
    assert_eq!(server.await.unwrap().len(), 1);
    assert_eq!(reasoning_fields(&build_chat_completion_request(&request, config)), [None]);
}

#[tokio::test]
async fn an_answer_kept_from_before_that_the_endpoint_no_longer_gives_is_learnt_again() {
    // The endpoint once refused the field and now takes no step without it.
    // The first send goes the kept way and is refused by name; the same
    // request goes again with the field, and that answer replaces the kept one.
    let mut history = vec![InputMessage::user_text("count the rows")];
    history.extend(a_step_without_reasoning("toolu_1"));
    let request = chat_request("changed-1", history);
    let (addr, server) = endpoint(the_measured_rule, 2).await;
    let config = OpenAiCompatConfig {
        default_base_url: super::leak(&format!("http://{addr}/v1")),
        ..a_persons_endpoint("http://changed-its-answer.example/v1")
    };
    super::note_reasoning_answer(&config, "changed-1", Some(super::ReasoningAnswer::Refused));
    let client = OpenAiCompatClient::new("token", config).with_base_url(format!("http://{addr}/v1"));

    let _ = client.stream_message(&request).await.expect("the stream opens on the second send");

    let seen = server.await.unwrap();
    assert_eq!(reasoning_fields(&seen[0]), [None], "the kept answer: no field");
    assert_eq!(reasoning_fields(&seen[1]), [Some("")], "the other way: the field on every step");
    assert_eq!(
        reasoning_fields(&build_chat_completion_request(&request, config)),
        [Some("")],
        "and that is the answer kept now"
    );
    super::note_reasoning_answer(&config, "changed-1", None);
}

/// A long conversation at an endpoint that takes no step without the field:
/// with the field the request is over the context window, without it the
/// field is missing.
#[allow(clippy::unnecessary_wraps)] // an `EndpointRule` answers `Option`; this one always refuses
fn too_long_and_wants_the_field(body: &serde_json::Value) -> Option<&'static str> {
    let carries = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .any(|message| message.get("reasoning_content").is_some());
    Some(if carries {
        "This model's maximum context length is 131072 tokens. However, you requested 140000 tokens."
    } else {
        "The `reasoning_content` in the thinking mode must be passed back to the API."
    })
}

#[tokio::test]
async fn a_kept_answer_is_not_revisited_for_a_refusal_that_does_not_name_the_field() {
    // The endpoint is kept as demanding the field, and the request is over its
    // context window: one send, and the refusal comes back as it was, so the
    // turn compacts instead of ending on a field it never asked about.
    let request = chat_request("kept-1", a_step_with_its_own_reasoning(""));
    let (addr, server) = endpoint(nothing_is_taken, 1).await;
    let config = OpenAiCompatConfig {
        default_base_url: super::leak(&format!("http://{addr}/v1")),
        ..a_persons_endpoint("http://kept-and-too-long.example/v1")
    };
    super::note_reasoning_answer(&config, "kept-1", Some(super::ReasoningAnswer::Demanded));
    let client = OpenAiCompatClient::new("token", config)
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(0, std::time::Duration::ZERO, std::time::Duration::ZERO);

    let refused = client.stream_message(&request).await.expect_err("the refusal reaches the caller");

    assert_eq!(refused.provider_error_class(), crate::ProviderErrorClass::ContextOverflow, "{refused}");
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 1, "one send");
    assert_eq!(reasoning_fields(&seen[0]), [Some(OWN_REASONING)], "the kept answer: the field");
    assert_eq!(
        reasoning_fields(&build_chat_completion_request(&request, config)),
        [Some(OWN_REASONING)],
        "the kept answer stays"
    );
    super::note_reasoning_answer(&config, "kept-1", None);
}

#[tokio::test]
async fn a_context_too_long_comes_back_as_itself_when_the_other_way_is_refused_for_the_field() {
    // Nothing kept yet: the request carried its reasoning and was refused, so
    // it goes once without the field — and that is refused for the missing
    // field. The first refusal, the context too long, is what comes back.
    let request = chat_request("long-1", a_step_with_its_own_reasoning(""));
    let (addr, server) = endpoint(too_long_and_wants_the_field, 2).await;
    let config = OpenAiCompatConfig {
        default_base_url: super::leak(&format!("http://{addr}/v1")),
        ..a_persons_endpoint("http://too-long-and-wants-the-field.example/v1")
    };
    let client = OpenAiCompatClient::new("token", config)
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(0, std::time::Duration::ZERO, std::time::Duration::ZERO);

    let refused = client.stream_message(&request).await.expect_err("the refusal reaches the caller");

    assert_eq!(refused.provider_error_class(), crate::ProviderErrorClass::ContextOverflow, "{refused}");
    assert!(refused.to_string().contains("maximum context length"), "{refused}");
    let seen = server.await.unwrap();
    assert_eq!(reasoning_fields(&seen[0]), [Some(OWN_REASONING)], "the first send carried it");
    assert_eq!(reasoning_fields(&seen[1]), [None], "the other way did not");
    assert_eq!(
        reasoning_fields(&build_chat_completion_request(&request, config)),
        [Some(OWN_REASONING)],
        "nothing was learnt"
    );
}

#[test]
fn request_translation_preserves_user_image_blocks() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "gpt-5.6-luna".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_with_images(
                "inspect this",
                vec![ImageSource {
                    kind: "base64".to_string(),
                    media_type: "image/png".to_string(),
                    data: "abc123".to_string(),
                }],
            )],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::openai(),
    );

    assert_eq!(payload["messages"][0]["role"], json!("user"));
    assert_eq!(
        payload["messages"][0]["content"][0]["type"],
        json!("image_url")
    );
    assert_eq!(
        payload["messages"][0]["content"][0]["image_url"]["url"],
        json!("data:image/png;base64,abc123")
    );
    assert_eq!(payload["messages"][0]["content"][1]["type"], json!("text"));
    assert_eq!(
        payload["messages"][0]["content"][1]["text"],
        json!("inspect this")
    );
}

#[test]
fn vision_less_provider_degrades_images_to_text_placeholder() {
    // A DeepSeek-style endpoint rejects the `image_url` content variant with a
    // hard 400 ("unknown variant image_url, expected text"). With
    // `supports_vision` off, the image must be lowered to a text placeholder
    // instead of an `image_url` part, and the request must contain no `image_url`
    // anywhere.
    let mut config = OpenAiCompatConfig::from_user("DeepSeek", "https://api.deepseek.com/v1", None, false);
    assert!(!config.supports_vision, "custom providers default vision off");
    config.supports_vision = false;

    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "deepseek-chat".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_with_images(
                "inspect this",
                vec![ImageSource {
                    kind: "base64".to_string(),
                    media_type: "image/png".to_string(),
                    data: "abc123".to_string(),
                }],
            )],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        config,
    );

    let serialized = serde_json::to_string(&payload).unwrap();
    assert!(
        !serialized.contains("image_url"),
        "vision-less request must not carry any image_url part: {serialized}"
    );
    // The text block and the image placeholder both survive as plain user text.
    let messages = payload["messages"].as_array().unwrap();
    let user_text: Vec<&str> = messages
        .iter()
        .filter(|m| m["role"] == json!("user"))
        .filter_map(|m| m["content"].as_str())
        .collect();
    assert!(
        user_text.iter().any(|t| t.contains("inspect this")),
        "user text preserved: {user_text:?}"
    );
    assert!(
        user_text
            .iter()
            .any(|t| t.contains("image omitted") && t.contains("image/png")),
        "image degraded to a labeled placeholder: {user_text:?}"
    );
}

#[test]
fn vision_less_provider_degrade_is_deterministic() {
    // Same request + config must serialize byte-identically every call — the
    // DeepSeek image-degrade gate is a pure function of its inputs, so two
    // independent builds must never diverge.
    let mut config =
        OpenAiCompatConfig::from_user("DeepSeek", "https://api.deepseek.com/v1", None, false);
    config.supports_vision = false;

    let request = MessageRequest {
        model: "deepseek-chat".to_string(),
        max_tokens: 64,
        messages: vec![InputMessage::user_with_images(
            "inspect this",
            vec![ImageSource {
                kind: "base64".to_string(),
                media_type: "image/png".to_string(),
                data: "abc123".to_string(),
            }],
        )],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let first = build_chat_completion_request(&request, config);
    let second = build_chat_completion_request(&request, config);
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap(),
        "same request + config must build byte-identical payloads every call"
    );
}

#[test]
fn custom_openai_base_url_degrades_images_to_text_placeholder() {
    // `OPENAI_BASE_URL` is an escape hatch to any OpenAI-compatible server. Even
    // though the static OpenAI config supports vision, a non-official base URL
    // must use the same safe default as custom providers so vision-less servers
    // do not hard-400 on `image_url` parts.
    let config = super::request_config_for_base_url(
        OpenAiCompatConfig::openai(),
        "https://deepseek.example/v1",
    );
    assert!(
        !config.supports_vision,
        "custom OpenAI base URLs default vision off"
    );

    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "deepseek-chat".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_with_images(
                "inspect this",
                vec![ImageSource {
                    kind: "base64".to_string(),
                    media_type: "image/png".to_string(),
                    data: "abc123".to_string(),
                }],
            )],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        config,
    );

    let serialized = serde_json::to_string(&payload).unwrap();
    assert!(
        !serialized.contains("image_url"),
        "custom OpenAI base URL must not carry image_url parts: {serialized}"
    );
    let messages = payload["messages"].as_array().unwrap();
    let user_text: Vec<&str> = messages
        .iter()
        .filter(|m| m["role"] == json!("user"))
        .filter_map(|m| m["content"].as_str())
        .collect();
    assert!(
        user_text.iter().any(|t| t.contains("inspect this")),
        "user text preserved: {user_text:?}"
    );
    assert!(
        user_text
            .iter()
            .any(|t| t.contains("image omitted") && t.contains("image/png")),
        "image degraded to a labeled placeholder: {user_text:?}"
    );
}

#[test]
fn official_openai_base_url_keeps_image_url() {
    let config = super::request_config_for_base_url(
        OpenAiCompatConfig::openai(),
        DEFAULT_OPENAI_BASE_URL,
    );
    assert!(config.supports_vision, "official OpenAI keeps vision enabled");

    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "gpt-4o".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_with_images(
                "inspect this",
                vec![ImageSource {
                    kind: "base64".to_string(),
                    media_type: "image/png".to_string(),
                    data: "abc123".to_string(),
                }],
            )],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        config,
    );

    assert_eq!(
        payload["messages"][0]["content"][0]["type"],
        json!("image_url")
    );
}

#[test]
fn vision_capable_custom_provider_keeps_image_url() {
    // A custom endpoint that opts into `supports_vision` still lowers images to
    // the multimodal `image_url` part — the degrade path is gated, not global.
    let mut config =
        OpenAiCompatConfig::from_user("VLM", "https://vlm.example/v1", None, false);
    config.supports_vision = true;

    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "vlm-1".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_with_images(
                "inspect this",
                vec![ImageSource {
                    kind: "base64".to_string(),
                    media_type: "image/png".to_string(),
                    data: "abc123".to_string(),
                }],
            )],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        config,
    );

    assert_eq!(
        payload["messages"][0]["content"][0]["type"],
        json!("image_url")
    );
}

#[test]
fn openai_streaming_requests_include_usage_opt_in() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "gpt-5.6-sol".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_text("hello")],
            system: None,
            tools: None,
            tool_choice: None,
            stream: true,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::openai(),
    );

    assert_eq!(payload["stream_options"], json!({"include_usage": true}));
}

#[test]
fn openai_supported_gpt_models_use_cache_key_without_unverified_retention() {
    for model in [
        "gpt-5.5",
        "gpt-5.5-fast",
        "gpt-5.6-sol",
        "gpt-5.6-terra",
        "gpt-5.6-luna",
        "gpt-5.3-codex-spark",
    ] {
        let payload = build_chat_completion_request(
            &MessageRequest {
                model: model.to_string(),
                max_tokens: 64,
                messages: vec![InputMessage::user_text("dynamic tail")],
                system: Some(crate::types::system_from_string("stable system prefix")),
                tools: None,
                tool_choice: None,
                stream: true,
                thinking: None,
                output_config: None,
                effort: None,
                effort_band_ceiling: None,
            },
            OpenAiCompatConfig::openai(),
        );

        let key = payload["prompt_cache_key"]
            .as_str()
            .expect("prompt cache key should be present");
        assert!(key.starts_with("zo-"), "{model}");
        assert!(key.len() <= 64, "{model}");
        assert!(payload.get("prompt_cache_retention").is_none(), "{model}");
    }
}

#[test]
fn compatible_providers_skip_openai_prompt_cache_controls() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_text("hello")],
            system: Some(crate::types::system_from_string("stable system prefix")),
            tools: None,
            tool_choice: None,
            stream: true,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    assert!(payload.get("prompt_cache_key").is_none());
    assert!(payload.get("prompt_cache_retention").is_none());
}

#[test]
fn xai_streaming_requests_skip_openai_specific_usage_opt_in() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage::user_text("hello")],
            system: None,
            tools: None,
            tool_choice: None,
            stream: true,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    assert!(payload.get("stream_options").is_none());
}

#[test]
fn user_endpoint_config_controls_stream_usage_opt_in() {
    let request = MessageRequest {
        model: "local-model".to_string(),
        max_tokens: 64,
        messages: vec![InputMessage::user_text("hello")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: true,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let usage_enabled =
        OpenAiCompatConfig::from_user("LM Studio", "http://localhost:1234/v1", None, true);
    let payload = build_chat_completion_request(&request, usage_enabled);
    assert_eq!(payload["stream_options"], json!({"include_usage": true}));
    assert_eq!(usage_enabled.provider_name, "LM Studio");
    assert_eq!(usage_enabled.api_key_env, "");
    assert_eq!(usage_enabled.default_base_url, "http://localhost:1234/v1");

    let usage_disabled = OpenAiCompatConfig::from_user(
        "LocalAI",
        "http://localhost:8080/v1",
        Some("LOCALAI_API_KEY"),
        false,
    );
    let payload = build_chat_completion_request(&request, usage_disabled);
    assert!(payload.get("stream_options").is_none());
    assert_eq!(usage_disabled.api_key_env, "LOCALAI_API_KEY");
}

fn effort_request(model: &str, budget_tokens: Option<u32>) -> MessageRequest {
    MessageRequest {
        model: model.to_string(),
        max_tokens: 1234,
        messages: vec![InputMessage::user_text("hi")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: budget_tokens.map(crate::types::ThinkingConfig::enabled),
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    }
}

#[test]
fn reasoning_model_uses_completion_tokens_and_effort() {
    let payload = build_chat_completion_request(
        &effort_request("gpt-5.6-luna", Some(24_000)),
        OpenAiCompatConfig::openai(),
    );
    // Reasoning models reject `max_tokens`; the budget must reach them as
    // `reasoning_effort` + `max_completion_tokens`. The budget fallback uses
    // the same GPT wire projection as explicit effort.
    assert!(payload.get("max_tokens").is_none());
    assert_eq!(payload["max_completion_tokens"], json!(1234));
    assert_eq!(payload["reasoning_effort"], json!("max"));
}

#[test]
fn gpt55_fast_clamps_max_like_gpt55() {
    // `/fast` is a serving-priority signal, not a reasoning-effort ceiling. For
    // legacy GPT families, Max still clamps to xhigh.
    for model in ["gpt-5.5", "gpt-5.5-fast"] {
        let payload = build_chat_completion_request(
            &effort_request(model, Some(24_000)),
            OpenAiCompatConfig::openai(),
        );
        assert_eq!(
            payload["reasoning_effort"],
            json!("xhigh"),
            "{model} should clamp max budgets to xhigh"
        );
        assert_eq!(payload["max_completion_tokens"], json!(1234));
    }
}

#[test]
fn reasoning_model_without_thinking_still_drops_max_tokens() {
    let payload = build_chat_completion_request(
        &effort_request("gpt-5.6-sol", None),
        OpenAiCompatConfig::openai(),
    );
    assert!(payload.get("max_tokens").is_none());
    assert_eq!(payload["max_completion_tokens"], json!(1234));
    assert!(payload.get("reasoning_effort").is_none());
}

#[test]
fn reasoning_model_zero_budget_omits_reasoning_effort() {
    let payload = build_chat_completion_request(
        &effort_request("gpt-5.6-sol", Some(0)),
        OpenAiCompatConfig::openai(),
    );
    assert!(payload.get("max_tokens").is_none());
    assert_eq!(payload["max_completion_tokens"], json!(1234));
    assert!(payload.get("reasoning_effort").is_none());
}

#[test]
fn custom_provider_opt_in_sends_reasoning_effort_for_an_unrecognized_model() {
    // A gateway-served reasoning model matches none of the OpenAI id families
    // `is_reasoning_model` knows, so without the opt-in its requests carried NO
    // effort field at all — `/effort` (and the Smart dynamic band) were inert
    // for it. The opt-in must add `reasoning_effort` WITHOUT switching the
    // token field: `max_completion_tokens` is an OpenAI-reasoning wire fact and
    // a compatible gateway may only accept `max_tokens`.
    let mut config = OpenAiCompatConfig::from_user(
        "agent",
        "https://agentrouter.org/v1",
        Some("ZO_AGENT_API_KEY"),
        false,
    );
    config.supports_reasoning_effort = true;

    let payload = build_chat_completion_request(&effort_request("kimi-k3", Some(24_000)), config);
    assert_eq!(payload["max_tokens"], json!(1234));
    assert!(payload.get("max_completion_tokens").is_none());
    assert_eq!(payload["reasoning_effort"], json!("xhigh"));
}

#[test]
fn custom_provider_opt_in_sends_the_requested_top_rung_to_a_non_openai_model() {
    // DeepSeek maps `xhigh -> high` and `max -> max`; clamping an unknown
    // gateway model to OpenAI's pre-`max` enum sent `xhigh`, so `/effort max`
    // ran at `high`. An OpenAI id behind the same gateway keeps OpenAI's clamp.
    // The pass-through rungs use an id no catalog can know: a machine whose
    // model discovery has learned a real id's levels clamps to those instead.
    let mut config = OpenAiCompatConfig::from_user(
        "agent",
        "https://gateway.example.com/v1",
        Some("ZO_AGENT_API_KEY"),
        false,
    );
    config.supports_reasoning_effort = true;
    for (model, level, expected) in [
        ("deepseek-flash", crate::types::EffortLevel::Max, "max"),
        ("acme-reasoner-1", crate::types::EffortLevel::Max, "max"),
        ("acme-reasoner-1", crate::types::EffortLevel::Ultra, "max"),
        ("acme-reasoner-1", crate::types::EffortLevel::Xhigh, "xhigh"),
        ("acme-reasoner-1", crate::types::EffortLevel::High, "high"),
        ("gpt-5.5", crate::types::EffortLevel::Max, "xhigh"),
    ] {
        let mut request = effort_request(model, None);
        request.effort = Some(level);
        let payload = build_chat_completion_request(&request, config);
        assert_eq!(payload["reasoning_effort"], json!(expected), "{model} at {level:?}");
    }
}

#[test]
fn custom_provider_without_opt_in_still_omits_reasoning_effort() {
    // Default stays off: an endpoint that does not take the field would 400 on
    // it, so the operator must declare the capability.
    let config = OpenAiCompatConfig::from_user(
        "agent",
        "https://agentrouter.org/v1",
        Some("ZO_AGENT_API_KEY"),
        false,
    );
    let payload = build_chat_completion_request(&effort_request("kimi-k3", Some(24_000)), config);
    assert_eq!(payload["max_tokens"], json!(1234));
    assert!(payload.get("reasoning_effort").is_none());
}

#[test]
fn custom_provider_opt_in_resolves_the_dynamic_band_per_request() {
    // The whole point of wiring the field through: on an unrecognized model the
    // band stays a real range instead of collapsing onto one rung, and the
    // per-request difficulty signals actually move the value that ships.
    //
    // The band is exercised at its LOW end, which is where the wire vocabulary
    // can still tell the rungs apart: the OpenAI projection maps everything
    // above `xhigh` (internal `Max`/`Ultra`) onto `"xhigh"`, so a heavy turn's
    // extra rungs are invisible on the wire while a simple turn's downshift is
    // not. That low end is exactly what the Smart complexity floor drives —
    // `Trivial` floors at `low`, `Small` at `medium`
    // (`smart_settings::smart_turn_effort_band_for_complexity`).
    let mut config = OpenAiCompatConfig::from_user(
        "agent",
        "https://agentrouter.org/v1",
        Some("ZO_AGENT_API_KEY"),
        false,
    );
    config.supports_reasoning_effort = true;

    let band = |text: &str, floor| {
        let mut request = effort_request("kimi-k3", None);
        request.messages = vec![InputMessage::user_text(text)];
        request.effort = Some(floor);
        request.effort_band_ceiling = Some(crate::types::EffortLevel::Xhigh);
        build_chat_completion_request(&request, config)["reasoning_effort"].clone()
    };

    // A trivial turn's `low` floor with no difficulty signals ships as `low` —
    // before the band-clamp fix every one of these shipped `high`.
    assert_eq!(band("hi", crate::types::EffortLevel::Low), json!("low"));
    // One signal (heavy intent) steps exactly one rung up from that floor.
    assert_eq!(
        band("이 아키텍처를 분석해줘", crate::types::EffortLevel::Low),
        json!("medium")
    );
    // A saturated turn climbs to the requested ceiling.
    let mut saturated = effort_request("kimi-k3", None);
    saturated.messages = vec![InputMessage::user_text(format!(
        "이 아키텍처를 분석해줘 {}",
        "상세히 ".repeat(300)
    ))];
    saturated.effort = Some(crate::types::EffortLevel::Low);
    saturated.effort_band_ceiling = Some(crate::types::EffortLevel::Xhigh);
    assert_eq!(
        build_chat_completion_request(&saturated, config)["reasoning_effort"],
        json!("xhigh")
    );
}

#[test]
fn non_reasoning_model_keeps_max_tokens_and_no_effort() {
    let payload = build_chat_completion_request(
        &effort_request("gpt-4o", Some(24_000)),
        OpenAiCompatConfig::openai(),
    );
    assert_eq!(payload["max_tokens"], json!(1234));
    assert!(payload.get("max_completion_tokens").is_none());
    assert!(payload.get("reasoning_effort").is_none());
}

#[test]
fn reasoning_effort_maps_zo_tiers() {
    // Budget-derived tiers match the shared fallback thresholds. This
    // budget-only fallback has no Ultra bucket, so every budget at or above
    // the Max threshold (24k) lands in the same internal bucket — which now
    // reaches the wire as `max` on GPT-5.6 and clamps to `xhigh` only on the
    // families that predate the rung.
    assert_eq!(reasoning_effort_for("gpt-5.5", 1_024), "low");
    assert_eq!(reasoning_effort_for("gpt-5.5", 4_096), "medium");
    assert_eq!(reasoning_effort_for("gpt-5.5", 10_000), "high");
    assert_eq!(reasoning_effort_for("gpt-5.5", 16_000), "xhigh");
    assert_eq!(reasoning_effort_for("gpt-5.5", 20_000), "xhigh");
    assert_eq!(reasoning_effort_for("gpt-5.5", 24_000), "xhigh");
    assert_eq!(reasoning_effort_for("gpt-5.5", 32_000), "xhigh");
    // GPT fast is service priority, not a reasoning-effort ceiling; Codex Spark
    // and legacy fast aliases keep the same conservative Max -> xhigh clamp.
    assert_eq!(reasoning_effort_for("gpt-5.6-sol", 16_000), "xhigh");
    assert_eq!(reasoning_effort_for("gpt-5.6-sol", 24_000), "max");
    assert_eq!(reasoning_effort_for("gpt-5.6-terra", 32_000), "max");
    assert_eq!(reasoning_effort_for("gpt-5.6-luna", 32_000), "max");
    assert_eq!(reasoning_effort_for("gpt-5.5-fast", 32_000), "xhigh");
    assert_eq!(reasoning_effort_for("gpt-5.3-codex-spark", 24_000), "xhigh");
}

#[test]
fn reasoning_model_honors_explicit_request_effort() {
    // The headless benchmark path sets request.effort (derived from ZO_EFFORT),
    // which takes priority over the thinking budget (mod.rs: `if let Some(level) =
    // request.effort`). The other effort tests leave effort: None and exercise the
    // budget fallback; this pins the production path → reasoning_effort wire
    // string. `max` is a real GPT-5.6 value; `ultra` never is, so it lands on
    // whatever top rung the model actually exposes.
    for (model, top) in [
        ("gpt-5.5", "xhigh"),
        ("gpt-5.5-fast", "xhigh"),
        ("gpt-5.3-codex-spark", "xhigh"),
        ("gpt-5.6-sol", "max"),
        ("gpt-5.6-terra", "max"),
        ("gpt-5.6-luna", "max"),
    ] {
        for (level, expected) in [
            (crate::types::EffortLevel::Low, "low"),
            (crate::types::EffortLevel::Medium, "medium"),
            (crate::types::EffortLevel::High, "high"),
            (crate::types::EffortLevel::Xhigh, "xhigh"),
            (crate::types::EffortLevel::Max, top),
            (crate::types::EffortLevel::Ultra, top),
        ] {
            let mut req = effort_request(model, Some(24_000));
            req.effort = Some(level);
            let payload = build_chat_completion_request(&req, OpenAiCompatConfig::openai());
            assert_eq!(
                payload["reasoning_effort"],
                json!(expected),
                "{model} request.effort {level:?} should override the thinking budget"
            );
        }
    }
}

#[test]
fn openai_compat_projects_internal_ultra_to_the_model_top_rung() {
    // `ultra` is a ChatGPT product mode, not a wire value — it must land on the
    // model's real ceiling, which is `max` from GPT-5.6 on.
    for (model, expected) in [
        ("gpt-5.6-sol-2026-07-09", "max"),
        ("gpt-5.6-terra@openai", "max"),
        ("gpt-5.6-luna", "max"),
        ("gpt-5.5", "xhigh"),
    ] {
        let mut req = effort_request(model, Some(20_000));
        req.effort = Some(crate::types::EffortLevel::Ultra);
        let payload = build_chat_completion_request(&req, OpenAiCompatConfig::openai());
        assert_eq!(payload["reasoning_effort"], json!(expected), "{model}");
    }
}

#[test]
fn banded_request_projects_resolved_internal_rungs_to_supported_wire_value() {
    // The second OpenAI wire path (API-key/custom OpenAI-compatible providers)
    // must resolve the dynamic ultra band identically to the ChatGPT-
    // subscription path (chatgpt_backend) — no split-brain for a sol reached
    // via a custom provider.
    let mut trivial = effort_request("gpt-5.6-sol", None);
    trivial.effort = Some(crate::types::EffortLevel::Xhigh);
    trivial.effort_band_ceiling = Some(crate::types::EffortLevel::Max);
    let payload = build_chat_completion_request(&trivial, OpenAiCompatConfig::openai());
    assert_eq!(payload["reasoning_effort"], json!("xhigh"));

    let mut heavy = effort_request("gpt-5.6-sol", None);
    heavy.messages = vec![InputMessage::user_text("please refactor this module")];
    heavy.effort = Some(crate::types::EffortLevel::Xhigh);
    heavy.effort_band_ceiling = Some(crate::types::EffortLevel::Max);
    let payload = build_chat_completion_request(&heavy, OpenAiCompatConfig::openai());
    assert_eq!(payload["reasoning_effort"], json!("max"));
}

#[test]
fn banded_request_resolves_the_same_rung_through_chatgpt_backend_and_openai_compat() {
    // Cross-backend parity tripwire: an identical banded MessageRequest must
    // resolve to the same supported wire value whether it travels the ChatGPT-
    // subscription Responses path or the API-key/custom OpenAI-compatible
    // Chat Completions path — both call the ONE shared resolver.
    let cases: &[(&str, &str)] = &[("hi", "xhigh"), ("please refactor this module", "max")];
    for (text, expected) in cases {
        let mut request = effort_request("gpt-5.6-sol", None);
        request.messages = vec![InputMessage::user_text(*text)];
        request.effort = Some(crate::types::EffortLevel::Xhigh);
        request.effort_band_ceiling = Some(crate::types::EffortLevel::Max);

        let responses_body =
            crate::providers::chatgpt_backend::build_responses_request(&request, "i", true);
        let chat_completions_body =
            build_chat_completion_request(&request, OpenAiCompatConfig::openai());

        assert_eq!(responses_body["reasoning"]["effort"], json!(*expected));
        assert_eq!(chat_completions_body["reasoning_effort"], json!(*expected));
        assert_eq!(
            responses_body["reasoning"]["effort"], chat_completions_body["reasoning_effort"],
            "text={text:?} must resolve to the same rung on both wire paths"
        );
    }
}

/// What a Google API key's request names in `"model"`, for `model` asked at
/// `reasoning` — the Google compatible road, as `GOOGLE_API_KEY` reaches it.
fn google_key_body(model: &str, reasoning: crate::types::ReasoningRequest) -> serde_json::Value {
    use crate::types::ReasoningRequest;
    let mut request = effort_request(model, None);
    match reasoning {
        ReasoningRequest::Auto => {}
        ReasoningRequest::BudgetTokens(budget) => {
            request.thinking = Some(crate::types::ThinkingConfig::enabled(budget));
        }
        ReasoningRequest::Effort(level) => request.effort = Some(level),
    }
    build_chat_completion_request(&request, OpenAiCompatConfig::google())
}

/// The Google API key road asks for a model by the id the key's own list
/// (`GET /v1beta/models`) names — never by the Antigravity registry's tier id
/// that the shipped Gemini rows carry as their `wire` (`gemini-3.1-pro-low`,
/// `gemini-pro-agent`, `gemini-3.6-flash-high`). How hard to think rides in
/// `reasoning_effort`, which is that API's own way (t-72047).
#[test]
fn a_google_key_request_names_the_id_the_keys_list_gives_at_every_effort() {
    use crate::providers::tests::{every_reasoning_request, GOOGLE_KEY_LIST_IDS};
    let _lock = env_lock();
    for model in GOOGLE_KEY_LIST_IDS {
        for reasoning in every_reasoning_request() {
            let body = google_key_body(model, reasoning);
            let sent = body["model"].as_str().unwrap_or_default();
            assert!(
                GOOGLE_KEY_LIST_IDS.contains(&sent),
                "{model} at {reasoning:?} sends {sent}, which the key's list does not name"
            );
            assert_eq!(sent, model, "{model} at {reasoning:?} is the id the person picked");
        }
    }
}

/// Dropping the tier from the id must not drop the effort: the key road says it
/// in `reasoning_effort`, to the top rung a Gemini row declares (`high`).
#[test]
fn a_google_key_request_carries_the_effort_as_reasoning_effort() {
    use crate::types::EffortLevel::{High, Low, Max, Medium, Ultra, Xhigh};
    let _lock = env_lock();
    for model in ["gemini-3.1-pro-preview", "gemini-3.6-flash"] {
        for (level, expected) in [
            (Low, "low"),
            (Medium, "medium"),
            (High, "high"),
            (Xhigh, "high"),
            (Max, "high"),
            (Ultra, "high"),
        ] {
            let body = google_key_body(model, crate::types::ReasoningRequest::Effort(level));
            assert_eq!(body["reasoning_effort"], json!(expected), "{model} at {level:?}");
        }
    }
}

/// The OpenAI compatible road keeps the id its catalog row serves a model
/// under: `gpt-5.5` and its dated and priority spellings are all `gpt-5.5` on
/// the wire (t-72047 changes nothing for a row that names no road).
#[test]
fn an_openai_request_keeps_the_wire_id_its_row_declares() {
    let _lock = env_lock();
    for model in ["gpt-5.5", "gpt-5.5-fast", "gpt-5.5-2026-04-23"] {
        let payload = build_chat_completion_request(
            &effort_request(model, Some(10_000)),
            OpenAiCompatConfig::openai(),
        );
        assert_eq!(payload["model"], json!("gpt-5.5"), "{model}");
    }
    let payload = build_chat_completion_request(
        &effort_request("gpt-5.6-sol", Some(10_000)),
        OpenAiCompatConfig::openai(),
    );
    assert_eq!(payload["model"], json!("gpt-5.6-sol"), "an undeclared wire is the selection id");
}

#[test]
fn tool_choice_translation_supports_required_function() {
    assert_eq!(openai_tool_choice(&ToolChoice::Any), json!("required"));
    assert_eq!(
        openai_tool_choice(&ToolChoice::Tool {
            name: "weather".to_string(),
        }),
        json!({"type": "function", "function": {"name": "weather"}})
    );
}

#[test]
fn parses_tool_arguments_fallback() {
    assert_eq!(
        parse_tool_arguments("{\"city\":\"Paris\"}"),
        json!({"city": "Paris"})
    );
    assert_eq!(parse_tool_arguments("not-json"), json!({"raw": "not-json"}));
}

#[test]
fn missing_xai_api_key_is_provider_specific() {
    let _lock = env_lock();
    std::env::remove_var("XAI_API_KEY");
    let error = OpenAiCompatClient::from_env(OpenAiCompatConfig::xai())
        .expect_err("missing key should error");
    assert!(matches!(
        error,
        ApiError::MissingCredentials {
            provider: "xAI",
            ..
        }
    ));
}

#[test]
fn endpoint_builder_accepts_base_urls_and_full_endpoints() {
    assert_eq!(
        chat_completions_endpoint("https://api.x.ai/v1"),
        "https://api.x.ai/v1/chat/completions"
    );
    assert_eq!(
        chat_completions_endpoint("https://api.x.ai/v1/"),
        "https://api.x.ai/v1/chat/completions"
    );
    assert_eq!(
        chat_completions_endpoint("https://api.x.ai/v1/chat/completions"),
        "https://api.x.ai/v1/chat/completions"
    );
}

// `ZO_STREAM_IDLE_TIMEOUT_MS` is process-wide and other modules' tests set it
// too, so these tests serialise on the crate's one env lock.
fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::test_env_lock()
}

#[test]
fn normalizes_stop_reasons() {
    assert_eq!(normalize_finish_reason("stop"), "end_turn");
    assert_eq!(normalize_finish_reason("tool_calls"), "tool_use");
}

#[test]
fn next_sse_frame_preserves_remaining_buffer_for_lf_and_crlf_separators() {
    let mut lf = b"data: one\n\ndata: two\n\n".to_vec();
    let mut scanned = 0;
    assert_eq!(
        next_sse_frame(&mut lf, &mut scanned).as_deref(),
        Some("data: one")
    );
    assert_eq!(String::from_utf8(lf).expect("utf8"), "data: two\n\n");
    assert_eq!(scanned, 0);

    let mut crlf = b"data: one\r\n\r\ndata: two\r\n\r\n".to_vec();
    assert_eq!(
        next_sse_frame(&mut crlf, &mut scanned).as_deref(),
        Some("data: one")
    );
    assert_eq!(String::from_utf8(crlf).expect("utf8"), "data: two\r\n\r\n");
    assert_eq!(scanned, 0);
}

#[test]
fn parse_sse_frame_ignores_comments_and_joins_data_lines() {
    let frame = ": keep-alive\ndata: {\"id\":\"chunk\",\ndata: \"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n";
    let parsed = parse_sse_frame(frame).expect("frame should parse");
    assert!(parsed.is_some());
}

/// GLM / agentrouter-style gateways emit an explicit `null` for empty arrays
/// (`"tool_calls": null`, and even `"choices": null`) instead of omitting the
/// field. `#[serde(default)]` only covers an *absent* field, so before the
/// null-tolerant deserializer the stream aborted with
/// `invalid type: null, expected a sequence`. Both must degrade to empty.
#[test]
fn parse_sse_frame_tolerates_null_arrays_from_openai_compat_gateways() {
    let with_null_tool_calls =
        "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"hi\",\"tool_calls\":null}}]}\n";
    let parsed = parse_sse_frame(with_null_tool_calls)
        .expect("null delta.tool_calls must parse, not abort the stream")
        .expect("frame yields a chunk");
    assert_eq!(parsed.choices.len(), 1);
    assert!(
        parsed.choices[0].delta.tool_calls.is_empty(),
        "null tool_calls must degrade to no tool calls"
    );

    let with_null_choices = "data: {\"id\":\"c1\",\"choices\":null}\n";
    let parsed = parse_sse_frame(with_null_choices)
        .expect("null choices must parse, not abort the stream")
        .expect("frame yields a chunk");
    assert!(
        parsed.choices.is_empty(),
        "null choices must degrade to an empty list"
    );
}

/// Gateways commonly stamp `id` on the first chunk only, or omit it entirely.
/// While `id` was the one required chunk field, such a stream died on the first
/// delta with a "missing field id" JSON error. It must parse and still drive
/// the turn.
#[test]
fn parse_sse_frame_tolerates_chunks_without_an_id() {
    let frame = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n";
    let parsed = parse_sse_frame(frame)
        .expect("a chunk without id must not abort the stream")
        .expect("frame yields a chunk");
    assert!(parsed.id.is_none());

    let mut state = StreamState::new("kimi-k3".to_string());
    let events = state.ingest_chunk(parsed).expect("chunk ingests");
    assert!(
        events.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                delta: ContentBlockDelta::TextDelta { text },
                ..
            }) if text == "hi"
        )),
        "an id-less chunk must still stream its text"
    );
}

/// A gateway that fails after the response headers are out sends
/// `{"error": {...}}` where a chunk belongs. Every chunk field is optional, so
/// without an explicit envelope check the payload would deserialize as an empty
/// chunk and the real failure would be dropped silently.
#[test]
fn parse_sse_frame_surfaces_mid_stream_error_envelopes() {
    let frame = "data: {\"error\":{\"message\":\"upstream is overloaded\",\"type\":\"rate_limit_exceeded\"}}\n";
    let error = parse_sse_frame(frame).expect_err("an error frame must fail the stream");
    assert!(
        matches!(
            &error,
            ApiError::StreamApi { error_type, message, retryable, .. }
                if error_type.as_deref() == Some("rate_limit_exceeded")
                    && message.as_deref() == Some("upstream is overloaded")
                    && *retryable
        ),
        "expected the gateway's own message, got {error:?}"
    );
}

/// Responses-API-shaped errors carry `code` where chat-completions carry
/// `type`, and a non-capacity failure must not be advertised as retryable.
#[test]
fn parse_sse_frame_reads_error_code_when_type_is_absent() {
    let frame = "data: {\"error\":{\"message\":\"context length exceeded\",\"code\":\"context_length_exceeded\"}}\n";
    let error = parse_sse_frame(frame).expect_err("an error frame must fail the stream");
    assert!(
        matches!(
            &error,
            ApiError::StreamApi { error_type, retryable, .. }
                if error_type.as_deref() == Some("context_length_exceeded") && !*retryable
        ),
        "expected code as the error type, got {error:?}"
    );
}

/// The envelope check is guarded by a cheap substring prefilter, so a content
/// delta that merely quotes the word must still parse as ordinary text.
#[test]
fn parse_sse_frame_keeps_content_deltas_that_mention_error() {
    let frame =
        "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"the \\\"error\\\" is here\"}}]}\n";
    let parsed = parse_sse_frame(frame)
        .expect("content quoting the word must not be treated as a failure")
        .expect("frame yields a chunk");
    assert_eq!(parsed.choices.len(), 1);
}

/// The body of an `OpenRouter` 404 whose account settings excluded every
/// endpoint for the model: `code` is a number, and `metadata` names the reason.
const ACCOUNT_SETTINGS_404_BODY: &str = r#"{"error":{"message":"0 endpoints out of 1 requested are available matching your guardrail restrictions and data policy. ZDR violation (account settings): 1 endpoint excluded","code":404,"metadata":{"ineligibility_reasons":[{"reason":"zdr-violation-by-account","configure_url":"https://openrouter.ai/settings/privacy"}],"failed_routing_step":"Filter by Guardrails"}}}"#;

const ACCOUNT_SETTINGS_404_MESSAGE: &str = "0 endpoints out of 1 requested are available matching your guardrail restrictions and data policy. ZDR violation (account settings): 1 endpoint excluded";

#[test]
fn error_envelope_reads_a_numeric_code() {
    let envelope = serde_json::from_str::<super::ErrorEnvelope>(
        r#"{"error":{"message":"No endpoints found for this model.","code":404}}"#,
    )
    .ok();
    assert!(
        envelope.as_ref().is_some_and(|envelope| {
            envelope.error.message.as_deref() == Some("No endpoints found for this model.")
                && envelope.error.code.as_deref() == Some("404")
        }),
        "a numeric code must not lose the envelope, got {envelope:?}"
    );
}

#[test]
fn parse_sse_frame_surfaces_an_error_frame_with_a_numeric_code() {
    let frame = format!("data: {ACCOUNT_SETTINGS_404_BODY}\n");
    let outcome = parse_sse_frame(&frame);
    assert!(
        matches!(
            &outcome,
            Err(ApiError::StreamApi { message, retryable, .. })
                if message.as_deref() == Some(ACCOUNT_SETTINGS_404_MESSAGE) && !*retryable
        ),
        "an error frame with a numeric code must fail the stream with its message, got {outcome:?}"
    );
}

async fn refusal(status: u16, body: &str) -> ApiError {
    let response = http::Response::builder()
        .status(status)
        .body(body.to_string())
        .expect("a test response builds");
    super::expect_success(reqwest::Response::from(response))
        .await
        .expect_err("a non-2xx answer is an error")
}

#[tokio::test]
async fn expect_success_shows_the_message_of_an_error_with_a_numeric_code() {
    let body = r#"{"error":{"message":"No endpoints found for this model.","code":404}}"#;
    let error = refusal(404, body).await;
    assert_eq!(
        error.to_string(),
        "api returned 404 Not Found: No endpoints found for this model."
    );
    assert!(
        matches!(&error, ApiError::Api { body: kept, .. } if kept == body),
        "the raw body stays in the error for logs, got {error:?}"
    );
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn expect_success_turns_an_account_settings_404_into_its_message_and_a_settings_hint() {
    let error = refusal(404, ACCOUNT_SETTINGS_404_BODY).await;
    let text = error.to_string();
    assert!(!text.contains("{\"error\""), "no raw JSON in the line, got {text}");
    assert_eq!(
        text,
        format!(
            "api returned 404 Not Found: {ACCOUNT_SETTINGS_404_MESSAGE}{}The provider excluded \
             every endpoint for this model because of this account's settings (reason: \
             zdr-violation-by-account; routing step: Filter by Guardrails). Its setting is at \
             https://openrouter.ai/settings/privacy — change it there or pick another model.",
            core_types::retry_signal::HINT_SEPARATOR
        )
    );
    assert!(!error.is_retryable());
    let signal = core_types::retry_signal::classify_error_text(&text);
    assert!(!signal.is_retryable() && !signal.is_capacity(), "{signal:?}");
}

#[test]
fn parse_sse_frame_adds_the_settings_hint_to_an_account_settings_frame() {
    let frame = format!("data: {ACCOUNT_SETTINGS_404_BODY}\n");
    let text = parse_sse_frame(&frame)
        .expect_err("an error frame must fail the stream")
        .to_string();
    assert!(
        text.contains(ACCOUNT_SETTINGS_404_MESSAGE)
            && text.contains("https://openrouter.ai/settings/privacy — change it there")
            && !text.contains("{\"error\""),
        "got {text}"
    );
}

#[tokio::test]
async fn the_settings_hint_reads_any_reason_and_https_url_as_given() {
    let body = r#"{"error":{"message":"No allowed endpoint.","code":404,"metadata":{"ineligibility_reasons":[{"reason":"region-not-allowed","configure_url":"https://example.com/account/regions"}]}}}"#;
    let text = refusal(404, body).await.to_string();
    assert!(
        text.ends_with(
            "(reason: region-not-allowed). Its setting is at \
             https://example.com/account/regions — change it there or pick another model."
        ),
        "got {text}"
    );
}

#[tokio::test]
async fn the_settings_hint_leaves_out_a_url_that_is_not_https() {
    let body = r#"{"error":{"message":"No allowed endpoint.","code":404,"metadata":{"ineligibility_reasons":[{"reason":"region-not-allowed","configure_url":"http://example.com/account/regions"}]}}}"#;
    let text = refusal(404, body).await.to_string();
    assert!(
        text.ends_with(
            "(reason: region-not-allowed). Change it in the provider's account settings \
             or pick another model."
        ) && !text.contains("example.com"),
        "got {text}"
    );
}

#[test]
fn sse_parser_large_frame_split_across_many_chunks_parses_once() {
    let big = "x".repeat(512 * 1024);
    let frame =
        format!("data: {{\"id\":\"chunk\",\"choices\":[{{\"delta\":{{\"content\":\"{big}\"}}}}]}}");
    let bytes = frame.as_bytes();
    let mut parser = OpenAiSseParser::new();
    let mut offset = 0;

    while offset < bytes.len() {
        let end = (offset + 1024).min(bytes.len());
        assert!(
            parser
                .push(&bytes[offset..end])
                .expect("partial push")
                .is_empty(),
            "unterminated partial frame must not emit"
        );
        offset = end;
    }

    let events = parser.push(b"\n\n").expect("terminator push");
    assert_eq!(
        events.len(),
        1,
        "frame must parse exactly once after terminator"
    );
    assert_eq!(
        events[0].choices[0].delta.content.as_deref(),
        Some(big.as_str())
    );
}

#[test]
fn sse_parser_separator_split_across_chunks_is_found() {
    let mut parser = OpenAiSseParser::new();
    assert!(
        parser
            .push(b"data: {\"id\":\"chunk\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}")
            .expect("partial")
            .is_empty()
    );
    assert!(parser.push(b"\r").expect("cr").is_empty());
    assert!(parser.push(b"\n").expect("lf").is_empty());
    assert!(parser.push(b"\r").expect("cr").is_empty());

    let events = parser.push(b"\n").expect("terminator");
    assert_eq!(events.len(), 1, "split CRLFCRLF separator must be detected");
    assert_eq!(events[0].choices[0].delta.content.as_deref(), Some("hi"));
}

#[test]
fn sse_parser_rejects_unterminated_frame_past_the_shared_cap() {
    // The parser shares the crate-wide SSE buffer cap via
    // `crate::sse::guard_sse_buffer_push`. A server that streams past the cap
    // without ever emitting a frame separator must be rejected rather than
    // buffered without bound. A single chunk of `cap + 1` bytes (no separator)
    // is the direct oversized case the parser previously had no test for.
    let mut parser = OpenAiSseParser::new();
    let oversized = vec![b'a'; crate::sse::MAX_SSE_BUFFER_BYTES + 1];
    let error = parser
        .push(&oversized)
        .expect_err("an over-cap unterminated frame must be rejected");
    assert!(
        matches!(error, ApiError::InvalidSseFrame(_)),
        "expected InvalidSseFrame, got {error:?}"
    );
}

#[test]
fn sse_parser_accepts_a_frame_that_fills_the_cap_then_terminates() {
    // The boundary the cap+1 rejection sits just past: a payload that brings the
    // retained buffer to exactly the cap, delivered in below-cap chunks and then
    // terminated, must parse — the guard rejects growth *past* the cap, not up to
    // it. Chunks stay under the cap so each individual `push` is admissible.
    let content_len = crate::sse::MAX_SSE_BUFFER_BYTES / 2;
    let big = "y".repeat(content_len);
    let frame =
        format!("data: {{\"id\":\"chunk\",\"choices\":[{{\"delta\":{{\"content\":\"{big}\"}}}}]}}");
    let bytes = frame.as_bytes();
    let mut parser = OpenAiSseParser::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + 64 * 1024).min(bytes.len());
        assert!(
            parser.push(&bytes[offset..end]).expect("partial push").is_empty(),
            "unterminated partial frame must not emit"
        );
        offset = end;
    }
    let events = parser.push(b"\n\n").expect("terminator push");
    assert_eq!(events.len(), 1, "a cap-fitting frame must parse once terminated");
    assert_eq!(events[0].choices[0].delta.content.as_deref(), Some(big.as_str()));
}

#[test]
fn request_translation_flattens_tool_results_without_dropping_order() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "user".to_string(),
                content: vec![InputContentBlock::ToolResult {
                    tool_use_id: "tool_1".to_string(),
                    content: vec![
                        ToolResultContentBlock::Text {
                            text: "line one".to_string(),
                        },
                        ToolResultContentBlock::Json {
                            value: json!({"ok": true}),
                        },
                    ],
                    is_error: false,
                                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    assert_eq!(payload["messages"][0]["role"], json!("tool"));
    assert_eq!(
        payload["messages"][0]["content"],
        json!("line one\n{\"ok\":true}")
    );
}

/// A compatible server says what it read from its cache in
/// `prompt_tokens_details.cached_tokens`, as a part of the prompt it counted.
/// That part is taken off the rest, streamed and at once; one that says nothing
/// about its cache, or says it with a `null`, read nothing from it.
#[test]
fn what_a_server_read_from_its_cache_is_counted_apart_from_the_rest() {
    use super::{ChatCompletionResponse, normalize_response};

    for (said, uncached, cached) in [
        (json!({"prompt_tokens_details": {"cached_tokens": 40}}), 60, 40),
        (json!({"prompt_tokens_details": {"cached_tokens": 100}}), 0, 100),
        (json!({"prompt_tokens_details": {"cached_tokens": 140}}), 0, 100),
        (json!({"prompt_tokens_details": {"cached_tokens": null}}), 100, 0),
        (json!({"prompt_tokens_details": {}}), 100, 0),
        (json!({"prompt_tokens_details": null}), 100, 0),
        (json!({}), 100, 0),
    ] {
        let mut usage = json!({"prompt_tokens": 100, "completion_tokens": 20});
        usage
            .as_object_mut()
            .expect("an object")
            .extend(said.as_object().expect("an object").clone());
        let response: ChatCompletionResponse = serde_json::from_value(json!({
            "id": "resp_1",
            "model": "served-here",
            "choices": [{
                "message": { "role": "assistant", "content": "hi", "tool_calls": [] },
                "finish_reason": "stop"
            }],
            "usage": usage,
        }))
        .expect("valid response");
        let at_once = normalize_response("served-here", response).expect("normalizes").usage;

        let mut state = StreamState::new("served-here".to_string());
        let chunk: ChatCompletionChunk =
            serde_json::from_value(json!({"id": "c1", "choices": [], "usage": usage})).expect("valid chunk");
        state.ingest_chunk(chunk).expect("chunk ingests");

        for counted in [at_once, state.usage.expect("the usage of the stream")] {
            assert_eq!(
                (counted.input_tokens, counted.cache_read_input_tokens, counted.output_tokens),
                (uncached, cached, 20),
                "{said}"
            );
            assert_eq!(counted.total_tokens(), 120, "{said}");
        }
    }
}

#[test]
fn reasoning_content_streams_as_thinking_then_settles_before_answer() {
    // DeepSeek-reasoner streams `reasoning_content` ahead of `content`. It must
    // surface as a Thinking block that settles (closes) the instant the answer
    // begins — never lingering open above live prose.
    let mut state = StreamState::new("deepseek-reasoner".to_string());

    let reasoning_chunk: ChatCompletionChunk = serde_json::from_value(json!({
        "id": "c1",
        "choices": [{ "delta": { "reasoning_content": "Let me think." } }]
    }))
    .unwrap();
    let r_events = state.ingest_chunk(reasoning_chunk).unwrap();
    assert!(
        r_events.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index: OPENAI_REASONING_BLOCK_INDEX,
                content_block: OutputContentBlock::Thinking { .. },
            })
        )),
        "reasoning_content opens a Thinking block: {r_events:?}"
    );
    assert!(
        r_events.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                index: OPENAI_REASONING_BLOCK_INDEX,
                delta: ContentBlockDelta::ThinkingDelta { .. },
            })
        )),
        "reasoning_content emits a thinking delta: {r_events:?}"
    );

    let content_chunk: ChatCompletionChunk = serde_json::from_value(json!({
        "id": "c1",
        "choices": [{ "delta": { "content": "The answer." } }]
    }))
    .unwrap();
    let c_events = state.ingest_chunk(content_chunk).unwrap();
    assert!(
        c_events.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                index: OPENAI_REASONING_BLOCK_INDEX
            })
        )),
        "reasoning block closes when the answer begins: {c_events:?}"
    );
    assert!(
        c_events.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index: 0,
                content_block: OutputContentBlock::Text { .. },
            })
        )),
        "answer text block opens after reasoning: {c_events:?}"
    );

    // A late reasoning delta after the answer started must be dropped (no reopen,
    // no thinking delta) — otherwise the reasoning block height flips above prose.
    let late_chunk: ChatCompletionChunk = serde_json::from_value(json!({
        "id": "c1",
        "choices": [{ "delta": { "reasoning_content": "(stray late thought)" } }]
    }))
    .unwrap();
    let late_events = state.ingest_chunk(late_chunk).unwrap();
    assert!(
        late_events.iter().all(|event| !matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index: OPENAI_REASONING_BLOCK_INDEX,
                ..
            }) | StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                index: OPENAI_REASONING_BLOCK_INDEX,
                ..
            })
        )),
        "late reasoning after the answer must be dropped: {late_events:?}"
    );
}

#[test]
fn plain_content_stream_emits_no_thinking_block() {
    // A non-reasoning provider (gpt-compat / grok) sends no `reasoning_content`,
    // so nothing changes: no Thinking block, just the answer text.
    let mut state = StreamState::new("gpt-4o".to_string());
    let chunk: ChatCompletionChunk = serde_json::from_value(json!({
        "id": "c1",
        "choices": [{ "delta": { "content": "hi" } }]
    }))
    .unwrap();
    let events = state.ingest_chunk(chunk).unwrap();
    assert!(
        events.iter().all(|event| !matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                content_block: OutputContentBlock::Thinking { .. },
                ..
            })
        )),
        "no Thinking block without reasoning_content: {events:?}"
    );
}

// ---------------------------------------------------------------------------
// Mid-stream restart: pre-commit stalls recover; post-commit stalls propagate.
// ---------------------------------------------------------------------------

struct EnvVarGuard {
    key: &'static str,
    original: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: Option<&str>) -> Self {
        let original = std::env::var_os(key);
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
        Self { key, original }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match &self.original {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

fn streaming_request() -> MessageRequest {
    MessageRequest {
        model: "gpt-4o".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hi")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: true,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    }
}


/// A rate limit that lifts long after these retries end is asked once, and its
/// wait goes up with it — in both ways a server words it.
#[tokio::test]
async fn a_rate_limit_longer_than_the_retries_is_asked_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;

    for header in ["retry-after: 600", "retry-after-ms: 600000"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let server_hits = hits.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut conn, _) = listener.accept().await.unwrap();
                read_http_request(&mut conn).await;
                server_hits.fetch_add(1, Ordering::SeqCst);
                let answer = format!(
                    "HTTP/1.1 429 Too Many Requests\r\n{header}\r\nconnection: close\r\ncontent-length: 2\r\n\r\n{{}}"
                );
                conn.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let client = OpenAiCompatClient::new("token", OpenAiCompatConfig::openai())
            .with_base_url(format!("http://{addr}/v1"))
            .with_retry_policy(2, Duration::from_millis(1), Duration::from_millis(1));

        let error = client.stream_message(&streaming_request()).await.expect_err("the server refuses");
        server.abort();

        assert_eq!(error.retry_after(), Some(Duration::from_secs(600)), "{header}: {error}");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "{header}");
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn openai_compat_stalled_precommit_stream_restarts_and_recovers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut scratch = [0u8; 1024];
        let _ = first.read(&mut scratch).await;
        first
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        first.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        let (mut second, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "data: {\"id\":\"c2\",\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
            "data: {\"id\":\"c2\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
            "\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = OpenAiCompatClient::new("token", OpenAiCompatConfig::openai())
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(
            3,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(50),
        );
    let mut stream = client
        .stream_message(&streaming_request())
        .await
        .expect("open stream");

    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("restart should recover") {
        if let StreamEvent::ContentBlockDelta(delta) = &event {
            if let ContentBlockDelta::TextDelta { text: chunk } = &delta.delta {
                text.push_str(chunk);
            }
        }
    }
    server.await.unwrap();

    assert_eq!(text, "recovered");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// A pre-commit `{"error": {...}}` frame must be re-opened, not surfaced.
///
/// This is the sibling of the Anthropic defect: a gateway that dies after the
/// response headers are out sends the error where a chunk belongs, so the failure
/// arrives from the SSE parser rather than the body read — and the parser's `?`
/// used to bypass the restart gate that exists for exactly this case. The lane
/// matters because it is where a quota escape LANDS (gpt-5.6 and every custom
/// provider), so a capacity dip there would have killed the very turn the escape
/// was rescuing.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn openai_compat_precommit_error_frame_restarts_and_recovers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        let mut scratch = [0u8; 1024];
        // First attempt: a capacity error frame on an HTTP 200 stream, before any
        // content — the shape the restart gate is supposed to absorb invisibly.
        let (mut first, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = first.read(&mut scratch).await;
        let error_body =
            "data: {\"error\":{\"message\":\"upstream is overloaded\",\"type\":\"rate_limit_exceeded\"}}\n\n";
        // `connection: close` matters: a COMPLETE response (content-length met)
        // would otherwise go back into reqwest's pool and the re-open would reuse
        // that socket instead of dialing, so the server's next `accept` would never
        // fire and the reopen would stall out its whole budget.
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            error_body.len()
        );
        first.write_all(head.as_bytes()).await.unwrap();
        first.write_all(error_body.as_bytes()).await.unwrap();
        first.flush().await.unwrap();

        let (mut second, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "data: {\"id\":\"c2\",\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
            "data: {\"id\":\"c2\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
            "\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    });

    let client = OpenAiCompatClient::new("token", OpenAiCompatConfig::openai())
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(
            3,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(50),
        );
    let mut stream = client
        .stream_message(&streaming_request())
        .await
        .expect("open stream");

    let mut text = String::new();
    while let Some(event) = stream
        .next_event()
        .await
        .expect("a pre-commit error frame must be re-opened, not surfaced")
    {
        if let StreamEvent::ContentBlockDelta(delta) = &event {
            if let ContentBlockDelta::TextDelta { text: chunk } = &delta.delta {
                text.push_str(chunk);
            }
        }
    }
    server.await.unwrap();

    assert_eq!(text, "recovered");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "the error frame must cost exactly one transparent re-open"
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn openai_compat_restart_budget_exhausted_surfaces_error() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();
    // The server holds each stream open with nothing on it until the test is
    // done: only the client's idle timeout can end a stream, never this side
    // closing first on a loaded machine (l79m3: an EOF came before the timer).
    let (done, finished) = tokio::sync::oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        for _ in 0..2 {
            let (mut conn, _) = listener.accept().await.unwrap();
            server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut scratch = [0u8; 1024];
            let _ = conn.read(&mut scratch).await;
            conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
                .await
                .unwrap();
            conn.flush().await.unwrap();
            held.push(conn);
        }
        let _ = finished.await;
        drop(held);
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = OpenAiCompatClient::new("token", OpenAiCompatConfig::openai())
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(
            1,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(50),
        );
    let mut stream = client
        .stream_message(&streaming_request())
        .await
        .expect("open stream");

    // The server never ends a stream on its own, so each wait is bounded: a
    // broken idle timer or restart must fail this test, not hang it.
    let bound = std::time::Duration::from_secs(10);
    let error = tokio::time::timeout(bound, stream.next_event())
        .await
        .expect("the idle timeout must end the held streams")
        .expect_err("budget exhausted");
    assert!(
        matches!(
            error,
            ApiError::StreamApi { error_type, .. }
                if error_type.as_deref() == Some("stream_idle_timeout")
        ),
        "expected idle-timeout after restart budget exhausted"
    );
    let _ = done.send(());
    tokio::time::timeout(bound, server)
        .await
        .expect("the server must have seen both streams")
        .unwrap();
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// Send one streaming request through a custom provider built from `provider`
/// JSON and return the raw HTTP request bytes the endpoint received.
async fn capture_custom_provider_request(provider: serde_json::Value) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let n = conn.read(&mut buf).await.unwrap();
        let captured = String::from_utf8_lossy(&buf[..n]).into_owned();
        conn.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n\
              data: {\"id\":\"c1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        )
        .await
        .unwrap();
        conn.flush().await.unwrap();
        captured
    });

    let config: super::CustomProviderConfig = serde_json::from_value(provider).unwrap();
    let client = OpenAiCompatClient::new("token", config.to_static_config())
        .with_base_url(format!("http://{addr}/v1"));
    let _ = client
        .stream_message(&streaming_request())
        .await
        .expect("stream opens");
    server.await.unwrap()
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn custom_provider_presents_configured_client_fingerprint() {
    let _guard = env_lock();

    // Named preset resolves to the Codex CLI User-Agent so a gateway that
    // whitelists that client wire image accepts the request.
    let codex = capture_custom_provider_request(json!({
        "name": "AgentRouter",
        "base_url": "http://unused/v1",
        "models": ["gpt-5.6-sol"],
        "requires_auth": false,
        "client_fingerprint": "codex"
    }))
    .await
    .to_ascii_lowercase();
    assert!(
        codex.contains("user-agent: codex_cli_rs/0.144.1 (mac os; arm64)"),
        "codex fingerprint UA missing: {codex}"
    );

    // A raw user_agent overrides the named preset entirely.
    let raw = capture_custom_provider_request(json!({
        "name": "AgentRouter",
        "base_url": "http://unused/v1",
        "models": ["gpt-5.6-sol"],
        "requires_auth": false,
        "client_fingerprint": "codex",
        "user_agent": "claude-cli/9.9.9 (external, cli)"
    }))
    .await
    .to_ascii_lowercase();
    assert!(
        raw.contains("user-agent: claude-cli/9.9.9 (external, cli)"),
        "raw user_agent override missing: {raw}"
    );
    assert!(
        !raw.contains("codex_cli_rs"),
        "raw override must replace the preset UA: {raw}"
    );

    // Extra headers ride along verbatim for gateways that gate on more than UA.
    let headers = capture_custom_provider_request(json!({
        "name": "AgentRouter",
        "base_url": "http://unused/v1",
        "models": ["gpt-5.6-sol"],
        "requires_auth": false,
        "headers": { "X-Client-Id": "codex-desktop" }
    }))
    .await
    .to_ascii_lowercase();
    assert!(
        headers.contains("x-client-id: codex-desktop"),
        "custom header missing: {headers}"
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn openai_compat_committed_stream_propagates_instead_of_restarting() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();
    let (done, finished) = tokio::sync::oneshot::channel::<()>();
    let bound = std::time::Duration::from_secs(10);

    let server = tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut scratch = [0u8; 1024];
        let _ = conn.read(&mut scratch).await;
        conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        conn.write_all(b"data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n")
            .await
            .unwrap();
        conn.flush().await.unwrap();
        // Hold the connection open until the test is done: the test asserts
        // that the IDLE TIMEOUT ends the stream, and a fixed hold raced it —
        // under load the client read "partial" late, the server had already
        // hung up, and EOF arrived where the timeout was expected (600 ms,
        // then 30 s; t-77341).
        let _ = finished.await;
        drop(conn);
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = OpenAiCompatClient::new("token", OpenAiCompatConfig::openai())
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(
            3,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(50),
        );
    let mut stream = client
        .stream_message(&streaming_request())
        .await
        .expect("open stream");

    let mut saw_partial = false;
    while let Some(event) = stream.next_event().await.expect("events before stall ok") {
        if let StreamEvent::ContentBlockDelta(delta) = event {
            if let ContentBlockDelta::TextDelta { text } = delta.delta {
                assert_eq!(text, "partial");
                saw_partial = true;
                break;
            }
        }
    }
    assert!(saw_partial, "stream must surface the committing text delta");
    let error = tokio::time::timeout(bound, stream.next_event())
        .await
        .expect("the idle timeout must end the held stream")
        .expect_err("post-commit error");
    assert!(
        matches!(
            error,
            ApiError::StreamApi { error_type, .. }
                if error_type.as_deref() == Some("stream_idle_timeout")
        ),
        "post-commit idle must propagate"
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    let _ = done.send(());
    tokio::time::timeout(bound, server)
        .await
        .expect("the server must be released")
        .unwrap();
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn openai_compat_restart_reopen_is_bounded_by_the_wallclock_budget() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bound = std::time::Duration::from_secs(10);

    let server = tokio::spawn(async move {
        // First stream opens and goes silent pre-commit.
        let (mut first, _) = listener.accept().await.unwrap();
        let mut scratch = [0u8; 1024];
        let _ = first.read(&mut scratch).await;
        first
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        first.flush().await.unwrap();

        // Reopen: accept the connection but never answer it. Without the
        // remaining-window timeout around the reopen this would park the
        // stream indefinitely (the shared client has no blanket timeout).
        // Both sockets stay open until the test ends this task, so no EOF
        // from this side can beat the restart window on a loaded machine
        // (t-77341).
        let (mut second, _) = listener.accept().await.unwrap();
        let _ = second.read(&mut scratch).await;
        std::future::pending::<()>().await;
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = OpenAiCompatClient::new("token", OpenAiCompatConfig::openai())
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(
            3,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(50),
        );
    let mut stream = client
        .stream_message(&streaming_request())
        .await
        .expect("open stream");
    // Shrink the restart window so the never-answered reopen fails out in
    // test time instead of the production 120s ceiling.
    let window = std::time::Duration::from_millis(500);
    stream.max_restart_wallclock = window;

    let started = std::time::Instant::now();
    let error = tokio::time::timeout(bound, stream.next_event())
        .await
        .expect("the restart window must end the reopen wait")
        .expect_err("reopen must time out");
    let waited = started.elapsed();
    assert!(
        matches!(
            &error,
            ApiError::StreamApi { error_type, .. }
                if error_type.as_deref() == Some("stream_restart_timeout")
        ),
        "expected stream_restart_timeout, got: {error:?}"
    );
    assert!(
        waited < std::time::Duration::from_secs(5),
        "reopen wait must be bounded by the restart window, took {waited:?}"
    );
    // The window is wall clock and opens at the first restart, so the
    // client must have waited all of it out since then. A stall inside it
    // (a paused or starved test process) spends what is left wherever it
    // lands, even before the reopen has connected, so whether the server got
    // to accept the reopen is no part of the bound (t-77484 F1).
    let spent = stream
        .restart_window_start
        .expect("the restart opens the window")
        .elapsed();
    assert!(
        spent >= window,
        "the client gave up on the reopen before its window had passed, {spent:?} after it opened"
    );
    server.abort();
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn openai_compat_restart_fires_the_retry_notice_sink() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        // First stream opens and goes silent pre-commit.
        let (mut first, _) = listener.accept().await.unwrap();
        let mut scratch = [0u8; 1024];
        let _ = first.read(&mut scratch).await;
        first
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        first.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(450)).await;

        // Second stream recovers.
        let (mut second, _) = listener.accept().await.unwrap();
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "data: {\"id\":\"c2\",\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
            "data: {\"id\":\"c2\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
            "\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = OpenAiCompatClient::new("token", OpenAiCompatConfig::openai())
        .with_base_url(format!("http://{addr}/v1"))
        .with_retry_policy(
            3,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(50),
        );
    let notices = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = notices.clone();
    let mut stream = client
        .stream_message(&streaming_request())
        .await
        .expect("open stream")
        .with_retry_notice_callback(move |notice| sink.lock().unwrap().push(notice));

    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("restart should recover") {
        if let StreamEvent::ContentBlockDelta(delta) = &event {
            if let ContentBlockDelta::TextDelta { text: chunk } = &delta.delta {
                text.push_str(chunk);
            }
        }
    }
    server.await.unwrap();
    assert_eq!(text, "recovered");

    let notices = notices.lock().unwrap();
    assert_eq!(
        notices.len(),
        1,
        "exactly one restart must fire exactly one notice"
    );
    assert_eq!(notices[0].attempt, 1);
    assert_eq!(notices[0].max_attempts, 3);
    assert_eq!(
        notices[0].label, "transient provider error",
        "idle timeout classifies as a transient (non-capacity) fault"
    );
}

/// Anthropic reasoning is provider-opaque and must never reach an OpenAI-
/// compatible request: the encoder drops both `thinking` and `redacted_thinking`
/// while keeping the assistant's visible text and tool call.
#[test]
fn thinking_blocks_are_dropped_from_openai_request() {
    let payload = build_chat_completion_request(
        &MessageRequest {
            model: "grok-3".to_string(),
            max_tokens: 64,
            messages: vec![InputMessage {
                role: "assistant".to_string(),
                content: vec![
                    InputContentBlock::Thinking {
                        thinking: "SECRETREASONING_XYZ".to_string(),
                        signature: "THINKSIG_XYZ".to_string(),
                    },
                    InputContentBlock::RedactedThinking {
                        data: "REDACTEDBLOB_XYZ".to_string(),
                    },
                    InputContentBlock::Text {
                        text: "the answer".to_string(),
                        cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "call_1".to_string(),
                        name: "weather".to_string(),
                        input: json!({"city": "SF"}),
                                            cache_control: None,
                    },
                ],
                thought_signature: None,
                reasoning_replay: None,
            }],
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        },
        OpenAiCompatConfig::xai(),
    );

    let serialized = serde_json::to_string(&payload).expect("serialize");
    assert!(
        !serialized.contains("SECRETREASONING_XYZ"),
        "reasoning text leaked to OpenAI: {serialized}"
    );
    assert!(
        !serialized.contains("THINKSIG_XYZ"),
        "thinking signature leaked to OpenAI: {serialized}"
    );
    assert!(
        !serialized.contains("REDACTEDBLOB_XYZ"),
        "redacted thinking leaked to OpenAI: {serialized}"
    );
    // The visible content survives the drop.
    assert!(serialized.contains("the answer"), "{serialized}");
    assert!(serialized.contains("weather"), "{serialized}");
}

#[tokio::test]
async fn a_shared_connections_authentication_header_is_used_for_coding_too() {
    let config: super::CustomProviderConfig = serde_json::from_value(json!({
        "name":"Fixture", "base_url":"https://gateway.example.com/v1", "auth_env":"FIXTURE_KEY", "models":["fixture-model"],
        "connection":{"id":"fixture", "generation":1, "auth":{"header":"X-Fixture-Key", "scheme":null}}
    })).unwrap();
    let client = OpenAiCompatClient::new("fixture-only-value", config.to_static_config());
    let request = client.http.post("https://gateway.example.com/v1/chat/completions");
    let (request, sent) = client.apply_auth(request).await.unwrap();
    let request = request.build().unwrap();
    assert!(sent);
    assert_eq!(request.headers().get("x-fixture-key").unwrap(), "fixture-only-value");
    assert!(!request.headers().contains_key("authorization"));
}

static BOUND_FIXTURE_KEY: Mutex<&'static str> = Mutex::new("initial-fixture");
fn bound_fixture_key(_service: &str) -> crate::providers::KeychainAnswer {
    crate::providers::KeychainAnswer::Found(BOUND_FIXTURE_KEY.lock().unwrap().to_string())
}

#[test]
fn a_bound_client_captures_a_fresh_key_only_for_the_same_saved_route() {
    let _lock = crate::test_env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let home = tempfile::tempdir().unwrap();
    let _home = EnvVarGuard::set("ZO_CONFIG_HOME", Some(home.path().to_str().unwrap()));
    let _key = EnvVarGuard::set("ZO_TEST_BOUND_KEY", None);
    crate::providers::forget_adopted_launch_keys_for_test();
    crate::providers::install_window_keychain(crate::providers::WindowKeyNames::Prefix("ZO_TEST_BOUND_".to_string()),"fixture.bound.",bound_fixture_key);
    let mut row = json!({"name":"Fixture", "base_url":"https://gateway.example.com/v1", "auth_env":"ZO_TEST_BOUND_KEY", "requires_auth":true,"models":["fixture-model"],"connection":{"id":"bound-fixture","generation":1}});
    let path = home.path().join("settings.json");
    std::fs::write(&path,json!({"providers":[row.clone()]}).to_string()).unwrap();
    let config: super::CustomProviderConfig = serde_json::from_value(row.clone()).unwrap();
    let config = config.to_static_config();
    *BOUND_FIXTURE_KEY.lock().unwrap() = "initial-fixture";
    assert_eq!(crate::providers::read_env_non_empty("ZO_TEST_BOUND_KEY").unwrap().as_deref(),Some("initial-fixture"));
    let first = OpenAiCompatClient::from_env(config).unwrap();
    *BOUND_FIXTURE_KEY.lock().unwrap() = "rotated-fixture";
    let second = OpenAiCompatClient::from_env(config).unwrap();
    assert!(first.speaks_with_bearer("initial-fixture"),"a running request must keep its endpoint/key pair");
    assert!(second.speaks_with_bearer("rotated-fixture"),"a new client used the adopted stale key");
    row["base_url"] = json!("https://different.example.com/v1");
    std::fs::write(&path,json!({"providers":[row]}).to_string()).unwrap();
    assert!(matches!(OpenAiCompatClient::from_env(config),Err(ApiError::ConnectionChanged)),"an old endpoint was allowed to capture the new saved credential");
    crate::providers::forget_adopted_launch_keys_for_test();
}

/// zo's one tool list reaches a Chat Completions model as written: every
/// portable schema keyword survives as `parameters` (t-96186).
#[test]
fn a_tool_reaches_chat_completions_with_every_portable_keyword_as_written() {
    let tool = ToolDefinition {
        name: "Read".to_string(),
        description: Some("Read a file.".to_string()),
        input_schema: crate::tool_schema::every_portable_keyword(),
    };
    let wire = openai_tool_definition(&tool);
    assert_eq!(wire["function"]["name"], "Read");
    assert_eq!(
        wire["function"]["parameters"],
        crate::tool_schema::every_portable_keyword()
    );
}

/// A step of `calls`, as the runtime hands an assistant message to this wire.
fn calling(calls: &[&str], signature: Option<&str>) -> InputMessage {
    InputMessage {
        role: "assistant".to_string(),
        content: calls
            .iter()
            .map(|id| InputContentBlock::ToolUse {
                id: (*id).to_string(),
                name: "read_file".to_string(),
                input: json!({}),
                cache_control: None,
            })
            .collect(),
        thought_signature: signature.map(str::to_string),
        reasoning_replay: None,
    }
}

/// On Google's own address each step's first tool call carries the step's
/// signature, or the documented stand-in for a call another model made. No
/// other address is sent the field.
#[test]
fn a_tool_step_goes_back_to_google_with_its_signature() {
    let mut request = effort_request("gemini-3.8-flash", None);
    request.messages = vec![
        InputMessage::user_text("look"),
        calling(&["a1", "a2"], Some("SIG_A")),
        InputMessage::user_tool_result("a1", "one", false),
        InputMessage::user_tool_result("a2", "two", false),
        calling(&["b1"], None),
        InputMessage::user_tool_result("b1", "three", false),
        // What a zo up to 1.1.226 stored for a parallel group.
        calling(&["c1", "c2"], Some(r#"["SIG_C",null]"#)),
        InputMessage::user_tool_result("c1", "four", false),
        InputMessage::user_tool_result("c2", "five", false),
    ];
    let sent = |base_url: &str| {
        let (_, body) = OpenAiCompatClient::new("fixture", OpenAiCompatConfig::google())
            .with_base_url(base_url)
            .request_body(&request, None, super::Wire::Chat, None);
        body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .filter_map(|message| message["tool_calls"].as_array())
            .flatten()
            .map(|call| {
                (
                    call["id"].as_str().unwrap_or_default().to_string(),
                    call.pointer("/extra_content/google/thought_signature")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                )
            })
            .collect::<Vec<_>>()
    };
    let step = |id: &str, signature: Option<&str>| (id.to_string(), signature.map(str::to_string));

    assert_eq!(
        sent(super::DEFAULT_GOOGLE_BASE_URL),
        [
            step("a1", Some("SIG_A")),
            step("a2", None),
            step("b1", Some("skip_thought_signature_validator")),
            step("c1", Some("skip_thought_signature_validator")),
            step("c2", None),
        ]
    );
    assert_eq!(
        sent("https://gateway.example.com/v1"),
        ["a1", "a2", "b1", "c1", "c2"].map(|id| step(id, None))
    );
}

/// Every streamed call keeps its own arguments, however the server tells the
/// pieces of one call from those of another.
#[test]
fn parallel_calls_in_a_stream_stay_apart() {
    fn calls(pieces: &[Value]) -> Vec<(String, String)> {
        let mut state = StreamState::new("gemini-3.8-flash".to_string());
        let mut calls = BTreeMap::<u32, (String, String)>::new();
        for piece in pieces {
            let chunk: ChatCompletionChunk =
                serde_json::from_value(json!({ "id": "c1", "choices": [{ "delta": { "tool_calls": [piece] } }] }))
                    .expect("valid chunk");
            for event in state.ingest_chunk(chunk).expect("chunk ingests") {
                match event {
                    StreamEvent::ContentBlockStart(start) => {
                        if let OutputContentBlock::ToolUse { id, .. } = start.content_block {
                            calls.insert(start.index, (id, String::new()));
                        }
                    }
                    StreamEvent::ContentBlockDelta(delta) => {
                        if let ContentBlockDelta::InputJsonDelta { partial_json } = delta.delta {
                            calls.get_mut(&delta.index).expect("a started call").1.push_str(&partial_json);
                        }
                    }
                    _ => {}
                }
            }
        }
        calls.into_values().collect()
    }
    let open = |id: &str, arguments: &str| json!({ "id": id, "function": { "name": "get_weather", "arguments": arguments } });
    let more = |arguments: &str| json!({ "function": { "arguments": arguments } });
    let at = |index: u32, mut piece: Value| {
        piece["index"] = json!(index);
        piece
    };
    let two = [("a", r#"{"city":"Paris"}"#), ("b", r#"{"city":"Tokyo"}"#)]
        .map(|(id, arguments)| (id.to_string(), arguments.to_string()));

    // Google: whole calls without an index.
    assert_eq!(calls(&[open("a", &two[0].1), open("b", &two[1].1)]), two);
    // The same in pieces: one without an id goes to the call that is open.
    let pieces = [open("a", ""), more(&two[0].1), open("b", r#"{"city":"#), more(r#""Tokyo"}"#)];
    assert_eq!(calls(&pieces), two);
    // Ollama: every call at the same index.
    assert_eq!(calls(&[at(0, open("a", &two[0].1)), at(0, open("b", &two[1].1))]), two);
    // OpenAI: by index, the pieces interleaved.
    let pieces = [
        at(0, open("a", "")),
        at(1, open("b", "")),
        at(0, more(r#"{"city":"#)),
        at(1, more(r#"{"city":"#)),
        at(0, more(r#""Paris"}"#)),
        at(1, more(r#""Tokyo"}"#)),
    ];
    assert_eq!(calls(&pieces), two);
    // An id made up for every piece does not cut a call in two.
    let mut renamed = at(0, more(&two[0].1));
    renamed["id"] = json!("other");
    assert_eq!(calls(&[at(0, open("a", "")), renamed]), two[..1]);
}

/// The signature beside a step's first tool call is kept, whether the answer
/// came at once or as a stream.
#[test]
fn the_signature_beside_a_tool_call_is_read() {
    use super::{ChatCompletionResponse, normalize_response};

    let signed = json!({ "google": { "thought_signature": "SIG_A" } });
    let response: ChatCompletionResponse = serde_json::from_value(json!({
        "id": "r1",
        "model": "gemini-3.8-flash",
        "choices": [{
            "message": { "role": "assistant", "content": null, "tool_calls": [
                { "id": "a1", "extra_content": signed, "function": { "name": "read_file", "arguments": "{}" } },
                { "id": "a2", "function": { "name": "read_file", "arguments": "{}" } },
            ]},
            "finish_reason": "tool_calls",
        }],
    }))
    .expect("valid response");
    let at_once = normalize_response("gemini-3.8-flash", response).expect("normalizes");
    assert_eq!(at_once.thought_signature.as_deref(), Some("SIG_A"));

    let mut state = StreamState::new("gemini-3.8-flash".to_string());
    for call in [
        json!({ "index": 0, "id": "a1", "extra_content": signed, "function": { "name": "read_file", "arguments": "{}" } }),
        json!({ "index": 1, "id": "a2", "extra_content": null, "function": { "name": "read_file", "arguments": "{}" } }),
    ] {
        let chunk: ChatCompletionChunk =
            serde_json::from_value(json!({ "id": "c1", "choices": [{ "delta": { "tool_calls": [call] } }] }))
                .expect("valid chunk");
        state.ingest_chunk(chunk).expect("chunk ingests");
    }
    let closing = state.finish().expect("finishes");
    assert!(
        closing.iter().any(|event| matches!(
            event,
            StreamEvent::MessageDelta(delta) if delta.delta.thought_signature.as_deref() == Some("SIG_A")
        )),
        "{closing:?}"
    );
}
