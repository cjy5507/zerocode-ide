use super::{
    ResponsesSseParser, ResponsesStreamState, build_responses_request, completed_response_from_sse,
    build_responses_request_for_session, cache_reasoning_for_call, crosses_restart_commit_boundary,
    de_escalated_effort, deescalated_recovery_request, parse_responses_response, reasoning_effort,
    reasoning_for_call, reasoning_replay_from_output, remove_reasoning_for_call, responses_tool,
};
use crate::providers::should_restart;
use crate::error::ApiError;
use crate::types::{
    ContentBlockDelta, ContentBlockDeltaEvent, EffortLevel, ContentBlockStopEvent, ImageSource,
    InputContentBlock, InputMessage, MessageRequest, OutputContentBlock, StreamEvent, SystemBlock,
    ThinkingConfig, ToolChoice, ToolDefinition,
};
use serde_json::json;

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::test_env_lock()
}

fn request(
    messages: Vec<InputMessage>,
    tools: Option<Vec<ToolDefinition>>,
    thinking: Option<ThinkingConfig>,
) -> MessageRequest {
    MessageRequest {
        model: "gpt-5.6-sol".into(),
        max_tokens: 1000,
        messages,
        system: None,
        tools,
        tool_choice: None,
        stream: true,
        thinking,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    }
}

#[test]
fn builds_responses_shape_with_instructions_and_store_false() {
    let body = build_responses_request(
        &request(vec![InputMessage::user_text("hi")], None, None),
        "be helpful",
        true,
    );
    assert_eq!(body["model"], json!("gpt-5.6-sol"));
    assert_eq!(body["instructions"], json!("be helpful"));
    assert_eq!(body["store"], json!(false));
    assert_eq!(body["stream"], json!(true));
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    // The Codex backend rejects any request-side output-token cap with a 400
    // `Unsupported parameter: max_output_tokens`, so neither the Responses name
    // nor the Chat Completions name may appear in the payload.
    assert!(
        body.get("max_output_tokens").is_none(),
        "Codex backend rejects max_output_tokens with 400; it must not be sent"
    );
    assert!(
        body.get("max_completion_tokens").is_none(),
        "Codex backend takes no output-token cap; max_completion_tokens is Chat Completions only"
    );
    assert!(
        body.get("max_tokens").is_none(),
        "Codex backend takes no output-token cap; max_tokens must not be sent"
    );
    assert_eq!(body["input"][0]["type"], json!("message"));
    assert_eq!(body["input"][0]["role"], json!("user"));
    assert_eq!(body["input"][0]["content"][0]["type"], json!("input_text"));
    assert_eq!(body["input"][0]["content"][0]["text"], json!("hi"));
    let key = body["prompt_cache_key"]
        .as_str()
        .expect("prompt cache key should be present");
    assert!(key.starts_with("zo-"));
    assert!(key.len() <= 64);
}

#[test]
fn gpt55_responses_request_uses_cache_key_without_unsupported_retention() {
    let body = build_responses_request(&request_with_model("gpt-5.5", None), "i", true);
    assert!(body.get("prompt_cache_key").is_some());
    assert!(body.get("prompt_cache_retention").is_none());
}

#[test]
fn prompt_cache_key_uses_stable_system_prefix_not_dynamic_tail() {
    let mut base = request_with_model("gpt-5.5", None);
    base.system = Some(vec![
        SystemBlock::text("stable identity"),
        SystemBlock::text("dynamic cwd /tmp/a"),
    ]);
    let mut changed_tail = base.clone();
    changed_tail.system = Some(vec![
        SystemBlock::text("stable identity"),
        SystemBlock::text("dynamic cwd /tmp/b"),
    ]);
    let mut changed_prefix = base.clone();
    changed_prefix.system = Some(vec![
        SystemBlock::text("different identity"),
        SystemBlock::text("dynamic cwd /tmp/a"),
    ]);

    let base_key = build_responses_request(&base, "i", true)["prompt_cache_key"].clone();
    let tail_key = build_responses_request(&changed_tail, "i", true)["prompt_cache_key"].clone();
    let prefix_key =
        build_responses_request(&changed_prefix, "i", true)["prompt_cache_key"].clone();

    assert_eq!(
        base_key, tail_key,
        "session-specific system tail must not fragment the GPT prompt cache key"
    );
    assert_ne!(
        base_key, prefix_key,
        "stable system prefix must still participate in the GPT prompt cache key"
    );
}

#[test]
fn prompt_cache_key_is_stable_within_session() {
    let first = request_with_model("gpt-5.6-sol", None);
    let mut next = first.clone();
    next.messages.push(InputMessage::user_text("next turn"));

    let first_key = build_responses_request_for_session(&first, "i", true, "session-a")
        ["prompt_cache_key"]
        .clone();
    let next_key = build_responses_request_for_session(&next, "i", true, "session-a")
        ["prompt_cache_key"]
        .clone();

    assert_eq!(first_key, next_key);
}

#[test]
fn prompt_cache_key_differs_across_sessions() {
    let request = request_with_model("gpt-5.6-sol", None);
    let first = build_responses_request_for_session(&request, "i", true, "session-a")
        ["prompt_cache_key"]
        .clone();
    let second = build_responses_request_for_session(&request, "i", true, "session-b")
        ["prompt_cache_key"]
        .clone();

    assert_ne!(first, second);
}

#[test]
fn empty_session_prompt_cache_key_matches_wrapper_key() {
    let request = request_with_model("gpt-5.6-sol", None);
    let wrapper_key = build_responses_request(&request, "i", true)["prompt_cache_key"].clone();
    let empty_session_key = build_responses_request_for_session(&request, "i", true, "")
        ["prompt_cache_key"]
        .clone();

    assert_eq!(empty_session_key, wrapper_key);
}

/// A rebuilt client (fresh random wire session id) with the same pinned cache
/// scope must resolve the same scope — model swaps and OAuth rotations
/// rebuild the client, and the provider cache key must not roll with them.
#[test]
fn cache_scope_pins_across_client_rebuilds() {
    let first = super::ChatGptBackendClient::new("t", None).with_cache_scope("session-1");
    let rebuilt = super::ChatGptBackendClient::new("t", None).with_cache_scope("session-1");
    assert_eq!(first.cache_scope(), "session-1");
    assert_eq!(first.cache_scope(), rebuilt.cache_scope());
    assert_eq!(first.pinned_cache_scope(), Some("session-1"));

    // Unpinned clients fall back to their per-instance wire session id.
    let bare = super::ChatGptBackendClient::new("t", None);
    assert_eq!(bare.pinned_cache_scope(), None);
    assert_eq!(bare.cache_scope(), bare.session_id);

    // An empty scope is "no scope", not a shared "" bucket.
    let empty = super::ChatGptBackendClient::new("t", None).with_cache_scope("");
    assert_eq!(empty.pinned_cache_scope(), None);

    // A request beside the turn reads what the turn sent under that key, over
    // a session and a connection of its own.
    for client in [first, bare] {
        let beside = client.beside_turn();
        assert_eq!(beside.cache_scope(), client.cache_scope());
        assert_ne!(beside.session_id, client.session_id);
        assert!(!std::sync::Arc::ptr_eq(&beside.held, &client.held));
    }
}

/// Two conversation streams sharing one session id (a fanout spawn re-stamps
/// its requests with the parent's session id) must land on distinct cache
/// keys, keyed by their distinct opening user messages — otherwise every
/// concurrent agent competes for one provider cache shard and evicts the
/// others' prefixes (observed live 07-20: sol cache reads pinned at the ~12k
/// shared system prefix across 400+ interleaved spawn requests).
#[test]
fn prompt_cache_key_differs_across_conversation_streams_in_one_session() {
    let main = request_with_model("gpt-5.6-sol", None);
    let mut spawn = main.clone();
    spawn.messages = vec![InputMessage::user_text("spawn task: audit crates/api")];

    let main_key = build_responses_request_for_session(&main, "i", true, "session-a")
        ["prompt_cache_key"]
        .clone();
    let spawn_key = build_responses_request_for_session(&spawn, "i", true, "session-a")
        ["prompt_cache_key"]
        .clone();

    assert_ne!(main_key, spawn_key);
}

#[test]
fn supported_responses_models_skip_unverified_prompt_cache_retention() {
    for model in [
        "gpt-5.5",
        "gpt-5.5-fast",
        "gpt-5.6-sol",
        "gpt-5.6-terra",
        "gpt-5.6-luna",
        "gpt-5.3-codex-spark",
    ] {
        let body = build_responses_request(&request_with_model(model, None), "i", true);
        assert!(body.get("max_output_tokens").is_none(), "{model}");
        assert!(body.get("max_completion_tokens").is_none(), "{model}");
        assert!(body.get("prompt_cache_key").is_some(), "{model}");
        assert!(body.get("prompt_cache_retention").is_none(), "{model}");
    }
}

#[test]
fn preserves_user_image_blocks_in_responses_input() {
    let body = build_responses_request(
        &request(
            vec![InputMessage::user_with_images(
                "what is in this image?",
                vec![ImageSource {
                    kind: "base64".into(),
                    media_type: "image/png".into(),
                    data: "abc123".into(),
                }],
            )],
            None,
            None,
        ),
        "i",
        false,
    );

    assert_eq!(body["input"][0]["type"], json!("message"));
    assert_eq!(body["input"][0]["role"], json!("user"));
    assert_eq!(body["input"][0]["content"][0]["type"], json!("input_image"));
    assert_eq!(
        body["input"][0]["content"][0]["image_url"],
        json!("data:image/png;base64,abc123")
    );
    assert_eq!(body["input"][0]["content"][0]["detail"], json!("auto"));
    assert_eq!(body["input"][0]["content"][1]["type"], json!("input_text"));
    assert_eq!(
        body["input"][0]["content"][1]["text"],
        json!("what is in this image?")
    );
}

#[test]
fn degrades_user_image_blocks_for_vision_less_model() {
    let mut req = request(
        vec![InputMessage::user_with_images(
            "what is in this image?",
            vec![ImageSource {
                kind: "base64".into(),
                media_type: "image/png".into(),
                data: "abc123".into(),
            }],
        )],
        None,
        None,
    );
    req.model = "gpt-5.3-codex-spark".into();
    let body = build_responses_request(&req, "i", false);

    assert_eq!(body["input"][0]["type"], json!("message"));
    assert_eq!(body["input"][0]["role"], json!("user"));
    assert_eq!(body["input"][0]["content"][0]["type"], json!("input_text"));
    let placeholder = body["input"][0]["content"][0]["text"]
        .as_str()
        .expect("text content");
    assert!(
        placeholder.contains("[image omitted: image/png not sent because this model does not accept images]"),
        "expected placeholder, got: {placeholder}"
    );
    assert_eq!(body["input"][0]["content"][1]["type"], json!("input_text"));
    assert_eq!(
        body["input"][0]["content"][1]["text"],
        json!("what is in this image?")
    );
    // Ensure no input_image exists anywhere in input items
    let serialized = body["input"].to_string();
    assert!(
        !serialized.contains("input_image"),
        "vision-less model must not emit input_image: {serialized}"
    );
}

#[test]
fn translates_tool_use_and_result_to_function_call_items() {
    let assistant = InputMessage {
        role: "assistant".into(),
        content: vec![InputContentBlock::ToolUse {
            id: "call_1".into(),
            name: "read".into(),
            input: json!({ "path": "x" }),
                    cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: None,
    };
    let user_result = InputMessage {
        role: "user".into(),
        content: vec![InputContentBlock::ToolResult {
            tool_use_id: "call_1".into(),
            content: vec![crate::types::ToolResultContentBlock::Text {
                text: "data".into(),
            }],
            is_error: false,
                    cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: None,
    };
    let body = build_responses_request(
        &request(vec![assistant, user_result], None, None),
        "i",
        false,
    );
    assert_eq!(body["input"][0]["type"], json!("function_call"));
    assert_eq!(body["input"][0]["call_id"], json!("call_1"));
    assert_eq!(body["input"][0]["name"], json!("read"));
    assert_eq!(body["input"][0]["arguments"], json!("{\"path\":\"x\"}"));
    assert_eq!(body["input"][1]["type"], json!("function_call_output"));
    assert_eq!(body["input"][1]["call_id"], json!("call_1"));
    assert_eq!(body["input"][1]["output"], json!("data"));
}

/// An assistant turn's text blocks reach the Responses input a blank line
/// apart, never glued: glued, each carried passport's last line ran into the
/// next label (`**T1**[earlier reasoning]`), and gpt-6.1-sol answered in that
/// shape (2026-11-09). An empty block adds no gap.
#[test]
fn an_assistant_turns_text_blocks_reach_the_input_a_blank_line_apart() {
    let text = |value: &str| InputContentBlock::Text {
        text: value.into(),
        cache_control: None,
    };
    let assistant = InputMessage {
        role: "assistant".into(),
        content: vec![
            text("[earlier reasoning]\n**Checking the budget**"),
            text(""),
            text("Reading the file."),
        ],
        thought_signature: None,
        reasoning_replay: None,
    };
    let body = build_responses_request(&request(vec![assistant], None, None), "i", false);
    assert_eq!(
        body["input"][0]["content"][0]["text"],
        json!("[earlier reasoning]\n**Checking the budget**\n\nReading the file.")
    );
}

// end-to-end responses-ordering test; body exceeds the 100-line lint threshold
#[allow(clippy::too_many_lines)]
#[test]
fn mixed_assistant_text_tool_calls_and_outputs_keep_responses_order() {
    cache_reasoning_for_call(
        "",
        "call_order_b",
        vec![json!({
            "type": "reasoning",
            "id": "rs_order_b",
            "encrypted_content": "OPAQUE-ORDER-B"
        })],
    );
    let body = build_responses_request(
        &request(
            vec![
                InputMessage {
                    role: "assistant".into(),
                    content: vec![
                        InputContentBlock::Text {
                            text: "I'll inspect then search.".into(),
                            cache_control: None,
                        },
                        InputContentBlock::ToolUse {
                            id: "call_order_a".into(),
                            name: "read_file".into(),
                            input: json!({"path": "a.rs"}),
                                                    cache_control: None,
                        },
                        InputContentBlock::ToolUse {
                            id: "call_order_b".into(),
                            name: "grep_search".into(),
                            input: json!({"pattern": "TODO"}),
                                                    cache_control: None,
                        },
                    ],
                    thought_signature: None,
                    reasoning_replay: None,
                },
                InputMessage {
                    role: "user".into(),
                    content: vec![InputContentBlock::ToolResult {
                        tool_use_id: "call_order_a".into(),
                        content: vec![crate::types::ToolResultContentBlock::Text {
                            text: "file text".into(),
                        }],
                        is_error: false,
                                            cache_control: None,
                    }],
                    thought_signature: None,
                    reasoning_replay: None,
                },
                InputMessage {
                    role: "user".into(),
                    content: vec![InputContentBlock::ToolResult {
                        tool_use_id: "call_order_b".into(),
                        content: vec![
                            crate::types::ToolResultContentBlock::Json {
                                value: json!({"matches": 2}),
                            },
                            crate::types::ToolResultContentBlock::Image {
                                source: ImageSource {
                                    kind: "base64".into(),
                                    media_type: "image/png".into(),
                                    data: "abc123".into(),
                                },
                            },
                        ],
                        is_error: true,
                                            cache_control: None,
                    }],
                    thought_signature: None,
                    reasoning_replay: None,
                },
            ],
            None,
            None,
        ),
        "i",
        false,
    );

    let input = body["input"].as_array().expect("input array");
    assert_eq!(input[0]["type"], json!("message"));
    assert_eq!(input[0]["role"], json!("assistant"));
    assert_eq!(
        input[0]["content"][0]["text"],
        json!("I'll inspect then search.")
    );
    assert_eq!(input[1]["type"], json!("function_call"));
    assert_eq!(input[1]["call_id"], json!("call_order_a"));
    assert_eq!(input[1]["name"], json!("read_file"));
    assert_eq!(input[1]["arguments"], json!("{\"path\":\"a.rs\"}"));
    assert_eq!(input[2]["type"], json!("reasoning"));
    assert_eq!(input[2]["encrypted_content"], json!("OPAQUE-ORDER-B"));
    assert_eq!(input[3]["type"], json!("function_call"));
    assert_eq!(input[3]["call_id"], json!("call_order_b"));
    assert_eq!(input[3]["arguments"], json!("{\"pattern\":\"TODO\"}"));
    assert_eq!(input[4]["type"], json!("function_call_output"));
    assert_eq!(input[4]["call_id"], json!("call_order_a"));
    assert_eq!(input[4]["output"], json!("file text"));
    assert_eq!(input[5]["type"], json!("function_call_output"));
    assert_eq!(input[5]["call_id"], json!("call_order_b"));
    assert_eq!(
        input[5]["output"],
        json!("{\"matches\":2}\n[image image/png]")
    );

    remove_reasoning_for_call("", "call_order_b");
}

#[test]
fn tools_and_reasoning_attached() {
    let body = build_responses_request(
        &request(
            vec![InputMessage::user_text("hi")],
            Some(vec![ToolDefinition {
                name: "read".into(),
                description: Some("Read a file".into()),
                input_schema: json!({ "type": "object" }),
            }]),
            Some(ThinkingConfig::enabled(8000)),
        ),
        "i",
        true,
    );
    assert_eq!(body["tools"][0]["type"], json!("function"));
    assert_eq!(body["tools"][0]["name"], json!("read"));
    assert_eq!(body["tool_choice"], json!("auto"));
    assert_eq!(body["reasoning"]["effort"], json!("high"));
    assert_eq!(body["reasoning"]["summary"], json!("auto"));
}

#[test]
fn forced_tool_choice_is_honored_in_responses_request() {
    let tools = Some(vec![ToolDefinition {
        name: "StructuredOutput".into(),
        description: Some("emit structured output".into()),
        input_schema: json!({ "type": "object" }),
    }]);
    // A workflow sub-agent forcing a named function must reach the Responses
    // API in its flat `{type,name}` form, not the silently-weakened "auto"
    // (BUG-R16).
    let mut req = request(vec![InputMessage::user_text("hi")], tools.clone(), None);
    req.tool_choice = Some(ToolChoice::Tool {
        name: "StructuredOutput".into(),
    });
    let body = build_responses_request(&req, "i", true);
    assert_eq!(
        body["tool_choice"],
        json!({ "type": "function", "name": "StructuredOutput" })
    );

    // `Any` maps to the Responses "required" mode; absent tool_choice stays "auto".
    let mut req_any = request(vec![InputMessage::user_text("hi")], tools, None);
    req_any.tool_choice = Some(ToolChoice::Any);
    let body_any = build_responses_request(&req_any, "i", true);
    assert_eq!(body_any["tool_choice"], json!("required"));
}

fn request_with_model(model: &str, budget: Option<u32>) -> MessageRequest {
    MessageRequest {
        model: model.into(),
        max_tokens: 1000,
        messages: vec![InputMessage::user_text("hi")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: true,
        thinking: budget.map(ThinkingConfig::enabled),
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    }
}

#[test]
fn explicit_request_effort_drives_responses_reasoning_effort() {
    // zo_gpt's headless wire: build_message_request derives request.effort
    // from ZO_EFFORT and the Responses backend must serialize it as
    // reasoning.effort. GPT-5.6 added `max` to the enum, so the top tiers reach
    // the wire as `max` there and clamp to `xhigh` only on the families that
    // predate it. Distinct from the budget path the other tests cover.
    for (model, level, expected) in [
        ("gpt-5.5", crate::types::EffortLevel::Low, "low"),
        ("gpt-5.5", crate::types::EffortLevel::Medium, "medium"),
        ("gpt-5.5", crate::types::EffortLevel::High, "high"),
        ("gpt-5.5", crate::types::EffortLevel::Xhigh, "xhigh"),
        ("gpt-5.5", crate::types::EffortLevel::Max, "xhigh"),
        ("gpt-5.3-codex-spark", crate::types::EffortLevel::Max, "xhigh"),
        ("gpt-5.6-sol", crate::types::EffortLevel::Max, "max"),
        ("gpt-5.6-terra", crate::types::EffortLevel::Max, "max"),
        ("gpt-5.6-luna", crate::types::EffortLevel::Max, "max"),
        ("gpt-5.6-sol", crate::types::EffortLevel::Ultra, "max"),
        ("gpt-5.6-sol-2026-07-09", crate::types::EffortLevel::Ultra, "max"),
        ("gpt-5.6-terra@openai", crate::types::EffortLevel::Ultra, "max"),
        ("gpt-5.6-luna", crate::types::EffortLevel::Ultra, "max"),
        ("gpt-5.5", crate::types::EffortLevel::Ultra, "xhigh"),
    ] {
        let mut req = request_with_model(model, None);
        req.effort = Some(level);
        let body = build_responses_request(&req, "i", true);
        assert_eq!(
            body["reasoning"]["effort"],
            json!(expected),
            "{model} request.effort {level:?} should reach reasoning.effort"
        );
        assert!(body.get("max_output_tokens").is_none(), "{model}");
    }
}

/// The luna effort contract: `gpt-5.6-luna` always ships `xhigh` or above,
/// no matter what the band/dynamic/de-escalation pipeline resolved. Applied
/// last in `build_responses_request_for_session` (see `luna_effort_floor`).
#[test]
fn luna_effort_floors_at_xhigh_regardless_of_resolved_tier() {
    // Explicit low is lifted to the floor.
    let mut req = request_with_model("gpt-5.6-luna", None);
    req.effort = Some(crate::types::EffortLevel::Low);
    let body = build_responses_request(&req, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"), "explicit low");

    // A floor applies to the absent case too: other families now send no effort
    // when none was requested, but luna must not fall through to whatever its
    // adaptive default picks.
    let body = build_responses_request(&request_with_model("gpt-5.6-luna", None), "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"), "auto");

    // The empty-retry de-escalation must not step luna below the floor.
    let mut retry = request_with_model("gpt-5.6-luna", None);
    retry.system = Some(vec![crate::types::SystemBlock::text(
        "[zo:empty-response-retry] retry",
    )]);
    let body = build_responses_request(&retry, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"), "de-escalation");

    // Control: the floor is luna-scoped — sol leaves an unrequested effort to
    // the model.
    let body = build_responses_request(&request_with_model("gpt-5.6-sol", None), "i", true);
    assert_eq!(body["reasoning"].get("effort"), None, "sol control");
}

/// The Codex backend gates some models on the client User-Agent fingerprint:
/// `gpt-5.6-luna` answers 404 "Model not found" unless the UA carries the
/// `codex_cli_rs` product token (verified live 2026-07-13 — same token and
/// body, only the UA differing). Every request must therefore carry
/// [`super::USER_AGENT`].
#[test]
fn requests_carry_the_codex_user_agent_fingerprint() {
    let client = super::ChatGptBackendClient::new("token", Some("acct".to_string()));
    let request = client
        .apply_headers(
            reqwest::Client::new().post("https://chatgpt.com/backend-api/codex/responses"),
        )
        .build()
        .expect("request should build");
    let ua = request
        .headers()
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .expect("user-agent header present");
    assert!(
        ua.starts_with("codex_cli_rs/"),
        "the luna model gate requires the codex_cli_rs product token, got: {ua}"
    );
    assert_eq!(ua, super::USER_AGENT);
}

#[test]
fn explicit_ultra_stays_at_the_wire_ceiling_under_empty_response_retry() {
    let mut req = request_with_model("gpt-5.6-sol", None);
    req.effort = Some(crate::types::EffortLevel::Ultra);
    req.system = Some(vec![crate::types::SystemBlock::text(
        "[zo:empty-response-retry] retry",
    )]);
    let body = build_responses_request(&req, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("max"));
}

#[test]
fn gpt56_sol_projects_internal_top_efforts_to_the_supported_wire_ceiling() {
    // `max` is a real GPT-5.6 wire value, so the top tiers must reach it —
    // projecting them to `xhigh` made `/effort max` indistinguishable from
    // `/effort xhigh` on the family that introduced the rung. `ultra` is a
    // ChatGPT product mode, never a wire value, so it lands on `max` as well.
    for level in [
        crate::types::EffortLevel::Ultra,
        crate::types::EffortLevel::Max,
    ] {
        let mut req = request_with_model("gpt-5.6-sol", None);
        req.effort = Some(level);
        let body = build_responses_request(&req, "i", true);
        assert_eq!(body["reasoning"]["effort"], json!("max"), "{level:?}");
    }

    let long_ask = "word ".repeat(150);
    let smart = banded_request(
        "gpt-5.6-sol",
        &format!("please refactor this module. {long_ask}"),
    );
    let body = build_responses_request(&smart, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("max"), "Smart");
}

#[test]
fn model_normalizes_to_family_and_scales_effort_without_budget() {
    let body = build_responses_request(&request_with_model("gpt-5.5", None), "i", true);
    assert_eq!(body["model"], json!("gpt-5.5"));
    // No budget, not fast: no effort is sent at all — the model scales its own
    // reasoning — and the priority service tier is not requested.
    assert_eq!(body["reasoning"].get("effort"), None);
    assert!(body.get("service_tier").is_none());

    let dated = build_responses_request(&request_with_model("gpt-5.5-2026-04-23", None), "i", true);
    assert_eq!(dated["model"], json!("gpt-5.5"));
}

/// A tool that returns an image must reach the model as pixels.
///
/// `function_call_output.output` is a plain string, so images flatten to the
/// placeholder `[image image/png]` and the bytes are lost. The identical tool
/// result reaches Anthropic as a real image block, so a screenshot the model
/// requested arrived as seventeen characters here — it could not see its own
/// rendered output, which is exactly the loop a design task depends on.
#[test]
fn tool_result_images_are_reattached_as_input_images() {
    use crate::types::ToolResultContentBlock;

    let source = ImageSource {
        kind: "base64".into(),
        media_type: "image/png".into(),
        data: "aGVsbG8=".into(),
    };
    let request = MessageRequest {
        messages: vec![InputMessage {
            role: "user".into(),
            content: vec![InputContentBlock::ToolResult {
                tool_use_id: "call_1".into(),
                content: vec![
                    ToolResultContentBlock::Text { text: "screenshot captured".into() },
                    ToolResultContentBlock::Image { source: source.clone() },
                ],
                is_error: false,
                cache_control: None,
            }],
            thought_signature: None,
            reasoning_replay: None,
        }],
        ..request_with_model("gpt-5.6-sol", None)
    };

    let body = build_responses_request(&request, "i", false);
    let input = body["input"].as_array().expect("input items");

    let output = input
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .expect("tool result item");
    assert!(
        output["output"].as_str().expect("string output").contains("screenshot captured"),
        "text half of the result survives: {output}"
    );

    let image_item = input
        .iter()
        .find(|item| item["type"] == "message" && item["content"][0]["type"] == "input_image")
        .expect("image must be re-attached as its own input item");
    assert_eq!(image_item["role"], json!("user"));
    assert_eq!(
        image_item["content"][0]["image_url"],
        json!(crate::providers::image_data_url(&source)),
        "the actual pixels reach the model, not the placeholder text"
    );
}

#[test]
fn fast_variant_requests_priority_tier_without_touching_effort() {
    // gpt-5.5-fast is not a separate model: same gpt-5.5 family, no effort of
    // its own, but "/fast on" still requests the priority service tier for
    // ~1.5x faster serving — serving priority and reasoning effort are
    // independent controls.
    let body = build_responses_request(&request_with_model("gpt-5.5-fast", None), "i", true);
    assert_eq!(body["model"], json!("gpt-5.5"));
    assert_eq!(body["reasoning"].get("effort"), None);
    assert_eq!(body["service_tier"], json!("priority"));
}

#[test]
fn fast_mode_is_independent_of_reasoning_effort() {
    // Fast mode adds the priority tier without overriding a configured
    // reasoning budget — the two controls compose.
    let body = build_responses_request(&request_with_model("gpt-5.5-fast", Some(8_000)), "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("high"));
    assert_eq!(body["service_tier"], json!("priority"));
}

#[test]
fn gpt56_bracket_fast_suffix_requests_priority_tier_and_strips_to_bare_family() {
    // GPT-5.6's `/fast` toggle spells "fast" with a `[fast]` service-tier
    // suffix (not the legacy bare `-fast` alias) — this must ALSO reach the
    // wire as `service_tier: "priority"`, with the suffix stripped from the
    // model id sent to the backend (the bracket is a zo-side convention,
    // not something the Codex Responses API understands as part of a model id).
    let body = build_responses_request(&request_with_model("gpt-5.6-terra[fast]", None), "i", true);
    assert_eq!(body["model"], json!("gpt-5.6-terra"));
    assert_eq!(body["service_tier"], json!("priority"));

    let luna = build_responses_request(&request_with_model("gpt-5.6-luna[fast]", None), "i", true);
    assert_eq!(luna["model"], json!("gpt-5.6-luna"));
    assert_eq!(luna["service_tier"], json!("priority"));
}

#[test]
fn unregistered_dash_fast_suffix_is_not_treated_as_priority() {
    // Only the `[fast]` bracket convention (or the legacy bare `gpt-5.5-fast`
    // alias) triggers priority serving — an arbitrary `-fast`-suffixed id that
    // is not a registered alias must not be misread as one (mirrors the
    // existing Codex Spark `-fast` regression pin).
    let body = build_responses_request(&request_with_model("gpt-5.6-terra-fast", None), "i", true);
    assert!(body.get("service_tier").is_none());
}

#[test]
fn fast_variant_keeps_xhigh_and_clamps_max_like_legacy_gpt() {
    // `/fast` maps to priority serving (`service_tier`), not a lower reasoning
    // ceiling. It keeps Xhigh, but legacy GPT still clamps Max -> xhigh.
    for (level, expected) in [
        (crate::types::EffortLevel::Xhigh, "xhigh"),
        (crate::types::EffortLevel::Max, "xhigh"),
    ] {
        let mut req = request_with_model("gpt-5.5-fast", None);
        req.effort = Some(level);
        let body = build_responses_request(&req, "i", true);
        assert_eq!(
            body["reasoning"]["effort"],
            json!(expected),
            "fast variant should project {level:?} to {expected}"
        );
        assert_eq!(body["service_tier"], json!("priority"));
    }

    let body =
        build_responses_request(&request_with_model("gpt-5.5-fast", Some(30_000)), "i", true);
    assert_eq!(
        body["reasoning"]["effort"],
        json!("xhigh"),
        "fast variant must clamp a max-budget to xhigh"
    );

    let mut req = request_with_model("gpt-5.5", None);
    req.effort = Some(crate::types::EffortLevel::Xhigh);
    assert_eq!(
        build_responses_request(&req, "i", true)["reasoning"]["effort"],
        json!("xhigh"),
        "non-fast gpt-5.5 keeps xhigh"
    );
    assert_eq!(
        build_responses_request(&request_with_model("gpt-5.5", Some(30_000)), "i", true)["reasoning"]
            ["effort"],
        json!("xhigh"),
        "non-fast gpt-5.5 budget clamps max to xhigh"
    );
}

#[test]
fn codex_spark_is_not_fast_priority_and_keeps_top_effort() {
    // This is only a Codex regression pin: do not infer a production xhigh
    // ceiling from the `codex` token, and do not apply GPT `/fast` service tier.
    let mut req = request_with_model("gpt-5.3-codex-spark", None);
    req.effort = Some(crate::types::EffortLevel::Xhigh);
    let body = build_responses_request(&req, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"));
    assert!(body.get("service_tier").is_none());

    let body = build_responses_request(
        &request_with_model("gpt-5.3-codex-spark", Some(30_000)),
        "i",
        true,
    );
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"));
    assert!(body.get("service_tier").is_none());

    let body = build_responses_request(
        &request_with_model("gpt-5.3-codex-spark-fast", Some(30_000)),
        "i",
        true,
    );
    assert_eq!(body["model"], json!("gpt-5.3-codex-spark"));
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"));
    assert!(
        body.get("service_tier").is_none(),
        "do not infer priority from an unregistered Codex -fast suffix"
    );
}

#[test]
fn budget_drives_effort_for_non_fast() {
    let body = build_responses_request(&request_with_model("gpt-5.5", Some(8_000)), "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("high"));
}

#[test]
fn reasoning_effort_tiers() {
    assert_eq!(reasoning_effort(1_000), "low");
    assert_eq!(reasoning_effort(4_000), "medium");
    assert_eq!(reasoning_effort(10_000), "high");
    assert_eq!(reasoning_effort(16_000), "xhigh");
    assert_eq!(reasoning_effort(20_000), "xhigh");
    assert_eq!(reasoning_effort(20_001), "xhigh");
    assert_eq!(reasoning_effort(24_000), "xhigh");
    assert_eq!(reasoning_effort(30_000), "xhigh");
    assert_eq!(reasoning_effort(32_000), "xhigh");

    // `reasoning_effort` above is model-blind and stays conservative; told the
    // model, a max-tier budget reaches GPT-5.6's real `max` rung.
    let mut req = request_with_model("gpt-5.6-sol", Some(24_000));
    assert_eq!(build_responses_request(&req, "i", true)["reasoning"]["effort"], json!("max"));
    req.model = "gpt-5.6-terra".to_string();
    assert_eq!(build_responses_request(&req, "i", true)["reasoning"]["effort"], json!("max"));
    req.model = "gpt-5.6-luna".to_string();
    assert_eq!(build_responses_request(&req, "i", true)["reasoning"]["effort"], json!("max"));
}

#[test]
fn terminal_stream_recovery_deliberately_deescalates_ultra() {
    let mut req = request_with_model("gpt-5.6-sol", None);
    req.effort = Some(crate::types::EffortLevel::Ultra);
    let recovered = deescalated_recovery_request(&req).expect("ultra has a lower effort");
    assert_eq!(recovered.effort, Some(crate::types::EffortLevel::High));
    assert!(recovered.thinking.is_none());
}

#[test]
fn terminal_stream_recovery_clears_the_band_ceiling_so_it_cannot_re_escalate() {
    // A banded (Smart-mode) request's floor gets forced down to a static
    // High above; if `effort_band_ceiling` survived the clone, the wire seam
    // would run `resolve_effort_band` again and could re-escalate a heavy
    // turn right back past the deliberate de-escalation.
    let req = banded_request("gpt-5.6-sol", "please refactor this module");
    let recovered = deescalated_recovery_request(&req).expect("a band has a lower effort");
    assert_eq!(recovered.effort, Some(crate::types::EffortLevel::High));
    assert_eq!(recovered.effort_band_ceiling, None);
    let body = build_responses_request(&recovered, "i", false);
    assert_eq!(body["reasoning"]["effort"], json!("high"));
}

/// With no explicit tier, nothing is sent and the model picks its own.
///
/// A host-side ladder used to fill this in from a keyword table and message
/// length, which meant a short request went out at `low` however large the work
/// behind it was. There is no threshold to test now — the contract is that the
/// field is absent, whatever the request looks like.
#[test]
fn auto_effort_sends_no_reasoning_effort() {
    for ask in [
        "hi",
        "build a 3D physics sim of an anvil crushing a car",
        "아케이드 미니게임 하나 만들어줘",
        "please refactor this module",
    ] {
        for model in ["gpt-5.6-sol", "gpt-5.6-terra", "gpt-5.5"] {
            let request = MessageRequest {
                messages: vec![InputMessage::user_text(ask)],
                ..request_with_model(model, None)
            };
            let body = build_responses_request(&request, "i", false);
            assert_eq!(
                body["reasoning"].get("effort"),
                None,
                "{model} must leave effort to the model for {ask:?}: {body}"
            );
        }
    }
}

/// An explicit tier still wins — this is what `/effort` is for.
#[test]
fn explicit_effort_still_reaches_the_wire() {
    let mut request = MessageRequest {
        messages: vec![InputMessage::user_text("hi")],
        ..request_with_model("gpt-5.6-sol", None)
    };
    request.effort = Some(EffortLevel::High);
    let body = build_responses_request(&request, "i", false);
    assert_eq!(body["reasoning"]["effort"], json!("high"));
}

fn banded_request(model: &str, text: &str) -> MessageRequest {
    MessageRequest {
        model: model.into(),
        max_tokens: 1000,
        messages: vec![InputMessage::user_text(text)],
        system: None,
        tools: None,
        tool_choice: None,
        stream: true,
        thinking: None,
        output_config: None,
        effort: Some(crate::types::EffortLevel::Xhigh),
        effort_band_ceiling: Some(crate::types::EffortLevel::Max),
    }
}

#[test]
fn banded_request_never_leaks_internal_top_rungs_after_gpt_projection() {
    // Smart mode: MessageRequest.effort carries the floor (Xhigh) and
    // effort_band_ceiling carries the ceiling (Max) — build_responses_request
    // resolves the band BEFORE gpt_for_model. The band is what makes the wire
    // value move: a trivial ask sits at the floor and a heavy one escalates,
    // which is only observable now that the top rung is no longer flattened
    // into `xhigh`.
    let trivial = banded_request("gpt-5.6-sol", "hi");
    let body = build_responses_request(&trivial, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"));

    let one_signal = banded_request("gpt-5.6-sol", "please refactor this module");
    let body = build_responses_request(&one_signal, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("max"));

    let long_ask = "word ".repeat(150);
    let two_signal = banded_request(
        "gpt-5.6-sol",
        &format!("please refactor this module. {long_ask}"),
    );
    let body = build_responses_request(&two_signal, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("max"));

    // Luna's own ceiling is Max too, so the heavy rung lands identically.
    let two_signal_luna = banded_request(
        "gpt-5.6-luna",
        &format!("please refactor this module. {long_ask}"),
    );
    let body = build_responses_request(&two_signal_luna, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("max"));
}

#[test]
fn banded_request_stays_explicit_top_effort_protected_under_empty_response_pressure() {
    // The floor is Xhigh, so explicit_top_effort still fires for a banded
    // request (it IS a user top-mode contract) — an empty-response retry must
    // not de-escalate a band pick, even though it resolves per-request.
    let mut heavy = banded_request("gpt-5.6-sol", "please refactor this module");
    heavy.system = Some(crate::types::system_from_string(
        "[zo:empty-response-retry] previous attempt produced no output",
    ));
    let body = build_responses_request(&heavy, "i", true);
    assert_eq!(
        body["reasoning"]["effort"],
        json!("max"),
        "band pick must not be de-escalated by empty-response retry pressure"
    );
}

/// The live shape: the runtime persists its reminders as a trailing `System`
/// transcript message, which lowers to a `user`-role wire message — NOT to a
/// system block.
///
/// Scanning only `request.system` therefore found nothing on every real
/// session, so the retry went back out at the identical effort, walking the
/// identical path, and ended empty again. The existing coverage all builds the
/// system-block shape the runtime stopped producing.
#[test]
fn empty_retry_pressure_is_seen_when_the_marker_rides_the_transcript() {
    let mut retry = request_with_model("gpt-5.6-sol", None);
    retry.effort = Some(crate::types::EffortLevel::High);
    retry.messages = vec![
        InputMessage::user_text("do the thing"),
        InputMessage::user_text(
            "[zo:empty-response-retry] <system-reminder>The previous assistant response \
             ended with no text or tool call.</system-reminder>",
        ),
    ];
    let body = build_responses_request(&retry, "i", true);
    assert_eq!(
        body["reasoning"]["effort"],
        json!("medium"),
        "high must step down once when the previous attempt produced nothing"
    );

    // The continuation marker is the other half of the same signal.
    retry.messages = vec![InputMessage::user_text(
        "[zo:empty-response-continuation] <system-reminder>continue</system-reminder>",
    )];
    let body = build_responses_request(&retry, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("medium"));
}

/// A transcript that merely QUOTES a marker must not trigger the retry
/// de-escalation — an agent working on this very file has the literal in its
/// context, and a loose scan would let a conversation about the retry system
/// drive the retry system.
#[test]
fn a_quoted_marker_in_the_history_is_not_empty_response_pressure() {
    let mut quoted = request_with_model("gpt-5.6-sol", None);
    quoted.effort = Some(crate::types::EffortLevel::High);
    quoted.messages = vec![
        // Mid-text mention, and in an older message rather than the newest.
        InputMessage::user_text("why does [zo:empty-response-retry] never fire?"),
        InputMessage::user_text("look at empty_response_pressure"),
    ];
    let body = build_responses_request(&quoted, "i", true);
    assert_eq!(
        body["reasoning"]["effort"],
        json!("high"),
        "an ordinary question about the marker is not the marker"
    );
}

/// The half of the ladder that could never run. `ReasoningRequest::Auto`
/// resolves to `None` — no effort field at all — so the `Some(effort)` arm
/// could not reach it and the retry re-sent a request byte-identical to the one
/// that came back empty. An Auto turn is exactly the case where the model chose
/// its own scale, spent the window on it, and produced nothing; leaving it
/// untouched guarantees the retry repeats the attempt.
#[test]
fn an_auto_request_retries_at_a_named_rung_instead_of_repeating_itself() {
    use super::empty_retry_effort;

    assert_eq!(empty_retry_effort(None, false), Some("medium"));
    // A named rung still steps down once.
    assert_eq!(empty_retry_effort(Some("max"), false), Some("high"));
    // A user-selected top-effort contract stays top-tier.
    assert_eq!(empty_retry_effort(Some("max"), true), Some("max"));
    // Already at the floor: nothing to step, and nothing pretends otherwise.
    assert_eq!(empty_retry_effort(Some("low"), false), Some("low"));
}

#[test]
fn de_escalated_effort_steps_ultra_down_to_max_not_all_the_way_to_low() {
    // Defensive compatibility for any legacy/raw value reaching the helper.
    // Current GPT request builders project internal Ultra/Max to xhigh before
    // this point, so neither unsupported token is emitted on new requests.
    assert_eq!(de_escalated_effort("ultra"), "max");
    assert_eq!(de_escalated_effort("max"), "high");
    assert_eq!(de_escalated_effort("xhigh"), "medium");
    assert_eq!(de_escalated_effort("high"), "medium");
    assert_eq!(de_escalated_effort("medium"), "low");
}

#[test]
fn sse_parser_extracts_data_frames_and_skips_done() {
    let mut parser = ResponsesSseParser::new();
    let events = parser
        .push(
            b"event: response.created\ndata: {\"type\":\"response.created\"}\n\ndata: [DONE]\n\n",
        )
        .expect("well-formed frames parse");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["type"], json!("response.created"));
}

#[test]
fn ingest_maps_text_item_to_block_events() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string());
    assert!(matches!(
        state.ingest(&json!({"type":"response.created","response":{"id":"resp_1"}}))[0],
        StreamEvent::MessageStart(_)
    ));
    assert!(matches!(
        state.ingest(&json!({
            "type":"response.output_item.added","output_index":0,
            "item":{"type":"message","role":"assistant"}
        }))[0],
        StreamEvent::ContentBlockStart(_)
    ));
    let delta = state.ingest(&json!({
        "type":"response.output_text.delta","output_index":0,"delta":"Hi"
    }));
    match &delta[0] {
        StreamEvent::ContentBlockDelta(event) => assert!(matches!(
            &event.delta,
            ContentBlockDelta::TextDelta { text } if text == "Hi"
        )),
        other => panic!("expected text delta, got {other:?}"),
    }
    assert!(matches!(
        state.ingest(&json!({"type":"response.output_item.done","output_index":0,"item":{}}))[0],
        StreamEvent::ContentBlockStop(_)
    ));
}

/// Codex CLI parity: reasoning items completed by `output_item.done` are
/// cached under the following `function_call`'s `call_id`, and the next
/// request's input replays them (encrypted content intact) immediately
/// before that call's `function_call` item. Without the replay, the
/// stateless Codex backend loses all reasoning continuity across turns —
/// the measured gpt-5.5 quality gap versus codex desktop.
#[test]
fn reasoning_items_round_trip_into_next_request() {
    let session_id = "session-rt1";
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string()).with_session_id(session_id);
    // A reasoning item completes, then the tool call it preceded.
    let _ = state.ingest(&json!({
        "type":"response.output_item.added","output_index":0,
        "item":{"type":"reasoning"}
    }));
    let _ = state.ingest(&json!({
        "type":"response.output_item.done","output_index":0,
        "item":{"type":"reasoning","id":"rs_1",
                "encrypted_content":"OPAQUE-BLOB",
                "summary":[]}
    }));
    let _ = state.ingest(&json!({
        "type":"response.output_item.added","output_index":1,
        "item":{"type":"function_call","call_id":"call_rt1","name":"read"}
    }));
    let _ = state.ingest(&json!({
        "type":"response.output_item.done","output_index":1,
        "item":{"type":"function_call","call_id":"call_rt1","name":"read",
                "arguments":"{}"}
    }));

    // The cache holds the full reasoning item for that call id.
    let cached =
        reasoning_for_call(session_id, "call_rt1").expect("reasoning cached for the call");
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0]["encrypted_content"], json!("OPAQUE-BLOB"));

    // Rebuilding the request from zo's provider-agnostic history (which
    // only carries the ToolUse) replays the reasoning item right before
    // the function_call input item.
    let request = request(
        vec![
            InputMessage::user_text("do the thing"),
            InputMessage {
                role: "assistant".into(),
                content: vec![InputContentBlock::ToolUse {
                    id: "call_rt1".into(),
                    name: "read".into(),
                    input: json!({"path":"x"}),
                                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            },
            InputMessage {
                role: "user".into(),
                content: vec![InputContentBlock::ToolResult {
                    tool_use_id: "call_rt1".into(),
                    content: vec![],
                    is_error: false,
                                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            },
        ],
        None,
        None,
    );
    let body = build_responses_request_for_session(&request, "i", true, session_id);
    let input = body["input"].as_array().expect("input array");
    let reasoning_pos = input
        .iter()
        .position(|item| item["type"] == json!("reasoning"))
        .expect("reasoning item replayed into input");
    let call_pos = input
        .iter()
        .position(|item| item["type"] == json!("function_call"))
        .expect("function_call present");
    assert_eq!(
        input[reasoning_pos]["encrypted_content"],
        json!("OPAQUE-BLOB")
    );
    assert!(
        reasoning_pos < call_pos,
        "reasoning must precede its function_call"
    );

    // An unknown call id replays nothing.
    assert!(reasoning_for_call(session_id, "call_unknown").is_none());
    // Re-recording the same id replaces, not duplicates.
    cache_reasoning_for_call(
        session_id,
        "call_rt1",
        vec![json!({"type":"reasoning","id":"rs_2"})],
    );
    let replaced = reasoning_for_call(session_id, "call_rt1").expect("still cached");
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0]["id"], json!("rs_2"));
}

/// Root-fix determinism: a message-attached `reasoning_replay` payload makes
/// `build_responses_request` reproducible regardless of the process-wide
/// cache's state — two calls with the same history produce byte-identical
/// requests, and growing an *unrelated* session's cache by 300 entries in
/// between changes nothing (the cache fallback is never consulted when the
/// attached field is present).
#[test]
fn deterministic_replay_from_attached_field_is_unaffected_by_other_session_cache_growth() {
    let assistant = InputMessage {
        role: "assistant".into(),
        content: vec![InputContentBlock::ToolUse {
            id: "call_det".into(),
            name: "read".into(),
            input: json!({"path": "x"}),
                    cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: Some(json!([
            {"call_id": "call_det", "items": [
                {"type": "reasoning", "id": "rs_det", "encrypted_content": "OPAQUE-DET"}
            ]}
        ])),
    };
    let req = request(
        vec![InputMessage::user_text("go"), assistant],
        None,
        None,
    );

    let body1 = build_responses_request_for_session(&req, "i", true, "session-det");
    let body2 = build_responses_request_for_session(&req, "i", true, "session-det");
    assert_eq!(body1, body2);
    assert_eq!(
        body1.to_string(),
        body2.to_string(),
        "identical history must produce byte-identical request JSON"
    );

    // Grow a completely unrelated session's cache well past its own cap.
    for i in 0..300 {
        cache_reasoning_for_call(
            "session-other",
            &format!("call_other_{i}"),
            vec![json!({"type": "reasoning", "id": format!("rs_other_{i}")})],
        );
    }

    let body3 = build_responses_request_for_session(&req, "i", true, "session-det");
    assert_eq!(
        body1.to_string(),
        body3.to_string(),
        "unrelated session cache growth must not perturb a request using the attached field"
    );
}

/// Build a history of `n` tool-calling assistant messages (each followed by
/// its tool result), every one carrying an attached `reasoning_replay`
/// payload, and return the wire `input` array.
fn wire_input_with_tool_calls(n: usize) -> Vec<serde_json::Value> {
    let mut messages = vec![InputMessage::user_text("go")];
    for i in 0..n {
        let call_id = format!("call_{i}");
        messages.push(InputMessage {
            role: "assistant".into(),
            content: vec![InputContentBlock::ToolUse {
                id: call_id.clone(),
                name: "read".into(),
                input: json!({}),
                cache_control: None,
            }],
            thought_signature: None,
            reasoning_replay: Some(json!([
                {"call_id": call_id, "items": [
                    {"type": "reasoning", "id": format!("rs_{i}")}
                ]}
            ])),
        });
        messages.push(InputMessage {
            role: "user".into(),
            content: vec![InputContentBlock::ToolResult {
                tool_use_id: call_id,
                content: vec![],
                is_error: false,
                cache_control: None,
            }],
            thought_signature: None,
            reasoning_replay: None,
        });
    }
    let req = request(messages, None, None);
    let body = build_responses_request(&req, "i", true);
    body["input"].as_array().expect("input array").clone()
}

/// Append-stability regression: the 17th tool call must NOT evict the 1st
/// tool call's reasoning from the wire. The original "most recent 16" window
/// slid on every appended tool call, mutating mid-history on every request —
/// which broke the provider prefix cache right after the system prompt and
/// re-billed the whole transcript per call (observed live: cache reads pinned
/// at ~10k while input grew past 200k).
#[test]
fn reasoning_replay_seventeenth_tool_call_keeps_the_first_replayed() {
    let input = wire_input_with_tool_calls(17);
    for i in 0..17 {
        assert!(
            input.iter().any(|item| item["id"] == json!(format!("rs_{i}"))),
            "every reasoning item must be replayed, missing rs_{i}: {input:?}"
        );
    }
}

/// Replay is append-only at any depth: 48 tool calls (past the old stride-16
/// staircase's two anchor jumps) must all keep their reasoning items, each
/// immediately before its `function_call`. The staircase's anchor advance
/// dropped the oldest stride's items in one step — a mid-history mutation
/// that re-billed the whole post-anchor suffix on every jump.
#[test]
fn reasoning_replay_replays_every_tool_call_at_any_depth() {
    let input = wire_input_with_tool_calls(48);
    for i in 0..48 {
        let call_id = json!(format!("call_{i}"));
        let call_pos = input
            .iter()
            .position(|item| item["call_id"] == call_id)
            .unwrap_or_else(|| panic!("call_{i} function_call present"));
        assert_eq!(
            input[call_pos - 1]["type"],
            json!("reasoning"),
            "call_{i} should be preceded by its reasoning item: {input:?}"
        );
        assert_eq!(input[call_pos - 1]["id"], json!(format!("rs_{i}")));
    }
}

/// The prefix-cache safety property stated at wire level: growing the history
/// by one tool call appends input items and changes nothing before them, so
/// the provider's prefix cache stays valid across every request of a
/// conversation. This is exactly the property the stride-16 staircase anchor
/// violated once per stride.
#[test]
fn reasoning_replay_wire_input_is_append_only_as_history_grows() {
    for n in [1, 15, 16, 17, 31, 32, 47, 48] {
        let shorter = wire_input_with_tool_calls(n);
        let longer = wire_input_with_tool_calls(n + 1);
        assert!(
            longer.len() > shorter.len(),
            "growing the history must append items (n={n})"
        );
        assert_eq!(
            longer[..shorter.len()],
            shorter[..],
            "history growth must never mutate earlier wire input (n={n})"
        );
    }
}

/// Session scoping (Stage A defense line): a session's cached reasoning
/// entry survives a different session pushing 300 entries of its own — the
/// old process-wide FIFO cache would have evicted it.
#[test]
fn session_scoped_cache_isolates_unrelated_sessions() {
    cache_reasoning_for_call(
        "session-a",
        "call_a",
        vec![json!({"type": "reasoning", "id": "rs_a"})],
    );

    for i in 0..300 {
        cache_reasoning_for_call(
            "session-b",
            &format!("call_b_{i}"),
            vec![json!({"type": "reasoning", "id": format!("rs_b_{i}")})],
        );
    }

    let cached = reasoning_for_call("session-a", "call_a")
        .expect("session A's entry must survive session B's 300 pushes");
    assert_eq!(cached[0]["id"], json!("rs_a"));
}

#[test]
fn reasoning_summary_parts_get_a_paragraph_separator() {
    use crate::types::{ContentBlockDelta, StreamEvent};

    let thinking_text = |events: &[StreamEvent]| -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ContentBlockDelta(delta) => match &delta.delta {
                    ContentBlockDelta::ThinkingDelta { thinking } => Some(thinking.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };

    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let _ = state.ingest(&json!({
        "type":"response.output_item.added","output_index":0,
        "item":{"type":"reasoning"}
    }));
    // Part 0 opens: no separator (nothing precedes it).
    let first_part = state.ingest(&json!({
        "type":"response.reasoning_summary_part.added","output_index":0,"summary_index":0
    }));
    assert!(thinking_text(&first_part).is_empty());
    let _ = state.ingest(&json!({
        "type":"response.reasoning_summary_text.delta","output_index":0,
        "delta":"First topic."
    }));
    // Part 1 opens: OpenAI sends no separator between summary parts, so the
    // adapter must inject a paragraph break — otherwise parts render as one
    // run-on paragraph and the TUI's rolling title freezes on part 0.
    let second_part = state.ingest(&json!({
        "type":"response.reasoning_summary_part.added","output_index":0,"summary_index":1
    }));
    assert_eq!(thinking_text(&second_part), vec!["\n\n".to_string()]);
    // A boundary must never phantom-start a reasoning block by itself.
    let mut fresh = ResponsesStreamState::new("gpt-5.5".to_string());
    let orphan = fresh.ingest(&json!({
        "type":"response.reasoning_summary_part.added","output_index":3,"summary_index":1
    }));
    assert!(orphan.is_empty());
}

#[test]
fn ingest_maps_function_call_and_args_delta() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string());
    let added = state.ingest(&json!({
        "type":"response.output_item.added","output_index":1,
        "item":{"type":"function_call","call_id":"call_9","name":"read"}
    }));
    match &added[0] {
        StreamEvent::ContentBlockStart(event) => match &event.content_block {
            OutputContentBlock::ToolUse { id, name, .. } => {
                assert_eq!(id, "call_9");
                assert_eq!(name, "read");
            }
            other => panic!("expected tool use, got {other:?}"),
        },
        other => panic!("expected block start, got {other:?}"),
    }
    let args = state.ingest(&json!({
        "type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"p\":1}"
    }));
    match &args[0] {
        StreamEvent::ContentBlockDelta(event) => assert!(matches!(
            &event.delta,
            ContentBlockDelta::InputJsonDelta { partial_json } if partial_json == "{\"p\":1}"
        )),
        other => panic!("expected json delta, got {other:?}"),
    }
}

#[test]
fn done_events_supply_text_when_deltas_are_absent() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let events = state.ingest(&json!({
        "type":"response.output_text.done",
        "output_index":0,
        "text":"final text only"
    }));
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], StreamEvent::ContentBlockStart(_)));
    match &events[1] {
        StreamEvent::ContentBlockDelta(event) => assert!(matches!(
            &event.delta,
            ContentBlockDelta::TextDelta { text } if text == "final text only"
        )),
        other => panic!("expected text delta, got {other:?}"),
    }

    let duplicate = state.ingest(&json!({
        "type":"response.content_part.done",
        "output_index":0,
        "part":{"type":"text","text":"final text only"}
    }));
    assert!(
        duplicate.is_empty(),
        "done payloads must not duplicate prior text deltas"
    );
}

#[test]
fn function_call_arguments_done_supplies_args_without_delta() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let added = state.ingest(&json!({
        "type":"response.output_item.added","output_index":2,
        "item":{"type":"function_call","call_id":"call_done","name":"read"}
    }));
    assert!(matches!(added[0], StreamEvent::ContentBlockStart(_)));

    let args = state.ingest(&json!({
        "type":"response.function_call_arguments.done",
        "output_index":2,
        "call_id":"call_done",
        "name":"read",
        "arguments":"{\"path\":\"x\"}"
    }));
    assert_eq!(args.len(), 1);
    match &args[0] {
        StreamEvent::ContentBlockDelta(event) => assert!(matches!(
            &event.delta,
            ContentBlockDelta::InputJsonDelta { partial_json } if partial_json == "{\"path\":\"x\"}"
        )),
        other => panic!("expected input json delta, got {other:?}"),
    }

    let duplicate = state.ingest(&json!({
        "type":"response.output_item.done","output_index":2,
        "item":{"type":"function_call","call_id":"call_done","name":"read",
                "arguments":"{\"path\":\"x\"}"}
    }));
    assert_eq!(duplicate.len(), 1);
    assert!(matches!(
        duplicate[0],
        StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 2 })
    ));
}

#[test]
fn output_item_done_supplies_final_payloads_without_prior_done_events() {
    let mut text_state = ResponsesStreamState::new("gpt-5.5".to_string());
    let text = text_state.ingest(&json!({
        "type":"response.output_item.done","output_index":0,
        "item":{"type":"message","content":[
            {"type":"output_text","text":"hello"},
            {"type":"output_text","text":" world"}
        ]}
    }));
    assert_eq!(text.len(), 3);
    assert!(matches!(text[0], StreamEvent::ContentBlockStart(_)));
    match &text[1] {
        StreamEvent::ContentBlockDelta(event) => assert!(matches!(
            &event.delta,
            ContentBlockDelta::TextDelta { text } if text == "hello world"
        )),
        other => panic!("expected text delta, got {other:?}"),
    }
    assert!(matches!(
        text[2],
        StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 0 })
    ));

    let mut tool_state = ResponsesStreamState::new("gpt-5.5".to_string());
    let tool = tool_state.ingest(&json!({
        "type":"response.output_item.done","output_index":1,
        "item":{"type":"function_call","call_id":"call_item","name":"read",
                "arguments":"{\"path\":\"z\"}"}
    }));
    assert_eq!(tool.len(), 3);
    assert!(matches!(tool[0], StreamEvent::ContentBlockStart(_)));
    match &tool[1] {
        StreamEvent::ContentBlockDelta(event) => assert!(matches!(
            &event.delta,
            ContentBlockDelta::InputJsonDelta { partial_json } if partial_json == "{\"path\":\"z\"}"
        )),
        other => panic!("expected input json delta, got {other:?}"),
    }
    assert!(matches!(
        tool[2],
        StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 1 })
    ));
}

#[test]
fn completed_event_supplies_output_snapshot_without_prior_deltas() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let events = state.ingest(&json!({
        "type":"response.completed",
        "response":{
            "output":[
                {"type":"message","content":[
                    {"type":"output_text","text":"from completed"}
                ]},
                {"type":"function_call","call_id":"call_done","name":"read",
                 "arguments":"{\"path\":\"x\"}"}
            ],
            "usage":{"input_tokens":3,"output_tokens":4}
        }
    }));

    let text: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                delta: ContentBlockDelta::TextDelta { text },
                ..
            }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "from completed");

    let args: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                delta: ContentBlockDelta::InputJsonDelta { partial_json },
                ..
            }) => Some(partial_json.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(args, "{\"path\":\"x\"}");
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 0 })
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 1 })
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::MessageStop(_)))
    );
}

#[test]
fn completed_event_does_not_duplicate_prior_text_delta() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let mut events = Vec::new();
    events.extend(state.ingest(&json!({
        "type":"response.output_item.added",
        "output_index":0,
        "item":{"type":"message"}
    })));
    events.extend(state.ingest(&json!({
        "type":"response.output_text.delta",
        "output_index":0,
        "delta":"already streamed"
    })));
    events.extend(state.ingest(&json!({
        "type":"response.output_item.done",
        "output_index":0,
        "item":{"type":"message","content":[
            {"type":"output_text","text":"already streamed"}
        ]}
    })));
    events.extend(state.ingest(&json!({
        "type":"response.completed",
        "response":{
            "output":[{"type":"message","content":[
                {"type":"output_text","text":"already streamed"}
            ]}],
            "usage":{"input_tokens":1,"output_tokens":1}
        }
    })));

    let text_deltas = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                    delta: ContentBlockDelta::TextDelta { .. },
                    ..
                })
            )
        })
        .count();
    assert_eq!(text_deltas, 1);
}

#[test]
fn completed_emits_usage_then_stop() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string());
    let events = state.ingest(&json!({
        "type":"response.completed",
        "response":{"usage":{"input_tokens":12,"output_tokens":7,
            "input_tokens_details":{"cached_tokens":5}}}
    }));
    assert_eq!(events.len(), 2);
    match &events[0] {
        StreamEvent::MessageDelta(event) => {
            assert_eq!(event.usage.input_tokens, 7);
            assert_eq!(event.usage.cache_read_input_tokens, 5);
            assert_eq!(event.usage.output_tokens, 7);
            assert_eq!(event.delta.stop_reason.as_deref(), Some("end_turn"));
        }
        other => panic!("expected message delta, got {other:?}"),
    }
    assert!(matches!(events[1], StreamEvent::MessageStop(_)));
    assert!(
        state
            .ingest(&json!({"type":"response.completed","response":{}}))
            .is_empty()
    );
}

#[test]
fn completed_closes_open_text_item_before_message_stop() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string());
    assert!(matches!(
        state.ingest(&json!({
            "type":"response.output_item.added","output_index":0,
            "item":{"type":"message","role":"assistant"}
        }))[0],
        StreamEvent::ContentBlockStart(_)
    ));
    assert!(matches!(
        state.ingest(&json!({
            "type":"response.output_text.delta","output_index":0,"delta":"tail"
        }))[0],
        StreamEvent::ContentBlockDelta(_)
    ));

    let events = state.ingest(&json!({
        "type":"response.completed",
        "response":{"usage":{"input_tokens":1,"output_tokens":1}}
    }));
    assert_eq!(events.len(), 3);
    assert!(matches!(
        events[0],
        StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 0 })
    ));
    assert!(matches!(events[1], StreamEvent::MessageDelta(_)));
    assert!(matches!(events[2], StreamEvent::MessageStop(_)));
}

#[test]
fn completed_closes_text_delta_even_when_item_done_is_missing() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string());
    let delta = state.ingest(&json!({
        "type":"response.output_text.delta","output_index":0,"delta":"early"
    }));
    assert!(matches!(delta[0], StreamEvent::ContentBlockStart(_)));
    assert!(matches!(delta[1], StreamEvent::ContentBlockDelta(_)));

    let events = state.ingest(&json!({
        "type":"response.completed",
        "response":{"usage":{"input_tokens":1,"output_tokens":1}}
    }));
    assert!(matches!(
        events[0],
        StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 0 })
    ));
    assert!(matches!(events[1], StreamEvent::MessageDelta(_)));
    assert!(matches!(events[2], StreamEvent::MessageStop(_)));
}

#[test]
fn completed_ignores_late_item_done() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string());
    assert_eq!(
        state
            .ingest(&json!({
                "type":"response.output_text.delta","output_index":0,"delta":"tail"
            }))
            .len(),
        2
    );
    assert_eq!(
        state
            .ingest(&json!({"type":"response.completed","response":{}}))
            .len(),
        3
    );
    assert!(
        state
            .ingest(&json!({"type":"response.output_item.done","output_index":0,"item":{}}))
            .is_empty()
    );
}

#[test]
fn text_delta_before_item_added_synthesizes_single_start() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string());
    let delta = state.ingest(&json!({
        "type":"response.output_text.delta","output_index":0,"delta":"early"
    }));
    assert!(matches!(delta[0], StreamEvent::ContentBlockStart(_)));
    assert!(matches!(delta[1], StreamEvent::ContentBlockDelta(_)));

    assert!(
        state
            .ingest(&json!({
                "type":"response.output_item.added","output_index":0,
                "item":{"type":"message","role":"assistant"}
            }))
            .is_empty()
    );
}

#[test]
fn the_system_text_names_the_served_model_and_keeps_its_words() {
    let mut request = request_with_model("gpt-5.5", None);
    request.system = Some(crate::types::system_from_string("be terse"));
    let system = super::ChatGptBackendClient::system_text(&request);
    // The zo system body is preserved …
    assert!(system.contains("be terse"), "system body preserved: {system}");
    // … under an explicit OpenAI model identity that overrides zo's
    // hardcoded Claude identity so gpt-5.5 doesn't introduce itself as Claude.
    assert!(
        system.contains("gpt-5.5") && system.contains("OpenAI"),
        "identity override present: {system}"
    );
}

/// The ChatGPT road's system text opens with the served model's identity,
/// never the manual's Claude Code line, and name neither Claude Code nor
/// Anthropic.
#[test]
fn the_chatgpt_system_text_never_opens_as_claude_code() {
    let mut request = request_with_model("gpt-6.1-sol", None);
    request.system = Some(crate::types::system_from_string(format!(
        "{}\nYou carry out software engineering tasks.",
        crate::providers::CLAUDE_CODE_IDENTITY_LINE
    )));
    let system = super::ChatGptBackendClient::system_text(&request);
    let first_line = system.lines().next().unwrap_or_default();
    assert!(first_line.starts_with("You are gpt-6.1"), "{first_line}");
    assert!(
        !system.contains("Claude Code") && !system.contains("Anthropic"),
        "{system}"
    );
    assert!(system.contains("You carry out software engineering tasks."));
}

#[test]
fn a_request_without_a_system_text_stays_bare() {
    // No system blocks → no identity preamble, no batching contract.
    let request = request_with_model("gpt-5.5", None);
    let body = super::ChatGptBackendClient::new("token", None).body(&request);
    assert_eq!(body["instructions"], json!(""));
    assert_eq!(body["input"].as_array().map(Vec::len), Some(1), "{}", body["input"]);
}

/// What a session keeps for its whole life stands at the head of the input,
/// where each request reads it from the cache: the system text, opening on the
/// model's identity. `instructions` stand behind the whole input on current
/// models and are billed on every request, so they hold the tool-call contract
/// and nothing else.
#[test]
fn the_system_text_opens_the_input_and_instructions_hold_only_the_contract() {
    let mut request = request_with_model("gpt-5.6-sol", None);
    request.system = Some(crate::types::system_from_string("be terse"));
    let body = super::ChatGptBackendClient::new("token", None).body(&request);
    assert_eq!(body["instructions"], json!(super::TOOL_BATCHING_CONTRACT));
    let head = &body["input"][0];
    assert_eq!((&head["type"], &head["role"]), (&json!("message"), &json!("developer")));
    let system = head["content"][0]["text"].as_str().expect("the system text");
    assert!(system.starts_with("You are gpt-5.6") && system.ends_with("be terse"), "{system}");
    assert_eq!(body["input"][1]["role"], json!("user"), "the conversation follows");
}

#[test]
fn a_cached_count_is_never_more_than_the_prompt() {
    let usage = json!({"input_tokens":4,"output_tokens":2,"input_tokens_details":{"cached_tokens":9}});
    let parsed = super::parse_responses_response(&json!({"id":"resp_9","output":[],"usage":usage}), "gpt-5.5", "");
    assert_eq!((parsed.usage.input_tokens, parsed.usage.cache_read_input_tokens), (0, 4));
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let events = state.ingest(&json!({"type":"response.completed","response":{"usage":usage}}));
    let StreamEvent::MessageDelta(event) = &events[0] else {
        panic!("expected message delta, got {:?}", events[0]);
    };
    assert_eq!((event.usage.input_tokens, event.usage.cache_read_input_tokens), (0, 4));
}

#[test]
fn parses_non_stream_output_to_message_response() {
    let value = json!({
        "id":"resp_9",
        "output":[
            {"type":"message","content":[{"type":"output_text","text":"hi"}]},
            {"type":"function_call","call_id":"c1","name":"read","arguments":"{\"p\":1}"}
        ],
        "usage":{"input_tokens":4,"output_tokens":2,
            "input_tokens_details":{"cached_tokens":3}}
    });
    let response = super::parse_responses_response(&value, "gpt-5.5", "");
    assert_eq!(response.id, "resp_9");
    assert_eq!(response.content.len(), 2);
    assert!(matches!(
        &response.content[0],
        OutputContentBlock::Text { text } if text == "hi"
    ));
    match &response.content[1] {
        OutputContentBlock::ToolUse { id, name, input } => {
            assert_eq!(id, "c1");
            assert_eq!(name, "read");
            assert_eq!(input, &json!({ "p": 1 }));
        }
        other => panic!("expected tool use, got {other:?}"),
    }
    assert_eq!(response.usage.input_tokens, 1);
    assert_eq!(response.usage.cache_read_input_tokens, 3);
    assert_eq!(response.usage.output_tokens, 2);
}

/// The true non-streaming `send_message` path (`parse_responses_response`)
/// assembles `MessageResponse.reasoning_replay` from the same `output` array
/// walk the streaming completed-response path uses, and records the entry in
/// the session-scoped cache fallback too.
#[test]
fn parses_non_stream_output_populates_reasoning_replay_and_caches_it() {
    let value = json!({
        "id":"resp_10",
        "output":[
            {"type":"reasoning","id":"rs_ns","encrypted_content":"OPAQUE-NS"},
            {"type":"function_call","call_id":"c_ns","name":"read","arguments":"{}"}
        ],
        "usage":{"input_tokens":1,"output_tokens":1}
    });
    let response = super::parse_responses_response(&value, "gpt-5.5", "session-ns");
    let replay = response
        .reasoning_replay
        .expect("non-streaming response must carry the assembled reasoning replay");
    assert_eq!(
        replay,
        json!([{"call_id": "c_ns", "items": [
            {"type": "reasoning", "id": "rs_ns", "encrypted_content": "OPAQUE-NS"}
        ]}])
    );

    // The same entry lands in the session-scoped cache fallback.
    let cached = reasoning_for_call("session-ns", "c_ns").expect("cached under its session");
    assert_eq!(cached[0]["encrypted_content"], json!("OPAQUE-NS"));
}

#[test]
fn stream_idle_timeout_defaults_and_env_override() {
    let _guard = env_lock();
    let key = super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV;
    let restore = std::env::var(key).ok();

    std::env::remove_var(key);
    assert_eq!(
        super::stream_idle_timeout(),
        Some(std::time::Duration::from_millis(
            super::CHATGPT_STREAM_IDLE_TIMEOUT_MS
        )),
        "default budget applies when unset"
    );

    std::env::set_var(key, "1500");
    assert_eq!(
        super::stream_idle_timeout(),
        Some(std::time::Duration::from_millis(1_500)),
        "valid override is honoured"
    );

    std::env::set_var(key, "0");
    assert_eq!(
        super::stream_idle_timeout(),
        None,
        "zero disables the idle timeout"
    );

    std::env::set_var(key, "not-a-number");
    assert_eq!(
        super::stream_idle_timeout(),
        Some(std::time::Duration::from_millis(
            super::CHATGPT_STREAM_IDLE_TIMEOUT_MS
        )),
        "garbage falls back to the default"
    );

    let startup_key = super::CHATGPT_STARTUP_NO_PROGRESS_TIMEOUT_ENV;
    let startup_restore = std::env::var(startup_key).ok();
    std::env::remove_var(startup_key);
    assert_eq!(
        super::startup_no_progress_timeout(),
        Some(std::time::Duration::from_millis(
            super::CHATGPT_STARTUP_NO_PROGRESS_TIMEOUT_MS
        ))
    );
    std::env::set_var(startup_key, "250");
    assert_eq!(
        super::startup_no_progress_timeout(),
        Some(std::time::Duration::from_millis(250))
    );
    std::env::set_var(startup_key, "0");
    assert_eq!(super::startup_no_progress_timeout(), None);

    match restore {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
    match startup_restore {
        Some(value) => std::env::set_var(startup_key, value),
        None => std::env::remove_var(startup_key),
    }
}

#[test]
fn startup_reasoning_extends_deadline_exactly_once() {
    let window = std::time::Duration::from_secs(240);
    let initial = std::time::Instant::now()
        .checked_add(window)
        .expect("initial deadline");
    let mut deadline = Some(initial);
    let mut extended = false;

    super::extend_startup_deadline_for_reasoning(
        &mut deadline,
        Some(window),
        &mut extended,
    );
    let once = deadline.expect("extended deadline");
    assert_eq!(once, initial.checked_add(window).unwrap());
    assert!(extended);

    super::extend_startup_deadline_for_reasoning(
        &mut deadline,
        Some(window),
        &mut extended,
    );
    assert_eq!(deadline, Some(once), "later reasoning must not extend again");
}

#[test]
fn terminal_failure_recovery_request_deescalates_xhigh() {
    let request = MessageRequest {
        model: "gpt-5.5".into(),
        messages: vec![InputMessage::user_text("hi")],
        effort: Some(EffortLevel::Xhigh),
        thinking: Some(ThinkingConfig::enabled(16_000)),
        stream: true,
        ..request(vec![], None, None)
    };

    let recovered = deescalated_recovery_request(&request).expect("xhigh has a lower effort");

    assert_eq!(recovered.effort, Some(EffortLevel::High));
    assert!(recovered.thinking.is_none());
    assert!(recovered.output_config.is_none());
}

/// Only a request above `high` has a lower effort for the last try to ask at.
/// The model's own choice, `high` and below, and `gpt-5.6-luna` at its floor have
/// the restarts.
#[test]
fn a_request_at_high_effort_or_below_has_no_lower_effort_to_ask_at() {
    for (model, effort) in [
        ("gpt-5.5", None),
        ("gpt-5.5", Some(EffortLevel::Low)),
        ("gpt-5.5", Some(EffortLevel::Medium)),
        ("gpt-5.5", Some(EffortLevel::High)),
        ("gpt-5.6-luna", Some(EffortLevel::Xhigh)),
    ] {
        let mut request = request_with_model(model, None);
        request.effort = effort;
        assert!(deescalated_recovery_request(&request).is_none(), "{model} {effort:?}");
    }
    // A band is judged by the rung that goes out, not by its top.
    let easy = banded_request("gpt-5.6-luna", "hi");
    assert_eq!(build_responses_request(&easy, "i", true)["reasoning"]["effort"], json!("xhigh"));
    assert!(deescalated_recovery_request(&easy).is_none());
    let hard = banded_request("gpt-5.6-luna", "please refactor this module");
    let last = deescalated_recovery_request(&hard).expect("a harder ask goes out above the floor");
    assert_eq!(build_responses_request(&hard, "i", true)["reasoning"]["effort"], json!("max"));
    assert_eq!(build_responses_request(&last, "i", true)["reasoning"]["effort"], json!("xhigh"));
}

/// The notice of the last try names the effort that goes out, the floor of
/// `gpt-5.6-luna` and the step down of an empty turn's retry included.
#[test]
fn the_last_try_names_the_effort_that_goes_out() {
    let mut after_an_empty_turn = request_with_model("gpt-5.6-sol", None);
    after_an_empty_turn.system = Some(vec![SystemBlock::Text {
        text: format!("{} answer now", super::EMPTY_RETRY_REMINDER_MARKER),
        cache_control: None,
    }]);
    for (mut request, effort) in [
        (request_with_model("gpt-5.6-sol", None), "high"),
        (request_with_model("gpt-5.6-luna", None), "xhigh"),
        (after_an_empty_turn, "medium"),
    ] {
        request.effort = Some(EffortLevel::Max);
        let last = deescalated_recovery_request(&request).expect("max has a lower effort");
        let body = build_responses_request(&last, "i", true);
        assert_eq!(body["reasoning"]["effort"], json!(effort));
        assert_eq!(super::last_try_label(&last), format!("no reason given; last try at {effort} effort"));
    }
}

#[test]
fn restart_is_armed_only_before_commit_and_within_budget() {
    // Pre-commit, retryable, budget available → restart.
    assert!(should_restart(false, true, 0, 5));
    assert!(should_restart(false, true, 4, 5));

    // Committed (output already surfaced) → never restart, even on a
    // retryable fault with budget left. This is the duplicate-output guard.
    assert!(!should_restart(true, true, 0, 5));

    // Non-retryable fault (e.g. auth) → propagate regardless of arming.
    assert!(!should_restart(false, false, 0, 5));

    // Budget exhausted → stop. `attempts == max_retries` is already spent.
    assert!(!should_restart(false, true, 5, 5));
    assert!(!should_restart(false, true, 6, 5));

    // Zero budget → no transparent restart at all (idle timeout still
    // surfaces as a retryable error for an outer caller to handle).
    assert!(!should_restart(false, true, 0, 0));
}

#[test]
fn idle_timeout_error_drives_a_restart_decision() {
    // The exact error the stalled-stream path raises must be classified as
    // restart-eligible while the turn is still re-armable.
    let err = ApiError::stream_idle_timeout(std::time::Duration::from_secs(90));
    assert!(should_restart(false, err.is_retryable(), 0, 5));
    assert!(!should_restart(true, err.is_retryable(), 0, 5));
}

#[test]
fn restart_commit_boundary_ignores_reasoning_prefix() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let reasoning_prefix = [
        json!({"type":"response.created","response":{"id":"r1"}}),
        json!({
            "type":"response.output_item.added",
            "output_index":0,
            "item":{"type":"reasoning"}
        }),
        json!({
            "type":"response.reasoning_summary_text.delta",
            "output_index":0,
            "delta":"Assessing implementation quality"
        }),
    ];

    for value in reasoning_prefix {
        for event in state.ingest(&value) {
            assert!(
                !crosses_restart_commit_boundary(&event),
                "reasoning/bookkeeping event should remain replay-safe: {event:?}"
            );
        }
    }

    let text_events = state.ingest(&json!({
        "type":"response.output_text.delta",
        "output_index":1,
        "delta":"visible"
    }));
    assert!(
        text_events.iter().any(crosses_restart_commit_boundary),
        "visible answer text must lock out transparent restart"
    );
}

#[test]
fn backoff_grows_then_caps() {
    let client = super::ChatGptBackendClient::new("token", None).with_retry_policy(
        5,
        std::time::Duration::from_millis(500),
        std::time::Duration::from_secs(4),
    );
    // 500ms · 2^(n-1): 500, 1000, 2000, then capped at 4s. The method now
    // delegates to the shared `providers::backoff_for_attempt`, which returns a
    // `Result` (Err on shift overflow) — unified with the OpenAI/Anthropic path.
    assert_eq!(
        client.backoff_for_attempt(1).unwrap(),
        std::time::Duration::from_millis(500)
    );
    assert_eq!(
        client.backoff_for_attempt(2).unwrap(),
        std::time::Duration::from_secs(1)
    );
    assert_eq!(
        client.backoff_for_attempt(3).unwrap(),
        std::time::Duration::from_secs(2)
    );
    assert_eq!(
        client.backoff_for_attempt(4).unwrap(),
        std::time::Duration::from_secs(4)
    );
    // A far-out attempt overflows the doubling shift and surfaces a
    // BackoffOverflow error rather than saturating; production caps retries far
    // below this, so the `?` at the call site never trips it in practice.
    assert!(client.backoff_for_attempt(40).is_err());
}

/// The time scale of this file's stall tests (t-136206). Each one's windows, gaps, backoffs and
/// bounds are written at scale 1 and multiplied by this, so every test keeps its own ratios and
/// claims what it claimed. The fake backend of each test runs on the client's own runtime thread:
/// a runner that does not schedule that thread for longer than a test's margin (its window less
/// its gap) cuts a stream whose server never stopped. At scale 1 the tightest margins were about
/// 80 ms (continuous reasoning) and 90 ms (scene F), and failed CI runs recorded overruns of about
/// 110 ms (scene F) and 220 ms (scene E, 2026-11-19).
const STALL_SCALE: u64 = 5;

/// `ms` milliseconds at scale 1, on the stall tests' scale.
const fn stall_ms(ms: u64) -> std::time::Duration {
    std::time::Duration::from_millis(ms * STALL_SCALE)
}

/// [`stall_ms`] as a window setting takes it: whole milliseconds.
fn stall_env(ms: u64) -> String {
    stall_ms(ms).as_millis().to_string()
}

/// Run the calling stall test in a child process of this test binary, unless this process is
/// that child (t-136206). A stall test sets its windows in the process environment, so it holds
/// [`env_lock`] for its whole run; in a child of its own nobody else wants that lock, and the
/// parent takes it only to start the child. So the stall tests run side by side, not one after
/// another. Returns `true` in the parent once the child passed its one test, and `false` in the
/// child, which runs the test's body. Call it first thing on the test's own thread: the test is
/// named by that thread.
fn delegated_to_own_process() -> bool {
    if test_own_process::is_child() {
        return false;
    }
    // The child starts with the environment as it stands under the lock: no other test's windows
    // or credential roots are set in it. Its scene measurements and any panic go where this
    // test's own output goes.
    test_own_process::run(|_| env_lock());
    true
}

/// A transport that sends only SSE comments is alive at the socket layer but
/// has made no model progress. Those keep-alives must not postpone the startup
/// deadline; the uncommitted request is safe to restart exactly once here.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn response_header_stall_is_bounded_before_stream_construction() {
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;
    if delegated_to_own_process() {
        return;
    }

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut scratch = [0u8; 1024];
        let _ = socket.read(&mut scratch).await;
        // Accept the request but never send an HTTP status line or headers.
        tokio::time::sleep(stall_ms(5_000)).await;
    });

    let idle_key = super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV;
    let startup_key = super::CHATGPT_STARTUP_NO_PROGRESS_TIMEOUT_ENV;
    let restore_idle = std::env::var(idle_key).ok();
    let restore_startup = std::env::var(startup_key).ok();
    std::env::set_var(idle_key, stall_env(100));
    std::env::set_var(startup_key, stall_env(1000));

    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"));
    let started = std::time::Instant::now();
    let error = client
        .stream_message(&request(vec![InputMessage::user_text("hi")], None, None))
        .await
        .expect_err("an unanswered HTTP open must time out");

    match restore_idle {
        Some(value) => std::env::set_var(idle_key, value),
        None => std::env::remove_var(idle_key),
    }
    match restore_startup {
        Some(value) => std::env::set_var(startup_key, value),
        None => std::env::remove_var(startup_key),
    }
    server.abort();

    assert!(
        error.to_string().contains("stream_idle_timeout"),
        "the shorter byte-idle budget should classify the header stall: {error}"
    );
    assert!(
        started.elapsed() < stall_ms(800),
        "header timeout must fire without waiting for the server task"
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn keepalive_only_stream_restarts_at_startup_progress_deadline() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    if delegated_to_own_process() {
        return;
    }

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
        let keepalive_writer = tokio::spawn(async move {
            for _ in 0..40 {
                if first.write_all(b": keepalive\n\n").await.is_err() {
                    break;
                }
                if first.flush().await.is_err() {
                    break;
                }
                tokio::time::sleep(stall_ms(20)).await;
            }
        });

        let (mut second, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r2\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
            "\"item\":{\"type\":\"message\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,",
            "\"delta\":\"recovered after keepalive stall\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
            "{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        let _ = keepalive_writer.await;
    });

    let startup_key = super::CHATGPT_STARTUP_NO_PROGRESS_TIMEOUT_ENV;
    let restore = std::env::var(startup_key).ok();
    std::env::set_var(startup_key, stall_env(150));
    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            1,
            stall_ms(10),
            stall_ms(20),
        );
    let mut stream = client
        .stream_message(&request(vec![InputMessage::user_text("hi")], None, None))
        .await
        .expect("open stream");

    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("restart should recover") {
        if let StreamEvent::ContentBlockDelta(delta) = event {
            if let ContentBlockDelta::TextDelta { text: chunk } = delta.delta {
                text.push_str(&chunk);
            }
        }
    }
    match restore {
        Some(value) => std::env::set_var(startup_key, value),
        None => std::env::remove_var(startup_key),
    }
    server.await.unwrap();

    assert_eq!(text, "recovered after keepalive stall");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// Reasoning summary events are response-level events, so they are progress: a
/// stream that keeps reasoning past two windows keeps its connection and answers
/// on it. Before t-43970 the first reasoning delta granted one extension and the
/// stream was cut at two windows, whatever came after. That cap on endless
/// reasoning is gone by design (see the t-43970 report).
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn continuous_reasoning_is_progress_and_keeps_its_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    if delegated_to_own_process() {
        return;
    }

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
        first
            .write_all(concat!(
                "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n",
                "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
                "\"item\":{\"type\":\"reasoning\"}}\n\n",
            ).as_bytes())
            .await
            .unwrap();
        // Forty reasoning summary deltas a fifth of the window apart (20 ms at
        // scale 1): eight windows of reasoning with no gap longer than one window.
        for _ in 0..40 {
            first
                .write_all(concat!(
                    "data: {\"type\":\"response.reasoning_summary_text.delta\",",
                    "\"output_index\":0,\"delta\":\"still thinking\"}\n\n",
                ).as_bytes())
                .await
                .unwrap();
            first.flush().await.unwrap();
            tokio::time::sleep(stall_ms(20)).await;
        }
        first
            .write_all(concat!(
                "data: {\"type\":\"response.output_item.added\",\"output_index\":1,",
                "\"item\":{\"type\":\"message\"}}\n\n",
                "data: {\"type\":\"response.output_text.delta\",\"output_index\":1,",
                "\"delta\":\"reasoned for eight windows\"}\n\n",
                "data: {\"type\":\"response.output_item.done\",\"output_index\":1}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
                "{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
            ).as_bytes())
            .await
            .unwrap();
        first.flush().await.unwrap();
    });

    let startup_key = super::CHATGPT_STARTUP_NO_PROGRESS_TIMEOUT_ENV;
    let restore_startup = std::env::var(startup_key).ok();
    std::env::set_var(startup_key, stall_env(100));
    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            1,
            stall_ms(10),
            stall_ms(20),
        );
    let mut stream = client
        .stream_message(&request(vec![InputMessage::user_text("hi")], None, None))
        .await
        .expect("open stream");

    let outcome = tokio::time::timeout(stall_ms(5_000), async {
        let mut text = String::new();
        while let Some(event) = stream.next_event().await? {
            if let StreamEvent::ContentBlockDelta(delta) = event {
                if let ContentBlockDelta::TextDelta { text: chunk } = delta.delta {
                    text.push_str(&chunk);
                }
            }
        }
        Ok::<_, ApiError>(text)
    })
    .await;
    match restore_startup {
        Some(value) => std::env::set_var(startup_key, value),
        None => std::env::remove_var(startup_key),
    }
    server.await.unwrap();
    let text = outcome
        .expect("reasoning that keeps coming is progress: the stream must finish")
        .expect("the first connection carries the answer");

    assert_eq!(text, "reasoned for eight windows");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no reconnect while reasoning keeps coming"
    );
}

/// End-to-end proof that a pre-commit stall recovers over a real socket:
/// the mock server's first connection sends only headers and then hangs
/// (the silent-reasoning case), and the second connection serves a full SSE
/// turn. With a sub-second idle budget the stream must idle out, restart,
/// and yield the recovered text — exactly once, with no error.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn stalled_precommit_stream_restarts_and_recovers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    if delegated_to_own_process() {
        return;
    }

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        // Connection 1: send headers, then go silent forever (until the
        // client gives up and drops us). This is the stalled stream.
        let (mut first, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut scratch = [0u8; 1024];
        let _ = first.read(&mut scratch).await;
        first
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        first.flush().await.unwrap();
        // Hold the first connection open without blocking the listener from
        // accepting the client's restart (real HTTP servers accept both
        // concurrently).
        let first_holder = tokio::spawn(async move {
            tokio::time::sleep(stall_ms(5_000)).await;
            drop(first);
        });

        // Connection 2 (the restart): serve a complete SSE turn.
        let (mut second, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
            "\"item\":{\"type\":\"message\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,",
            "\"delta\":\"recovered\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
            "{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        tokio::time::sleep(stall_ms(50)).await;
        first_holder.abort();
    });

    // Sub-second idle budget so the stalled connection trips quickly.
    std::env::set_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV, stall_env(300));
    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            3,
            stall_ms(10),
            stall_ms(50),
        );

    let request = MessageRequest {
        messages: vec![InputMessage::user_text("hi")],
        ..request(vec![], None, None)
    };
    let mut stream = client.stream_message(&request).await.expect("open stream");

    let mut text = String::new();
    let mut events = 0;
    while let Some(event) = stream.next_event().await.expect("no error after restart") {
        events += 1;
        if let StreamEvent::ContentBlockDelta(delta) = &event {
            if let ContentBlockDelta::TextDelta { text: chunk } = &delta.delta {
                text.push_str(chunk);
            }
        }
    }
    std::env::remove_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV);
    server.await.unwrap();

    assert_eq!(
        text, "recovered",
        "recovered turn must stream after restart"
    );
    assert!(events > 0, "stream should yield events");
    // The server was hit exactly twice: the stalled attempt + the restart.
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// A response body that terminates before its declared length makes reqwest fail
/// while reading `Response::chunk`, not while opening the response. It must be
/// retried before a text or tool-argument commit exactly like a stalled stream.
#[tokio::test]
async fn truncated_precommit_response_body_restarts_and_recovers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut scratch = [0u8; 4096];
        let _ = first.read(&mut scratch).await;
        // The content length deliberately exceeds the actual SSE payload. A
        // peer close after this write therefore becomes reqwest's body-decode
        // error on the next `Response::chunk()` call.
        let incomplete = "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n";
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            incomplete.len() + 64
        );
        first.write_all(head.as_bytes()).await.unwrap();
        first.write_all(incomplete.as_bytes()).await.unwrap();
        first.flush().await.unwrap();
        drop(first);

        let (mut second, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r2\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
            "\"item\":{\"type\":\"message\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,",
            "\"delta\":\"recovered after truncated body\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
            "{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
    });

    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            1,
            std::time::Duration::from_millis(1),
            std::time::Duration::from_millis(1),
        );
    let mut stream = client
        .stream_message(&request(vec![InputMessage::user_text("hi")], None, None))
        .await
        .expect("open initial stream");

    let mut text = String::new();
    while let Some(event) = stream
        .next_event()
        .await
        .expect("truncated pre-commit body should restart")
    {
        if let StreamEvent::ContentBlockDelta(delta) = event {
            if let ContentBlockDelta::TextDelta { text: chunk } = delta.delta {
                text.push_str(&chunk);
            }
        }
    }
    server.await.unwrap();

    assert_eq!(text, "recovered after truncated body");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn restart_budget_exhaustion_is_structural() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    if delegated_to_own_process() {
        return;
    }

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        let mut holders = Vec::new();
        for _ in 0..2 {
            let (mut conn, _) = listener.accept().await.unwrap();
            server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut scratch = [0u8; 1024];
            let _ = conn.read(&mut scratch).await;
            conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
                .await
                .unwrap();
            conn.flush().await.unwrap();
            holders.push(tokio::spawn(async move {
                tokio::time::sleep(stall_ms(600)).await;
                drop(conn);
            }));
        }
        for holder in holders {
            holder.await.unwrap();
        }
    });

    std::env::set_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV, stall_env(300));
    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            1,
            stall_ms(10),
            stall_ms(50),
        );
    let request = MessageRequest {
        messages: vec![InputMessage::user_text("hi")],
        ..request(vec![], None, None)
    };
    let mut stream = client.stream_message(&request).await.expect("open stream");

    let error = stream.next_event().await.expect_err("budget exhausted");
    std::env::remove_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV);
    assert!(
        matches!(
            error,
            ApiError::RetriesExhausted { attempts: 2, last_error }
                if matches!(last_error.as_ref(), ApiError::StreamApi { error_type, .. }
                    if error_type.as_deref() == Some("stream_idle_timeout"))
        ),
        "expected exhausted wrapper around the final idle-timeout"
    );
    server.await.unwrap();
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// The real terminal frame a Codex refusal that names no reason takes: per the
/// Responses schema `ResponseError` carries `code` AND `message` together, or is
/// `null`, so `"error": null` is the only legal shape for "refused, no reason".
const UNATTRIBUTED_FAILURE_FRAME: &str = concat!(
    "data: {\"type\":\"response.failed\",",
    "\"response\":{\"id\":\"resp_x\",\"status\":\"failed\",\"error\":null}}\n\n",
);

const SHED_RECOVERY_FRAMES: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"recovered after shed\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r_shed\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":2}}}\n\n",
);

/// Read one whole HTTP request (headers + `content-length` body) so a test can
/// assert on what was actually sent — a single `read` would truncate the
/// multi-megabyte image body these tests are about.
async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;

    let mut raw = Vec::new();
    let mut chunk = vec![0u8; 16 * 1024];
    let mut header_end = None;
    while header_end.is_none() {
        let read = socket.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..read]);
        header_end = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|position| position + 4);
    }
    if let Some(start) = header_end {
        let head = String::from_utf8_lossy(&raw[..start]).to_ascii_lowercase();
        let length = head
            .split("content-length:")
            .nth(1)
            .and_then(|rest| rest.split("\r\n").next())
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while raw.len() - start < length {
            let read = socket.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

/// Serve one scripted SSE body per successive connection, recording every
/// request body. `None` drops the connection unanswered — the shape a refused
/// request takes.
async fn scripted_responses_backend(
    listener: tokio::net::TcpListener,
    script: Vec<Option<&'static str>>,
    bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    use tokio::io::AsyncWriteExt;

    for reply in script {
        // A connection given up before it asked anything is not a request.
        let (mut socket, request) = loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let request = read_http_request(&mut socket).await;
            if !request.is_empty() {
                break (socket, request);
            }
        };
        bodies.lock().expect("bodies lock").push(request);
        let Some(body) = reply else {
            drop(socket);
            continue;
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        drop(socket);
    }
}

/// Drive one turn against a scripted backend.
///
/// Returns the events the caller actually received, the error that ended the
/// turn (if any), and the raw request bodies the backend saw. Events and error
/// are returned SEPARATELY on purpose: a turn that surfaces text and then fails
/// must be distinguishable from one that swallows the text, and a `Result`
/// return would discard exactly that evidence.
async fn drive_scripted_turn(
    messages: Vec<InputMessage>,
    script: Vec<Option<&'static str>>,
) -> (Vec<StreamEvent>, Option<ApiError>, Vec<String>) {
    let request = MessageRequest {
        messages,
        ..request(vec![], None, None)
    };
    // No restarts: the connection sequence is then exactly the initial stream
    // and any shed retry.
    drive_scripted_request(&request, 0, script, &SceneNotices::default()).await
}

/// [`drive_scripted_turn`] for a request and a number of restarts of the
/// caller's, keeping the notices the stream raised in `notices`.
async fn drive_scripted_request(
    request: &MessageRequest,
    restarts: u32,
    script: Vec<Option<&'static str>>,
    notices: &SceneNotices,
) -> (Vec<StreamEvent>, Option<ApiError>, Vec<String>) {
    drive_scripted_request_within(super::MAX_RESTART_WALLCLOCK, request, restarts, script, notices).await
}

/// [`drive_scripted_request`] with `ceiling` for the restarts of one failure.
async fn drive_scripted_request_within(
    ceiling: std::time::Duration,
    request: &MessageRequest,
    restarts: u32,
    script: Vec<Option<&'static str>>,
    notices: &SceneNotices,
) -> (Vec<StreamEvent>, Option<ApiError>, Vec<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let server = tokio::spawn(scripted_responses_backend(
        listener,
        script,
        bodies.clone(),
    ));

    let mut client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            restarts,
            std::time::Duration::from_millis(1),
            std::time::Duration::from_millis(1),
        );
    client.max_restart_wallclock = ceiling;
    let sink = notices.clone();
    let mut stream = client
        .stream_message(request)
        .await
        .expect("open stream")
        .with_retry_notice_callback(move |notice| sink.lock().unwrap().push(notice));

    let mut events = Vec::new();
    let failure = loop {
        match stream.next_event().await {
            Ok(Some(event)) => events.push(event),
            Ok(None) => break None,
            Err(error) => break Some(error),
        }
    };
    server.abort();
    let captured = bodies.lock().expect("bodies lock").clone();
    (events, failure, captured)
}

/// Whether the turn surfaced `text` as a streamed text delta.
fn surfaced_text(events: &[StreamEvent], text: &str) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                delta: ContentBlockDelta::TextDelta { text: delta },
                ..
            }) if delta == text
        )
    })
}

/// A tool result carrying `bytes` of staged screenshot, the shape a browser/MCP
/// screenshot tool produces and every later request then replays.
fn screenshot_tool_result(bytes: usize) -> InputMessage {
    InputMessage {
        role: "user".to_string(),
        content: vec![InputContentBlock::ToolResult {
            tool_use_id: "call_screenshot".to_string(),
            content: vec![
                crate::types::ToolResultContentBlock::Text {
                    text: "screenshot captured".to_string(),
                },
                crate::types::ToolResultContentBlock::Image {
                    source: ImageSource {
                        kind: "base64".to_string(),
                        media_type: "image/png".to_string(),
                        data: format!("SHEDMARKER{}", "A".repeat(bytes)),
                    },
                },
            ],
            is_error: false,
            cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: None,
    }
}

/// Reproduction of the reported browser/MCP screenshot failure, end to end: the
/// backend refuses with `"error": null` and the ladder is spent.
///
/// Every attempt so far carried the identical payload, so the turn may not die
/// there: the accumulated screenshot is shed once and the retry — the first
/// request whose bytes actually differ — completes. The shed body must keep the
/// `[image image/png]` placeholder (the model still learns an image was there)
/// while carrying none of the pixels.
#[tokio::test]
async fn image_heavy_refusal_sheds_the_screenshot_and_recovers() {
    let (events, failure, bodies) = drive_scripted_turn(
        vec![screenshot_tool_result(1_200_000)],
        vec![
            Some(UNATTRIBUTED_FAILURE_FRAME),
            Some(SHED_RECOVERY_FRAMES),
        ],
    )
    .await;

    assert!(failure.is_none(), "the shed retry must recover the turn");
    assert!(
        surfaced_text(&events, "recovered after shed"),
        "recovered text was not surfaced: {events:?}"
    );

    assert_eq!(bodies.len(), 2, "initial stream, then the shed retry");
    assert!(
        bodies[0].contains("SHEDMARKER"),
        "the first request must carry the screenshot"
    );
    assert!(
        !bodies[1].contains("SHEDMARKER"),
        "the shed retry must carry none of the image bytes"
    );
    assert!(
        bodies[1].contains("[image image/png]"),
        "the shed retry must keep the placeholder: {}",
        &bodies[1][..bodies[1].len().min(2000)]
    );
}

/// The shape a real browser/MCP session has: every screenshot is stored beside
/// a much larger TEXT artifact (accessibility snapshot, DOM dump, network
/// listing), so the session that motivated this carries more text than pixels.
///
/// Requiring the images to be an outright majority would decline exactly this
/// case and let the turn die, which is why the gate asks for a third instead.
#[tokio::test]
async fn screenshot_beside_bigger_snapshot_text_is_still_shed() {
    let snapshot_text = InputMessage {
        role: "user".to_string(),
        content: vec![InputContentBlock::ToolResult {
            tool_use_id: "call_snapshot".to_string(),
            content: vec![crate::types::ToolResultContentBlock::Text {
                text: "a11y-node ".repeat(200_000),
            }],
            is_error: false,
            cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: None,
    };

    // Images are the minority (1.2 MB against 2 MB of snapshot text) but still a
    // leading term, so shedding is the move that can plausibly rescue the turn.
    let (events, failure, bodies) = drive_scripted_turn(
        vec![screenshot_tool_result(1_200_000), snapshot_text],
        vec![
            Some(UNATTRIBUTED_FAILURE_FRAME),
            Some(SHED_RECOVERY_FRAMES),
        ],
    )
    .await;

    assert!(
        failure.is_none(),
        "a text-heavy browser session must still get its shed retry: {failure:?}"
    );
    assert!(surfaced_text(&events, "recovered after shed"), "{events:?}");
    assert_eq!(bodies.len(), 2, "the shed retry must be spent");
    assert!(
        !bodies[1].contains("SHEDMARKER"),
        "the shed retry must carry none of the image bytes"
    );
    assert!(
        bodies[1].contains("a11y-node"),
        "only the pixels are shed; the text artifact stays"
    );
}

/// One small image is not evidence of a size problem. The identical wire
/// failure must spend no extra request and surface exactly as before —
/// `RetriesExhausted` wrapping a `Transient` fault, so the ordinary retry /
/// model-fallback path is untouched.
#[tokio::test]
async fn small_image_refusal_is_not_shed() {
    let (_events, failure, bodies) = drive_scripted_turn(
        vec![screenshot_tool_result(64)],
        vec![Some(UNATTRIBUTED_FAILURE_FRAME), Some(SHED_RECOVERY_FRAMES)],
    )
    .await;

    let error = failure.expect("a small-image refusal must still surface");
    assert!(matches!(error, ApiError::RetriesExhausted { .. }), "{error}");
    assert_eq!(
        error.provider_error_class(),
        crate::error::ProviderErrorClass::Transient,
        "classification must be untouched: {error}"
    );
    assert_eq!(bodies.len(), 1, "no shed retry may be spent: {bodies:?}");
}

/// A text-only turn has nothing to shed, so the refusal surfaces unchanged.
#[tokio::test]
async fn text_only_refusal_is_not_shed() {
    let (_events, failure, bodies) = drive_scripted_turn(
        vec![InputMessage::user_text("hi")],
        vec![Some(UNATTRIBUTED_FAILURE_FRAME), Some(SHED_RECOVERY_FRAMES)],
    )
    .await;

    let error = failure.expect("a text-only refusal must still surface");
    assert!(matches!(error, ApiError::RetriesExhausted { .. }), "{error}");
    assert_eq!(
        error.provider_error_class(),
        crate::error::ProviderErrorClass::Transient,
        "{error}"
    );
    assert_eq!(bodies.len(), 1, "no shed retry may be spent: {bodies:?}");
}

/// One transport chunk can carry visible text AND the terminal failure frame.
///
/// Three things must all hold for that chunk. The text the backend already
/// produced must reach the caller — it is valid output, and swallowing it is a
/// silent loss. It must be delivered exactly once, never re-sent behind a
/// recovered response. And because it crossed the commit boundary on its way
/// out, the turn may not be replayed afterwards: no shed, no restart, no last
/// try at a lower effort, so the backend is contacted exactly once.
#[tokio::test]
async fn same_chunk_text_and_failure_surfaces_text_then_the_error() {
    const COMMITTED_THEN_FAILED: &str = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"already streamed\"}\n\n",
        "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":null}}\n\n",
    );

    let (events, failure, bodies) = drive_scripted_turn(
        vec![screenshot_tool_result(1_200_000)],
        vec![Some(COMMITTED_THEN_FAILED), Some(SHED_RECOVERY_FRAMES)],
    )
    .await;

    assert!(
        surfaced_text(&events, "already streamed"),
        "text decoded before the failure must still reach the caller: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                    delta: ContentBlockDelta::TextDelta { .. },
                    ..
                })
            ))
            .count(),
        1,
        "and exactly once — a recovered response must not repeat it: {events:?}"
    );

    let error = failure.expect("a committed failure must still propagate");
    assert!(
        matches!(error, ApiError::StreamApi { .. }),
        "a committed failure is not wrapped as exhausted: {error}"
    );
    assert_eq!(bodies.len(), 1, "a committed turn must not re-open: {bodies:?}");
}

/// When the shed retry is refused too, the turn surfaces the original exhausted
/// error and stops — the one-shot flag must not let a second shed run.
#[tokio::test]
async fn shed_retry_failure_surfaces_the_original_error_once() {
    let (_events, failure, bodies) = drive_scripted_turn(
        vec![screenshot_tool_result(1_200_000)],
        vec![
            Some(UNATTRIBUTED_FAILURE_FRAME),
            Some(UNATTRIBUTED_FAILURE_FRAME),
            Some(SHED_RECOVERY_FRAMES),
        ],
    )
    .await;

    let error = failure.expect("a twice-refused turn must surface");
    assert!(matches!(error, ApiError::RetriesExhausted { .. }), "{error}");
    assert_eq!(bodies.len(), 2, "exactly one shed retry");
}

/// The answer a last try gets.
const LAST_TRY_FRAMES: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"answered at last\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r_last\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":2}}}\n\n",
);

/// A turn at an effort above the one the last try asks at.
fn top_effort_request() -> MessageRequest {
    MessageRequest {
        effort: Some(EffortLevel::Xhigh),
        ..request_with_model("gpt-5.5", None)
    }
}

/// The effort a recorded request asked for.
fn sent_effort(raw: &str) -> serde_json::Value {
    let body = raw.split_once("\r\n\r\n").expect("an HTTP body").1;
    let body: serde_json::Value = serde_json::from_str(body).expect("a JSON body");
    body["reasoning"]["effort"].clone()
}

/// A stream that keeps failing without a reason is asked the same question
/// again first. Once the restarts are spent, zo asks a last time at a lower
/// effort, and one notice names it.
#[tokio::test]
async fn a_nameless_failure_lowers_the_effort_once_last_and_says_so() {
    let notices = SceneNotices::default();
    let (events, failure, bodies) = drive_scripted_request(
        &top_effort_request(),
        1,
        vec![
            Some(UNATTRIBUTED_FAILURE_FRAME),
            Some(UNATTRIBUTED_FAILURE_FRAME),
            Some(LAST_TRY_FRAMES),
        ],
        &notices,
    )
    .await;

    assert!(failure.is_none(), "the last try must recover the turn: {failure:?}");
    assert!(surfaced_text(&events, "answered at last"), "{events:?}");
    let efforts: Vec<_> = bodies.iter().map(|raw| sent_effort(raw)).collect();
    assert_eq!(efforts, [json!("xhigh"), json!("xhigh"), json!("high")]);

    let notices = notices.lock().unwrap();
    assert_eq!(notices.len(), 2, "one restart and the last try: {notices:?}");
    assert!(!notices[0].label.contains("effort"), "{notices:?}");
    assert_eq!(notices[1].label, "no reason given; last try at high effort");
    assert_eq!((notices[1].attempt, notices[1].max_attempts), (2, 2));
}

/// The restarts end by their ceiling as well as by their count: the last try
/// is made then too, and it is the last there too.
#[tokio::test]
async fn the_last_try_is_made_when_time_ends_the_restarts() {
    for (last, failed) in [(LAST_TRY_FRAMES, false), (UNATTRIBUTED_FAILURE_FRAME, true)] {
        let (events, failure, bodies) = drive_scripted_request_within(
            std::time::Duration::ZERO,
            &top_effort_request(),
            7,
            vec![Some(UNATTRIBUTED_FAILURE_FRAME), Some(last), Some(LAST_TRY_FRAMES)],
            &SceneNotices::default(),
        )
        .await;
        assert_eq!(failure.is_some(), failed, "{failure:?}");
        assert_eq!(surfaced_text(&events, "answered at last"), !failed, "{events:?}");
        let efforts: Vec<_> = bodies.iter().map(|raw| sent_effort(raw)).collect();
        assert_eq!(efforts, [json!("xhigh"), json!("high")]);
    }
}

/// With images, the request goes out once without them and once more at a lower
/// effort, still without them. A failure that names a code is not one without a
/// reason: no lower effort answers it.
#[tokio::test]
async fn the_last_try_follows_the_images_and_only_a_failure_without_a_reason() {
    const NAMED_FAILURE_FRAME: &str = concat!(
        "data: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_x\",\"status\":\"failed\",",
        "\"error\":{\"code\":\"server_error\",\"message\":null}}}\n\n",
    );
    let request = MessageRequest {
        messages: vec![screenshot_tool_result(1_200_000)],
        ..top_effort_request()
    };
    for (frame, sent) in [
        (UNATTRIBUTED_FAILURE_FRAME, vec![("xhigh", true), ("xhigh", false), ("high", false)]),
        (NAMED_FAILURE_FRAME, vec![("xhigh", true), ("xhigh", false)]),
    ] {
        let (_events, failure, bodies) =
            drive_scripted_request(&request, 0, vec![Some(frame); 5], &SceneNotices::default()).await;
        assert!(matches!(failure, Some(ApiError::RetriesExhausted { .. })), "{failure:?}");
        let seen: Vec<_> = bodies.iter().map(|raw| (sent_effort(raw), raw.contains("SHEDMARKER"))).collect();
        let sent: Vec<_> = sent.into_iter().map(|(effort, images)| (json!(effort), images)).collect();
        assert_eq!(seen, sent);
    }
}

/// The last try is the last, whether the backend refuses it too or drops its
/// connection: the turn ends with the failure before it, and nothing is sent
/// after it.
#[tokio::test]
async fn a_last_try_that_fails_ends_the_turn() {
    for last in [Some(UNATTRIBUTED_FAILURE_FRAME), None] {
        let (_events, failure, bodies) = drive_scripted_request(
            &top_effort_request(),
            1,
            vec![
                Some(UNATTRIBUTED_FAILURE_FRAME),
                Some(UNATTRIBUTED_FAILURE_FRAME),
                last,
                Some(LAST_TRY_FRAMES),
            ],
            &SceneNotices::default(),
        )
        .await;

        let error = failure.expect("a turn that keeps failing must surface");
        assert!(matches!(error, ApiError::RetriesExhausted { attempts: 3, .. }), "{error}");
        assert_eq!(bodies.len(), 3, "nothing may be sent after the last try");
    }
}

/// Same socket-level proof as the empty pre-commit stall, but with the
/// real gpt-5.5 shape that triggered the TUI freeze: Responses emits
/// message/reasoning frames, then goes silent before any visible answer text
/// or tool arguments. Those frames are safe to replay, so the stream must
/// still restart instead of wedging the turn until the user interrupts.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn stalled_stream_after_reasoning_prefix_restarts_and_recovers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    if delegated_to_own_process() {
        return;
    }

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
        let first_body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
            "\"item\":{\"type\":\"reasoning\"}}\n\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",",
            "\"output_index\":0,\"delta\":\"Assessing implementation quality\"}\n\n",
        );
        first
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        first.write_all(first_body.as_bytes()).await.unwrap();
        first.flush().await.unwrap();
        let first_holder = tokio::spawn(async move {
            tokio::time::sleep(stall_ms(5_000)).await;
            drop(first);
        });

        let (mut second, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = second.read(&mut scratch).await;
        let second_body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r2\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
            "\"item\":{\"type\":\"message\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,",
            "\"delta\":\"recovered\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
            "{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            second_body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(second_body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        tokio::time::sleep(stall_ms(50)).await;
        first_holder.abort();
    });

    std::env::set_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV, stall_env(300));
    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            3,
            stall_ms(10),
            stall_ms(50),
        );

    let request = MessageRequest {
        messages: vec![InputMessage::user_text("hi")],
        ..request(vec![], None, None)
    };
    let mut stream = client.stream_message(&request).await.expect("open stream");

    let mut text = String::new();
    let mut reasoning_chunks = 0;
    while let Some(event) = stream.next_event().await.expect("restart should recover") {
        if let StreamEvent::ContentBlockDelta(delta) = &event {
            match &delta.delta {
                ContentBlockDelta::TextDelta { text: chunk } => text.push_str(chunk),
                ContentBlockDelta::ThinkingDelta { .. } => reasoning_chunks += 1,
                _ => {}
            }
        }
    }
    std::env::remove_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV);
    server.await.unwrap();

    assert_eq!(reasoning_chunks, 1, "first attempt surfaced reasoning");
    assert_eq!(
        text, "recovered",
        "second attempt should stream the recovered answer"
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

// The mid-stream restart notice callback fires when a pre-commit stall
// transparently re-opens the upstream connection — the otherwise-silent pause
// a live UI needs to show as "reconnecting" instead of a freeze.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn mid_stream_restart_invokes_retry_notice_callback() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    if delegated_to_own_process() {
        return;
    }

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        // First attempt: emit only a reasoning prefix (no commit), then go
        // silent so the per-chunk idle timeout fires and forces a restart.
        let (mut first, _) = listener.accept().await.unwrap();
        let mut scratch = [0u8; 1024];
        let _ = first.read(&mut scratch).await;
        let first_body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
            "\"item\":{\"type\":\"reasoning\"}}\n\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",",
            "\"output_index\":0,\"delta\":\"thinking\"}\n\n",
        );
        first
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        first.write_all(first_body.as_bytes()).await.unwrap();
        first.flush().await.unwrap();
        let first_holder = tokio::spawn(async move {
            tokio::time::sleep(stall_ms(5_000)).await;
            drop(first);
        });

        // Second attempt: a clean, complete turn.
        let (mut second, _) = listener.accept().await.unwrap();
        let _ = second.read(&mut scratch).await;
        let second_body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r2\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
            "\"item\":{\"type\":\"message\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,",
            "\"delta\":\"ok\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
            "{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            second_body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(second_body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        tokio::time::sleep(stall_ms(50)).await;
        first_holder.abort();
    });

    std::env::set_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV, stall_env(300));
    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(
            3,
            stall_ms(10),
            stall_ms(50),
        );

    let request = MessageRequest {
        messages: vec![InputMessage::user_text("hi")],
        ..request(vec![], None, None)
    };

    let notices = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u32, u32)>::new()));
    let sink = notices.clone();
    let mut stream = client
        .stream_message(&request)
        .await
        .expect("open stream")
        .with_retry_notice_callback(move |notice| {
            sink.lock()
                .unwrap()
                .push((notice.attempt, notice.max_attempts));
        });

    while let Some(_event) = stream.next_event().await.expect("restart should recover") {}
    std::env::remove_var(super::CHATGPT_STREAM_IDLE_TIMEOUT_ENV);
    server.await.unwrap();

    let seen = notices.lock().unwrap().clone();
    assert!(
        !seen.is_empty(),
        "a mid-stream transparent restart must fire the retry-notice callback"
    );
    assert_eq!(seen[0], (1, 3), "first restart is attempt 1 of max_retries 3");
}

#[tokio::test]
async fn default_retry_budget_recovers_on_eighth_attempt() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();
    let server = tokio::spawn(async move {
        for attempt in 1..=8 {
            let (mut connection, _) = listener.accept().await.unwrap();
            server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut request = [0u8; 4096];
            let _ = connection.read(&mut request).await;
            let body = if attempt < 8 {
                "data: {\"type\":\"error\",\"code\":\"server_error\",\"message\":\"retry\"}\n\n"
            } else {
                concat!(
                    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r8\"}}\n\n",
                    "data: {\"type\":\"response.output_item.added\",\"output_index\":0,",
                    "\"item\":{\"type\":\"message\"}}\n\n",
                    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,",
                    "\"delta\":\"recovered\"}\n\n",
                    "data: {\"type\":\"response.output_item.done\",\"output_index\":0}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
                    "{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
                )
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
                body.len()
            );
            connection.write_all(head.as_bytes()).await.unwrap();
            connection.write_all(body.as_bytes()).await.unwrap();
            connection.flush().await.unwrap();
        }
    });

    let mut client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"));
    client.initial_backoff = std::time::Duration::from_millis(1);
    client.max_backoff = std::time::Duration::from_millis(2);
    let request = MessageRequest {
        messages: vec![InputMessage::user_text("hi")],
        ..request(vec![], None, None)
    };
    let notices = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = notices.clone();
    let mut stream = client
        .stream_message(&request)
        .await
        .expect("initial stream opens")
        .with_retry_notice_callback(move |notice| {
            sink.lock()
                .unwrap()
                .push((notice.attempt, notice.max_attempts));
        });

    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("eighth attempt recovers") {
        if let StreamEvent::ContentBlockDelta(delta) = event {
            if let ContentBlockDelta::TextDelta { text: chunk } = delta.delta {
                text.push_str(&chunk);
            }
        }
    }
    server.await.unwrap();

    assert_eq!(text, "recovered");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 8);
    assert_eq!(
        notices.lock().unwrap().as_slice(),
        [(1, 7), (2, 7), (3, 7), (4, 7), (5, 7), (6, 7), (7, 7)]
    );
}

// A large frame split across many small chunks parses exactly once and the
// separator search stays linear (the GPT `encrypted_content` shape that
// used to pin a core and freeze the TUI). See `ResponsesSseParser::scanned`.
#[test]
fn large_frame_split_across_many_chunks_parses_once() {
    let big = "x".repeat(512 * 1024);
    let frame = format!(
        "data: {{\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"{big}\"}}"
    );
    let bytes = frame.as_bytes();
    let mut parser = ResponsesSseParser::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + 1024).min(bytes.len());
        assert!(parser
            .push(&bytes[offset..end])
            .expect("normal large frame stays under the cap")
            .is_empty());
        offset = end;
    }
    let events = parser.push(b"\n\n").expect("terminator completes the frame");
    assert_eq!(
        events.len(),
        1,
        "frame must parse exactly once after terminator"
    );
}

// A stream that never emits a frame separator must be rejected once the retained
// buffer would exceed the crate-wide SSE cap, rather than growing without bound.
#[test]
fn oversized_unterminated_frame_is_rejected() {
    let mut parser = ResponsesSseParser::new();
    let chunk = vec![b'x'; crate::sse::MAX_SSE_BUFFER_BYTES + 1];
    let error = parser
        .push(&chunk)
        .expect_err("a chunk past the cap must be rejected");
    assert!(
        matches!(error, ApiError::InvalidSseFrame(_)),
        "expected invalid sse frame, got {error:?}"
    );
}

// A `\r\n\r\n` separator split byte-by-byte across chunk boundaries (so it
// straddles the scan resume point) must still be detected.
#[test]
fn separator_split_across_chunks_is_found() {
    let mut parser = ResponsesSseParser::new();
    assert!(parser
        .push(
            b"data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"hi\"}"
        )
        .expect("partial frame buffers")
        .is_empty());
    assert!(parser.push(b"\r").expect("partial separator buffers").is_empty());
    assert!(parser.push(b"\n").expect("partial separator buffers").is_empty());
    assert!(parser.push(b"\r").expect("partial separator buffers").is_empty());
    let events = parser.push(b"\n").expect("completed separator parses");
    assert_eq!(events.len(), 1, "split CRLFCRLF separator must be detected");
}

/// `response.incomplete` (the model spent its whole output budget, usually
/// on reasoning) must close the message with an honest `max_tokens` stop —
/// ignoring it ended the stream with zero events, which the runtime
/// misread as "no assistant content" and retried the identical request
/// forever (the 2026-06-11 empty-response loop).
#[test]
fn incomplete_close_emits_max_tokens_stop_instead_of_silence() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    assert!(
        !state
            .ingest(&json!({"type":"response.created","response":{"id":"resp_1"}}))
            .is_empty()
    );
    let events = state.ingest(&json!({
        "type": "response.incomplete",
        "response": {
            "incomplete_details": { "reason": "max_output_tokens" },
            "usage": { "input_tokens": 10, "output_tokens": 2048 },
        },
    }));
    let stop_reason = events.iter().find_map(|event| match event {
        StreamEvent::MessageDelta(delta) => delta.delta.stop_reason.clone(),
        _ => None,
    });
    assert_eq!(stop_reason.as_deref(), Some("max_tokens"));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::MessageStop(_))),
        "incomplete must terminate the message"
    );
    // Terminal: later frames are ignored exactly like after `completed`.
    assert!(
        state
            .ingest(&json!({"type":"response.output_text.delta","output_index":0,"delta":"x"}))
            .is_empty()
    );
}

/// `response.failed` / top-level `error` frames surface as a real stream
/// error (retryable for server faults), never as a silent empty stream.
#[test]
fn failed_event_surfaces_as_stream_error_not_empty_stream() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    let events = state.ingest(&json!({
        "type": "response.failed",
        "response": { "error": { "code": "server_error", "message": "boom" } },
    }));
    assert!(events.is_empty(), "failure is not a display event");
    let failure = state.take_failure().expect("failure must be recorded");
    assert!(failure.is_retryable(), "server faults are retryable");
    assert!(state.take_failure().is_none(), "failure drains once");

    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    state.ingest(&json!({
        "type": "error",
        "code": "invalid_request_error",
        "message": "bad input item",
    }));
    let failure = state.take_failure().expect("error frame must be recorded");
    assert!(
        !failure.is_retryable(),
        "invalid-request class is not retryable"
    );
}

/// The SSE twin of the websocket rule: a `usage_limit_reached` failure frame is
/// this account's 429 with the reset it named, not a retryable stream fault.
#[test]
fn a_usage_limit_failure_frame_is_this_accounts_429_with_its_reset() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    state.ingest(&json!({
        "type": "error",
        "code": "usage_limit_reached",
        "message": "The usage limit has been reached",
        "resets_in_seconds": 8220,
    }));
    let failure = state.take_failure().expect("error frame must be recorded");
    assert!(!failure.is_retryable(), "a plan window is not a stream fault");
    assert_eq!(
        failure.provider_error_class(),
        crate::ProviderErrorClass::account_rate_limit(Some(std::time::Duration::from_secs(8220)))
    );
    let text = failure.to_string();
    assert!(text.contains("429") && text.contains("retry-after: 8220"), "text: {text}");
}

/// A terminal frame naming neither a code nor a message must still carry enough
/// detail to tell a refused request from a transient fault — while keeping the
/// substring the retry classifier and the pre-commit recovery both key on.
///
/// The frame is provider-controlled, so the digest is an allowlisted projection
/// of scalar diagnostic fields: no member outside that list — known content
/// (prompts, model output), nested error payloads, or a field this build has
/// never seen — may reach an error string that is displayed, logged, and
/// persisted to the session transcript.
#[test]
fn message_less_failure_frame_carries_bounded_digest() {
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    state.ingest(&json!({
        "type": "response.failed",
        "unknown_top_level": "UNKNOWN TOP SECRET",
        // An allowlisted pointer holding a non-scalar must be skipped whole.
        "param": {"nested": "OBJECT PARAM SECRET"},
        "response": {
            "id": "resp_1",
            "status": "failed",
            "error": {"details": ["NESTED DETAIL SECRET"]},
            "instructions": "SYSTEM PROMPT TEXT",
            "output": [{"type": "message", "content": "MODEL OUTPUT TEXT"}],
            "unknown_member": "UNKNOWN RESPONSE SECRET",
        },
    }));
    let failure = state.take_failure().expect("failure must be recorded");
    let text = failure.to_string();
    assert!(
        text.contains("backend reported a terminal stream failure"),
        "{text}"
    );
    assert!(text.contains("type=\"response.failed\""), "{text}");
    assert!(text.contains("status=\"failed\""), "{text}");
    for secret in [
        "SYSTEM PROMPT TEXT",
        "MODEL OUTPUT TEXT",
        "NESTED DETAIL SECRET",
        "UNKNOWN TOP SECRET",
        "UNKNOWN RESPONSE SECRET",
        "OBJECT PARAM SECRET",
    ] {
        assert!(!text.contains(secret), "{secret} leaked into {text}");
    }
    assert!(failure.is_retryable(), "an uncoded fault stays retryable");
    assert!(super::is_terminal_stream_failure(&failure), "{text}");

    // A long allowlisted value is truncated rather than pasted in whole.
    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    state.ingest(&json!({"type": "error", "param": "p".repeat(500)}));
    let failure = state.take_failure().expect("failure must be recorded");
    let text = failure.to_string();
    assert!(text.contains('…'), "{text}");
    assert!(text.len() < 300, "digest must stay bounded: {text}");

    let mut state = ResponsesStreamState::new("gpt-5.5".to_string());
    state.ingest(&json!({"type": "error"}));
    let failure = state.take_failure().expect("failure must be recorded");
    assert_eq!(
        failure.to_string(),
        "api stream error: backend reported a terminal stream failure (type=\"error\")"
    );
}

/// An empty-response retry/continuation reminder in the system blocks must
/// step the reasoning effort down — replaying the identical xhigh request
/// deterministically reproduces the empty turn.
#[test]
fn empty_retry_reminder_de_escalates_reasoning_effort() {
    // Contract pin: the runtime's reminder prefixes
    // (crates/runtime/src/conversation/mod.rs) — if these literals drift,
    // the de-escalation silently stops firing.
    assert_eq!(
        super::EMPTY_RETRY_REMINDER_MARKER,
        "[zo:empty-response-retry]"
    );
    assert_eq!(
        super::EMPTY_CONTINUATION_REMINDER_MARKER,
        "[zo:empty-response-continuation]"
    );

    let reminder_system = Some(vec![
        crate::types::SystemBlock::Text {
            text: "base operating manual".to_string(),
            cache_control: None,
        },
        crate::types::SystemBlock::Text {
            text: "[zo:empty-response-retry] <system-reminder>retry now</system-reminder>"
                .to_string(),
            cache_control: None,
        },
    ]);

    // Legacy GPT projects a 24k Max budget to xhigh, so retry pressure
    // de-escalates one step to medium.
    let mut req = request_with_model("gpt-5.5", Some(24_000));
    req.system.clone_from(&reminder_system);
    let body = build_responses_request(&req, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("medium"));

    // Same request without the reminder keeps the requested tier.
    let clean = build_responses_request(&request_with_model("gpt-5.5", Some(24_000)), "i", true);
    assert_eq!(clean["reasoning"]["effort"], json!("xhigh"));

    // User-selected `/effort xhigh` / `ultracode` is an explicit top-effort
    // contract: retry pressure must not silently lower it, including on GPT fast.
    let mut explicit = request_with_model("gpt-5.5-fast", None);
    explicit.effort = Some(crate::types::EffortLevel::Xhigh);
    explicit.system.clone_from(&reminder_system);
    let body = build_responses_request(&explicit, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"));
    assert_eq!(body["service_tier"], json!("priority"));

    let mut explicit_max = request_with_model("gpt-5.5-fast", None);
    explicit_max.effort = Some(crate::types::EffortLevel::Max);
    explicit_max.system.clone_from(&reminder_system);
    let body = build_responses_request(&explicit_max, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("xhigh"));
    assert_eq!(body["service_tier"], json!("priority"));

    // Lower explicit efforts keep the existing empty-response retry behavior:
    // they still step down instead of being protected by the top-tier exception.
    let mut explicit_high = request_with_model("gpt-5.5-fast", None);
    explicit_high.effort = Some(crate::types::EffortLevel::High);
    explicit_high.system.clone_from(&reminder_system);
    let body = build_responses_request(&explicit_high, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("medium"));
    assert_eq!(body["service_tier"], json!("priority"));

    let mut explicit_medium = request_with_model("gpt-5.5-fast", None);
    explicit_medium.effort = Some(crate::types::EffortLevel::Medium);
    explicit_medium.system.clone_from(&reminder_system);
    let body = build_responses_request(&explicit_medium, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("low"));
    assert_eq!(body["service_tier"], json!("priority"));

    // The continuation reminder (post-fallback turns) de-escalates budget-derived effort too.
    let mut cont = request_with_model("gpt-5.5", Some(24_000));
    cont.system = Some(vec![crate::types::SystemBlock::Text {
        text: "[zo:empty-response-continuation] <system-reminder>state intact</system-reminder>"
            .to_string(),
        cache_control: None,
    }]);
    let body = build_responses_request(&cont, "i", true);
    assert_eq!(body["reasoning"]["effort"], json!("medium"));
}


#[test]
fn sse_fold_rebuilds_output_from_text_deltas() {
    // Codex runs with `store: false`: the terminal frame arrives with
    // `"output": []` and the answer exists only in the delta events. Returning
    // that frame as-is produced a well-formed response with NO content, which
    // is what made every `send_message` caller read a perfectly good reply as
    // malformed.
    let body = concat!(
        "data: {\"type\":\"response.created\"}\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"{\\\"complexity\\\":\"}\n",
        "data: not json\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"\\\"medium\\\"}\"}\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"output\":[]}}\n",
        "data: [DONE]\n",
    );

    let folded = completed_response_from_sse(body).expect("terminal frame present");
    assert_eq!(folded["id"], json!("r1"));
    assert_eq!(
        folded["output"][0]["content"][0]["text"],
        json!("{\"complexity\":\"medium\"}"),
        "the streamed deltas must be folded back into `output`"
    );
}

/// The one-shot call against a server that speaks as the backend does: it
/// refuses a body that does not stream, and its terminal frame leaves the
/// answer out. A parse of a canned body alone met neither.
#[tokio::test]
async fn a_one_shot_call_streams_and_reads_the_answer_its_terminal_frame_left_out() {
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let asked = read_http_request(&mut socket).await;
        let body = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"kept \"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"whole\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"output\":[],",
            "\"usage\":{\"input_tokens\":1,\"output_tokens\":2}}}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        asked
    });

    let client = super::ChatGptBackendClient::new("token", None).with_base_url(format!("http://{addr}"));
    let answer = client
        .send_message(&request(vec![InputMessage::user_text("hi")], None, None))
        .await
        .expect("the answer is read off the stream");

    let asked = server.await.unwrap();
    let (_, sent) = asked.split_once("\r\n\r\n").expect("a request with a body");
    let sent: serde_json::Value = serde_json::from_str(sent).expect("a JSON body");
    assert_eq!(sent["stream"], json!(true), "the backend refuses a body that does not stream");
    assert!(
        matches!(answer.content.as_slice(), [OutputContentBlock::Text { text }] if text == "kept whole"),
        "{:?}",
        answer.content
    );
}

#[test]
fn sse_fold_keeps_a_terminal_frame_that_already_carries_output() {
    // Only fill the gap — never overwrite a real payload.
    let body = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ignored\"}\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"text\":\"real\"}]}]}}\n",
    );

    let folded = completed_response_from_sse(body).expect("terminal frame present");
    assert_eq!(folded["output"][0]["content"][0]["text"], json!("real"));
}

#[test]
fn sse_fold_accepts_an_incomplete_terminal_frame() {
    // A turn cut short by the token cap is still an answer worth returning.
    let body = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n",
        "data: {\"type\":\"response.incomplete\",\"response\":{\"output\":[]}}\n",
    );

    let folded = completed_response_from_sse(body).expect("incomplete is terminal too");
    assert_eq!(folded["output"][0]["content"][0]["text"], json!("partial"));
}

#[test]
fn sse_fold_returns_none_without_a_terminal_frame() {
    let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"orphan\"}\n";
    assert!(completed_response_from_sse(body).is_none());
}

// ---------------------------------------------------------------------------
// Turn-boundary reasoning replay
//
// The per-call replay above keeps reasoning continuity across a tool call. The
// tests below cover the other side of the turn boundary: reasoning that
// preceded the turn's FINAL TEXT (a plain answer, a plan, an attempt that
// stopped to explain). Before this existed, any turn ending in text discarded
// its reasoning permanently, so every later turn re-derived it from scratch —
// the exact behaviour OpenAI measured as a 3x agentic-benchmark regression.
// ---------------------------------------------------------------------------

/// Mirror of what the runtime does between two turns: fold a provider response
/// into the assistant history entry that the next request re-encodes
/// (`response_to_events` -> `build_assistant_message` -> `convert_messages`).
/// Block order and the carried `reasoning_replay` payload match that path.
fn assistant_history_entry(response: &crate::types::MessageResponse) -> InputMessage {
    InputMessage {
        role: "assistant".into(),
        content: response
            .content
            .iter()
            .map(|block| match block {
                OutputContentBlock::Text { text } => InputContentBlock::Text {
                    text: text.clone(),
                    cache_control: None,
                },
                OutputContentBlock::ToolUse { id, name, input } => InputContentBlock::ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                    cache_control: None,
                },
                OutputContentBlock::Thinking { .. } | OutputContentBlock::RedactedThinking { .. } => {
                    unreachable!("the Responses backend never emits Anthropic thinking blocks")
                }
            })
            .collect(),
        thought_signature: None,
        reasoning_replay: response.reasoning_replay.clone(),
    }
}

/// Round-trip a payload through the exact representation the session file uses:
/// `ConversationMessage::to_json` stores it as embedded JSON *text* and the
/// loader parses it back with `serde_json` (see
/// `core_types::ConversationMessage::reasoning_replay`).
fn through_session_json(payload: &serde_json::Value) -> serde_json::Value {
    serde_json::from_str(&payload.to_string()).expect("session-persisted payload re-parses")
}

/// A response that ends in text: its reasoning items must be captured, and
/// replayed in the NEXT request immediately before the assistant message —
/// the position they held in the original response.
#[test]
fn turn_final_reasoning_replays_before_the_final_assistant_message() {
    let session = "session-turn-final-text";
    let response = parse_responses_response(
        &json!({
            "id": "resp_1",
            "output": [
                {"type": "reasoning", "id": "rs_final", "encrypted_content": "OPAQUE-FINAL"},
                {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": "Here is the plan."}]}
            ]
        }),
        "gpt-5.6-sol",
        session,
    );
    assert_eq!(
        response.reasoning_replay,
        Some(json!([
            {"turn_final": true, "items": [
                {"type": "reasoning", "id": "rs_final", "encrypted_content": "OPAQUE-FINAL"}
            ]}
        ])),
        "a text-ending turn must capture its reasoning"
    );

    let body = build_responses_request_for_session(
        &request(
            vec![
                InputMessage::user_text("plan it"),
                assistant_history_entry(&response),
                InputMessage::user_text("now do it"),
            ],
            None,
            None,
        ),
        "i",
        true,
        session,
    );
    let input = body["input"].as_array().expect("input array");
    assert_eq!(input[0]["type"], json!("message"), "user turn");
    assert_eq!(input[1]["type"], json!("reasoning"));
    assert_eq!(input[1]["id"], json!("rs_final"));
    assert_eq!(input[1]["encrypted_content"], json!("OPAQUE-FINAL"));
    assert_eq!(
        input[2]["type"],
        json!("message"),
        "the reasoning item must be immediately followed by the message it preceded"
    );
    assert_eq!(input[2]["role"], json!("assistant"));
    assert_eq!(input[2]["content"][0]["text"], json!("Here is the plan."));
    assert_eq!(input[3]["role"], json!("user"));
    assert_eq!(input.len(), 4, "no stray items: {input:?}");
}

/// Tool-call-only path: capture payload and wire encoding are byte-identical to
/// the pre-change behaviour — no turn-final entry exists to add.
#[test]
fn tool_call_only_turn_encodes_byte_identically() {
    let session = "session-turn-final-toolonly";
    let output = vec![
        json!({"type": "reasoning", "id": "rs_a", "encrypted_content": "OPAQUE-A"}),
        json!({"type": "function_call", "call_id": "call_a", "name": "read",
               "arguments": "{\"path\":\"a.rs\"}"}),
    ];
    let payload = reasoning_replay_from_output(&output, session);
    assert_eq!(
        payload,
        Some(json!([
            {"call_id": "call_a", "items": [
                {"type": "reasoning", "id": "rs_a", "encrypted_content": "OPAQUE-A"}
            ]}
        ])),
        "a tool-call-only response must produce exactly the legacy payload"
    );

    let assistant = InputMessage {
        role: "assistant".into(),
        content: vec![InputContentBlock::ToolUse {
            id: "call_a".into(),
            name: "read".into(),
            input: json!({"path": "a.rs"}),
            cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: payload,
    };
    let body = build_responses_request_for_session(
        &request(vec![InputMessage::user_text("go"), assistant], None, None),
        "i",
        true,
        session,
    );
    let input = body["input"].as_array().expect("input array");
    // Compared as `Value`, not as a serialized string. Object key order is not
    // part of the wire contract — it is decided by whether `serde_json`'s
    // `preserve_order` feature is on, and that is set by *feature unification*,
    // not by this crate: `agent-client-protocol` enables it, so every build that
    // links `acp` (which includes the shipped `zo` binary and any
    // `cargo test --workspace` run) gets insertion-ordered maps, while
    // `cargo test -p api` alone gets `BTreeMap`'s alphabetical order. A
    // hard-coded string therefore pinned the one ordering production never uses
    // and made this test pass or fail based on which crates were in the build
    // graph. `Value` equality ignores key order while still pinning exactly what
    // this test is about: the item sequence, and that no item gained, lost, or
    // shifted a field.
    assert_eq!(
        serde_json::Value::Array(input.clone()),
        json!([
            {"type": "message", "role": "user",
             "content": [{"type": "input_text", "text": "go"}]},
            {"type": "reasoning", "id": "rs_a", "encrypted_content": "OPAQUE-A"},
            {"type": "function_call", "call_id": "call_a", "name": "read",
             "arguments": "{\"path\":\"a.rs\"}"},
        ]),
        "tool-only encoding must carry exactly the legacy items and fields"
    );

    remove_reasoning_for_call(session, "call_a");
}

/// Mixed turn — reasoning A, `function_call`, reasoning B, final text: A replays
/// before the call (unchanged), B replays before the final message, and neither
/// group is emitted twice.
#[test]
fn mixed_turn_replays_each_reasoning_group_exactly_once() {
    let session = "session-turn-final-mixed";
    let response = parse_responses_response(
        &json!({
            "id": "resp_mixed",
            "output": [
                {"type": "reasoning", "id": "rs_a", "encrypted_content": "OPAQUE-A"},
                {"type": "function_call", "call_id": "call_m", "name": "read",
                 "arguments": "{\"path\":\"m.rs\"}"},
                {"type": "reasoning", "id": "rs_b", "encrypted_content": "OPAQUE-B"},
                {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": "Read it; here's why."}]}
            ]
        }),
        "gpt-5.6-sol",
        session,
    );
    assert_eq!(
        response.reasoning_replay,
        Some(json!([
            {"call_id": "call_m", "items": [
                {"type": "reasoning", "id": "rs_a", "encrypted_content": "OPAQUE-A"}
            ]},
            {"turn_final": true, "items": [
                {"type": "reasoning", "id": "rs_b", "encrypted_content": "OPAQUE-B"}
            ]}
        ])),
        "each reasoning group is attributed to exactly one anchor"
    );

    let body = build_responses_request_for_session(
        &request(
            vec![
                InputMessage::user_text("go"),
                assistant_history_entry(&response),
            ],
            None,
            None,
        ),
        "i",
        true,
        session,
    );
    let input = body["input"].as_array().expect("input array");
    // The replayed prefix reproduces the original response order exactly.
    assert_eq!(input[1]["id"], json!("rs_a"));
    assert_eq!(input[2]["type"], json!("function_call"));
    assert_eq!(input[2]["call_id"], json!("call_m"));
    assert_eq!(input[3]["id"], json!("rs_b"));
    assert_eq!(input[4]["type"], json!("message"));
    assert_eq!(input[4]["role"], json!("assistant"));
    assert_eq!(input.len(), 5, "nothing replayed twice: {input:?}");
    let reasoning_ids: Vec<&str> = input
        .iter()
        .filter(|item| item["type"] == json!("reasoning"))
        .map(|item| item["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(reasoning_ids, vec!["rs_a", "rs_b"]);

    remove_reasoning_for_call(session, "call_m");
}

/// The payload survives the session file's embedded-JSON-text representation:
/// a resumed session still replays the turn-final items.
#[test]
fn turn_final_replay_survives_the_session_json_round_trip() {
    let session = "session-turn-final-roundtrip";
    let payload = reasoning_replay_from_output(
        &[
            json!({"type": "reasoning", "id": "rs_rt", "encrypted_content": "OPAQUE-RT"}),
            json!({"type": "message", "role": "assistant",
                   "content": [{"type": "output_text", "text": "answer"}]}),
        ],
        session,
    )
    .expect("text-ending turn captures a payload");

    let assistant = InputMessage {
        role: "assistant".into(),
        content: vec![InputContentBlock::Text {
            text: "answer".into(),
            cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: Some(through_session_json(&payload)),
    };
    let body = build_responses_request_for_session(
        &request(vec![InputMessage::user_text("q"), assistant], None, None),
        "i",
        true,
        session,
    );
    let input = body["input"].as_array().expect("input array");
    assert_eq!(input[1]["type"], json!("reasoning"));
    assert_eq!(input[1]["id"], json!("rs_rt"));
    assert_eq!(input[1]["encrypted_content"], json!("OPAQUE-RT"));
    assert_eq!(input[2]["type"], json!("message"));
}

/// Old-schema payload (`call_id`-only entries, written by a build that predates
/// turn-final capture) still replays per-call, and the absent turn-final entry
/// is simply a no-op rather than an error.
#[test]
fn legacy_call_id_only_payload_still_replays_per_call() {
    let session = "session-turn-final-legacy";
    let legacy = through_session_json(&json!([
        {"call_id": "call_legacy", "items": [
            {"type": "reasoning", "id": "rs_legacy", "encrypted_content": "OPAQUE-LEGACY"}
        ]}
    ]));
    let assistant = InputMessage {
        role: "assistant".into(),
        content: vec![
            InputContentBlock::ToolUse {
                id: "call_legacy".into(),
                name: "read".into(),
                input: json!({}),
                cache_control: None,
            },
            InputContentBlock::Text {
                text: "and here is what I found".into(),
                cache_control: None,
            },
        ],
        thought_signature: None,
        reasoning_replay: Some(legacy),
    };
    let body = build_responses_request_for_session(
        &request(vec![InputMessage::user_text("go"), assistant], None, None),
        "i",
        true,
        session,
    );
    let input = body["input"].as_array().expect("input array");
    assert_eq!(input[1]["type"], json!("reasoning"));
    assert_eq!(input[1]["id"], json!("rs_legacy"));
    assert_eq!(input[2]["type"], json!("function_call"));
    assert_eq!(input[2]["call_id"], json!("call_legacy"));
    assert_eq!(input[3]["type"], json!("message"));
    assert_eq!(input[3]["role"], json!("assistant"));
    assert_eq!(
        input.len(),
        4,
        "no turn-final entry exists, so nothing extra is emitted: {input:?}"
    );
}

/// A response that ends in reasoning with nothing after it (e.g. `incomplete`
/// after spending the whole budget thinking) must capture nothing. Replaying a
/// reasoning item whose following item is absent is a hard 400 from the
/// Responses API (`Item 'rs_...' of type 'reasoning' was provided without its
/// required following item`), so capture — not just replay — has to refuse it.
#[test]
fn reasoning_with_no_following_item_is_never_captured() {
    assert_eq!(
        reasoning_replay_from_output(
            &[json!({"type": "reasoning", "id": "rs_dangling"})],
            "session-turn-final-dangling",
        ),
        None
    );
}

/// Reasoning before a *mid-turn* message (one followed by a tool call) is
/// dropped rather than misplaced: replay has a single turn-final slot, before
/// the message flushed at the end of the assistant turn, and this message is
/// flushed earlier. Dropping matches the pre-change behaviour; emitting it at
/// the wrong offset would not.
#[test]
fn reasoning_before_a_mid_turn_message_is_dropped_not_misplaced() {
    let session = "session-turn-final-midmessage";
    let payload = reasoning_replay_from_output(
        &[
            json!({"type": "reasoning", "id": "rs_mid"}),
            json!({"type": "message", "role": "assistant",
                   "content": [{"type": "output_text", "text": "checking"}]}),
            json!({"type": "reasoning", "id": "rs_call"}),
            json!({"type": "function_call", "call_id": "call_mid", "name": "read",
                   "arguments": "{}"}),
        ],
        session,
    );
    assert_eq!(
        payload,
        Some(json!([
            {"call_id": "call_mid", "items": [{"type": "reasoning", "id": "rs_call"}]}
        ])),
        "only the call-anchored group is captured"
    );
    remove_reasoning_for_call(session, "call_mid");
}

/// The streaming path captures the turn-final group too: it is rebuilt from the
/// terminal frame's authoritative `output` snapshot and rides the closing
/// `message_delta`, the same channel the per-call entries use.
#[test]
fn streaming_terminal_frame_carries_the_turn_final_group() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string())
        .with_session_id("session-turn-final-stream");
    let events = state.ingest(&json!({
        "type": "response.completed",
        "response": {
            "id": "resp_stream",
            "usage": {"input_tokens": 10, "output_tokens": 3},
            "output": [
                {"type": "reasoning", "id": "rs_stream", "encrypted_content": "OPAQUE-STREAM"},
                {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": "done"}]}
            ]
        }
    }));
    let replay = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::MessageDelta(delta) => delta.delta.reasoning_replay.clone(),
            _ => None,
        })
        .expect("closing message_delta carries the payload");
    assert_eq!(
        replay,
        json!([
            {"turn_final": true, "items": [
                {"type": "reasoning", "id": "rs_stream", "encrypted_content": "OPAQUE-STREAM"}
            ]}
        ])
    );
}

/// Drive the state the way the LIVE backend does: reasoning and text arrive as
/// streaming frames and the terminal frame carries `"output": []`.
///
/// This is the shape every real Codex turn has (`store: false`, see
/// `build_responses_request_for_session`), and reading only the terminal frame
/// meant the replay fold ran over an empty array on every one of them — so the
/// attached payload was `None` always, the turn-final leg (which has no cache
/// fallback by design) never fired even once, and every text-ending turn threw
/// its reasoning away for the model to re-derive on the next turn. The tests
/// above could not catch it: they hand-build the populated `output` the live
/// backend never sends.
#[test]
fn a_live_shaped_turn_whose_terminal_frame_is_empty_still_carries_its_reasoning() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string())
        .with_session_id("session-empty-terminal-frame");
    state.ingest(&json!({
        "type": "response.output_item.done",
        "output_index": 0,
        "item": {"type": "reasoning", "id": "rs_live", "encrypted_content": "OPAQUE-LIVE"}
    }));
    state.ingest(&json!({
        "type": "response.output_text.delta",
        "output_index": 1,
        "delta": "here is the plan"
    }));
    let events = state.ingest(&json!({
        "type": "response.completed",
        "response": {
            "id": "resp_live",
            "usage": {"input_tokens": 10, "output_tokens": 3},
            "output": []
        }
    }));

    let replay = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::MessageDelta(delta) => delta.delta.reasoning_replay.clone(),
            _ => None,
        })
        .expect("a turn that ended in text must carry its turn-final reasoning");
    assert_eq!(
        replay,
        json!([
            {"turn_final": true, "items": [
                {"type": "reasoning", "id": "rs_live", "encrypted_content": "OPAQUE-LIVE"}
            ]}
        ])
    );
}

/// Same live shape, but the turn ends in a tool call rather than text.
#[test]
fn a_live_shaped_tool_call_turn_carries_its_per_call_reasoning() {
    let session = "session-empty-terminal-frame-call";
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string()).with_session_id(session);
    state.ingest(&json!({
        "type": "response.output_item.done",
        "output_index": 0,
        "item": {"type": "reasoning", "id": "rs_call", "encrypted_content": "OPAQUE-CALL"}
    }));
    state.ingest(&json!({
        "type": "response.output_item.done",
        "output_index": 1,
        "item": {"type": "function_call", "call_id": "call_live", "name": "Read",
                 "arguments": "{}"}
    }));
    let events = state.ingest(&json!({
        "type": "response.completed",
        "response": {"id": "resp_live_call", "usage": {"input_tokens": 4, "output_tokens": 1},
                     "output": []}
    }));

    let replay = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::MessageDelta(delta) => delta.delta.reasoning_replay.clone(),
            _ => None,
        })
        .expect("the attached payload is what survives a restart; the cache does not");
    assert_eq!(
        replay,
        json!([
            {"call_id": "call_live", "items": [
                {"type": "reasoning", "id": "rs_call", "encrypted_content": "OPAQUE-CALL"}
            ]}
        ])
    );
    remove_reasoning_for_call(session, "call_live");
}

/// The shape the LIVE backend actually sends: a terminal frame that is not
/// empty, but carries no `reasoning` items.
///
/// This is the case an emptiness test misses. Codex runs with `store: false`,
/// so it retains no reasoning to hand back — the frame lists the turn's
/// `message` and `function_call` items and nothing else. Folding a replay
/// payload out of that yields nothing, which is why the attached payload was
/// `None` on every real turn even though the reasoning items had arrived
/// moments earlier on `response.output_item.done`.
#[test]
fn a_terminal_frame_without_reasoning_falls_back_to_the_streamed_items() {
    let session = "session-frame-without-reasoning";
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string()).with_session_id(session);
    state.ingest(&json!({
        "type": "response.output_item.done",
        "output_index": 0,
        "item": {"type": "reasoning", "id": "rs_streamed", "encrypted_content": "STREAMED"}
    }));
    state.ingest(&json!({
        "type": "response.output_item.done",
        "output_index": 1,
        "item": {"type": "function_call", "call_id": "call_live", "name": "Read", "arguments": "{}"}
    }));
    let events = state.ingest(&json!({
        "type": "response.completed",
        "response": {
            "id": "resp_no_reasoning",
            "usage": {"input_tokens": 9, "output_tokens": 2},
            // Populated — but reasoning-free, exactly as the live wire sends it.
            "output": [
                {"type": "function_call", "call_id": "call_live", "name": "Read", "arguments": "{}"}
            ]
        }
    }));

    let replay = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::MessageDelta(delta) => delta.delta.reasoning_replay.clone(),
            _ => None,
        })
        .expect("a populated frame with no reasoning must not suppress the fallback");
    assert_eq!(
        replay,
        json!([
            {"call_id": "call_live", "items": [
                {"type": "reasoning", "id": "rs_streamed", "encrypted_content": "STREAMED"}
            ]}
        ])
    );
    remove_reasoning_for_call(session, "call_live");
}

/// A turn that spent its whole budget thinking and produced NOTHING must not
/// claim a turn-final group.
///
/// Replaying a reasoning item whose following item is absent is a hard 400
/// (`Item 'rs_…' of type 'reasoning' was provided without its required
/// following item`), so the reconstruction may only assert a turn-final
/// position when a message really will occupy it. This is the failure mode a
/// naive "just use the streamed items" fallback would have introduced.
#[test]
fn a_reasoning_only_turn_claims_no_turn_final_position() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string())
        .with_session_id("session-reasoning-only");
    state.ingest(&json!({
        "type": "response.output_item.done",
        "output_index": 0,
        "item": {"type": "reasoning", "id": "rs_only", "encrypted_content": "OPAQUE-ONLY"}
    }));
    let events = state.ingest(&json!({
        "type": "response.incomplete",
        "response": {
            "id": "resp_incomplete",
            "incomplete_details": {"reason": "max_output_tokens"},
            "usage": {"input_tokens": 10, "output_tokens": 4000},
            "output": []
        }
    }));

    let replay = events.iter().find_map(|event| match event {
        StreamEvent::MessageDelta(delta) => delta.delta.reasoning_replay.clone(),
        _ => None,
    });
    assert_eq!(
        replay, None,
        "with no message to precede, a replayed reasoning item is a 400"
    );
}

/// A terminal frame that DOES carry `output` wins outright — the
/// reconstruction fills a gap and never overwrites a real payload, the same
/// rule `completed_response_from_sse` follows for the answer text.
#[test]
fn a_populated_terminal_frame_is_authoritative_over_the_streamed_items() {
    let mut state = ResponsesStreamState::new("gpt-5.6-sol".to_string())
        .with_session_id("session-authoritative-frame");
    // A streamed frame the terminal snapshot then contradicts: only the
    // snapshot's item may appear in the payload.
    state.ingest(&json!({
        "type": "response.output_item.done",
        "output_index": 0,
        "item": {"type": "reasoning", "id": "rs_streamed", "encrypted_content": "STREAMED"}
    }));
    let events = state.ingest(&json!({
        "type": "response.completed",
        "response": {
            "id": "resp_authoritative",
            "usage": {"input_tokens": 10, "output_tokens": 3},
            "output": [
                {"type": "reasoning", "id": "rs_snapshot", "encrypted_content": "SNAPSHOT"},
                {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": "ok"}]}
            ]
        }
    }));

    let replay = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::MessageDelta(delta) => delta.delta.reasoning_replay.clone(),
            _ => None,
        })
        .expect("payload");
    assert_eq!(
        replay,
        json!([
            {"turn_final": true, "items": [
                {"type": "reasoning", "id": "rs_snapshot", "encrypted_content": "SNAPSHOT"}
            ]}
        ])
    );
}

#[test]
fn image_generation_request_uses_the_hosted_tool_contract() {
    let body = super::build_image_generation_request(
        "gpt-5.6-sol[fast]",
        "a blue circle",
        Some("1024x1024"),
        Some("low"),
    );

    assert_eq!(body["model"], "gpt-5.6-sol");
    assert_eq!(body["stream"], true);
    assert_eq!(body["store"], false);
    assert_eq!(body["service_tier"], "priority");
    assert_eq!(body["tools"][0]["type"], "image_generation");
    assert_eq!(body["tools"][0]["size"], "1024x1024");
    assert_eq!(body["tools"][0]["quality"], "low");
    assert_eq!(body["tool_choice"]["type"], "image_generation");
    assert_eq!(
        body["input"][0]["content"][0]["text"],
        "a blue circle"
    );
}

#[test]
fn image_generation_parser_keeps_the_last_image_only_after_completion() {
    let complete = concat!(
        "data: {\"type\":\"response.image_generation_call.partial_image\",",
        "\"partial_image_b64\":\"EARLY\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"item\":{",
        "\"type\":\"image_generation_call\",\"result\":\"FINAL\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n",
    );
    let incomplete = concat!(
        "data: {\"type\":\"response.image_generation_call.partial_image\",",
        "\"partial_image_b64\":\"PARTIAL\"}\n\n",
    );

    assert_eq!(
        super::image_generation_result_from_sse(complete).expect("completed image"),
        "FINAL"
    );
    let error = super::image_generation_result_from_sse(incomplete)
        .expect_err("an unterminated image stream must fail");
    assert!(error.to_string().contains("before response.completed"));
}

#[test]
fn image_generation_parser_surfaces_provider_failure_messages() {
    let failed = concat!(
        "data: {\"type\":\"response.failed\",\"response\":{\"error\":{",
        "\"code\":\"rate_limit_exceeded\",\"message\":\"image quota exhausted\"}}}\n\n",
    );

    let error = super::image_generation_result_from_sse(failed)
        .expect_err("provider failure must be preserved");
    assert!(error.to_string().contains("image quota exhausted"));
    assert!(error.is_retryable());
}

#[tokio::test]
async fn image_generation_round_trips_over_the_chatgpt_backend() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let response = concat!(
        "data: {\"type\":\"response.image_generation_call.partial_image\",",
        "\"partial_image_b64\":\"IMAGE_BYTES\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n",
    );
    let server = tokio::spawn(scripted_responses_backend(
        listener,
        vec![Some(response)],
        bodies.clone(),
    ));
    let client = super::ChatGptBackendClient::new("token", Some("account".to_string()))
        .with_base_url(format!("http://{addr}"));

    let generated = client
        .generate_image("gpt-5.6-sol", "a test image", None, Some("low"))
        .await
        .expect("image response");
    assert_eq!(generated, "IMAGE_BYTES");
    server.await.unwrap();

    let request = bodies.lock().expect("bodies lock").pop().expect("request");
    let payload = request.split_once("\r\n\r\n").expect("HTTP body").1;
    let payload: serde_json::Value = serde_json::from_str(payload).expect("JSON request");
    assert_eq!(payload["tools"][0]["type"], "image_generation");
    assert_eq!(payload["tools"][0]["quality"], "low");
}

/// The WebSocket transport carries the same events as the SSE body — one text
/// frame per event, pings answered as keepalives — and the stream ends at the
/// response's terminal event while the socket stays open for the next request.
/// The handshake sends the WebSocket beta and the bearer; the first frame is
/// the HTTP body as a `response.create`.
#[allow(clippy::await_holding_lock, clippy::result_large_err)]
#[tokio::test]
async fn websocket_transport_streams_the_same_events_and_ends_at_the_terminal_frame() {
    type Seen = std::sync::Arc<std::sync::Mutex<(Vec<(String, String)>, Option<serde_json::Value>)>>;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Seen = std::sync::Arc::default();
    let server_seen = seen.clone();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let headers_seen = server_seen.clone();
        let mut ws = tokio_tungstenite::accept_hdr_async(
            socket,
            move |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                  response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                let mut seen = headers_seen.lock().unwrap();
                for (name, value) in request.headers() {
                    seen.0.push((
                        name.as_str().to_string(),
                        value.to_str().unwrap_or_default().to_string(),
                    ));
                }
                Ok(response)
            },
        )
        .await
        .unwrap();
        let Some(Ok(Message::Text(text))) = ws.next().await else {
            panic!("the first frame is the request");
        };
        server_seen.lock().unwrap().1 = Some(serde_json::from_str(&text).unwrap());
        let frames = [
            json!({"type":"response.created","response":{"id":"resp_ws"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","role":"assistant"}}),
            json!({"type":"response.output_text.delta","output_index":0,"delta":"Hi"}),
            json!({"type":"response.output_item.done","output_index":0,"item":{}}),
            json!({"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":4}}}),
        ];
        ws.send(Message::Text(frames[0].to_string())).await.unwrap();
        ws.send(Message::Ping(vec![1])).await.unwrap();
        for frame in &frames[1..] {
            ws.send(Message::Text(frame.to_string())).await.unwrap();
        }
        // The socket stays open: the client must end at the terminal event.
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });

    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_transport(super::websocket::Transport::Websocket);
    let mut stream = client
        .stream_message(&request(vec![InputMessage::user_text("hi")], None, None))
        .await
        .expect("open over websocket");

    let started = std::time::Instant::now();
    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("events") {
        if let StreamEvent::ContentBlockDelta(event) = event {
            if let ContentBlockDelta::TextDelta { text: delta } = event.delta {
                text.push_str(&delta);
            }
        }
    }
    server.abort();
    assert_eq!(text, "Hi");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the stream ends at the terminal event, not at the socket's close"
    );
    let (headers, create) = std::mem::take(&mut *seen.lock().unwrap());
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    };
    assert_eq!(
        header("openai-beta").as_deref(),
        Some(super::websocket::OPENAI_BETA_RESPONSES_WEBSOCKETS)
    );
    assert_eq!(header("authorization").as_deref(), Some("Bearer token"));
    assert_eq!(header("originator").as_deref(), Some(super::ORIGINATOR));
    let create = create.expect("the create frame was read");
    assert_eq!(create["type"], json!("response.create"));
    assert_eq!(create["model"], json!("gpt-5.6-sol"));
    assert_eq!(create["stream"], json!(true));
    assert!(create["input"].is_array(), "the HTTP body rides the frame: {create}");
}

/// Under `auto` only an https backend takes the socket, and only until a
/// handshake has failed in this process; `ws` forces it, `sse` refuses it.
#[test]
fn the_websocket_is_wanted_for_https_under_auto_and_follows_the_knob() {
    use super::websocket::Transport;
    let _guard = env_lock();
    let https = super::ChatGptBackendClient::new("token", None)
        .with_base_url("https://chatgpt.com/backend-api/codex/responses")
        .with_transport(Transport::Auto);
    let http = super::ChatGptBackendClient::new("token", None)
        .with_base_url("http://127.0.0.1:1/responses")
        .with_transport(Transport::Auto);
    super::WEBSOCKET_FALLBACK.store(false, std::sync::atomic::Ordering::Relaxed);
    assert!(https.websocket_wanted(), "auto + https");
    assert!(!http.websocket_wanted(), "auto + http stays on SSE (mocks, proxies)");
    super::WEBSOCKET_FALLBACK.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(!https.websocket_wanted(), "one failed handshake turns the session to SSE");
    super::WEBSOCKET_FALLBACK.store(false, std::sync::atomic::Ordering::Relaxed);
    let forced = super::ChatGptBackendClient::new("token", None)
        .with_base_url("http://127.0.0.1:1/responses")
        .with_transport(Transport::Websocket);
    assert!(forced.websocket_wanted(), "forced");
    let refused = super::ChatGptBackendClient::new("token", None)
        .with_base_url("https://chatgpt.com/backend-api/codex/responses")
        .with_transport(Transport::Sse);
    assert!(!refused.websocket_wanted(), "refused");
}

/// A forced socket whose handshake fails is the error it met — no silent
/// fallback hides a misconfigured transport from the person who forced it.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_forced_websocket_whose_handshake_fails_is_an_error_not_a_fallback() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut scratch = [0u8; 2048];
        let _ = socket.read(&mut scratch).await;
        let _ = socket
            .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n")
            .await;
    });
    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_transport(super::websocket::Transport::Websocket);
    let result = client
        .stream_message(&request(vec![InputMessage::user_text("hi")], None, None))
        .await;
    server.abort();
    let error = result.expect_err("a refused handshake is the error");
    assert!(error.to_string().contains("websocket"), "{error}");
}

fn tool_round_messages() -> (InputMessage, InputMessage) {
    let assistant = InputMessage {
        role: "assistant".into(),
        content: vec![InputContentBlock::ToolUse {
            id: "call_1".into(),
            name: "read".into(),
            input: json!({ "path": "x" }),
            cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: None,
    };
    let result = InputMessage {
        role: "user".into(),
        content: vec![InputContentBlock::ToolResult {
            tool_use_id: "call_1".into(),
            content: vec![crate::types::ToolResultContentBlock::Text {
                text: "data".into(),
            }],
            is_error: false,
            cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: None,
    };
    (assistant, result)
}

fn text_response_frames(id: &str, text: &str) -> Vec<serde_json::Value> {
    vec![
        json!({"type":"response.created","response":{"id":id}}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","role":"assistant"}}),
        json!({"type":"response.output_text.delta","output_index":0,"delta":text}),
        json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"msg","role":"assistant","status":"completed","content":[{"type":"output_text","text":text,"annotations":[]}]}}),
        json!({"type":"response.completed","response":{"id":id,"usage":{"input_tokens":3,"output_tokens":4}}}),
    ]
}

async fn drain_text(stream: &mut super::ChatGptStream) -> String {
    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("events") {
        if let StreamEvent::ContentBlockDelta(event) = event {
            if let ContentBlockDelta::TextDelta { text: delta } = event.delta {
                text.push_str(&delta);
            }
        }
    }
    text
}

/// A turn's second request rides the connection the first response left
/// behind: one socket, and the second `response.create` names the previous
/// response and carries only what is new after it — the tool result — not the
/// conversation again. codex's incremental requests.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn the_next_request_continues_the_previous_response_on_the_held_connection() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let frames: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
        std::sync::Arc::default();
    let (server_connections, server_frames) = (connections.clone(), frames.clone());
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            server_connections.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let frames = server_frames.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let create: serde_json::Value = serde_json::from_str(&text).unwrap();
                    let nth = {
                        let mut frames = frames.lock().unwrap();
                        frames.push(create);
                        frames.len()
                    };
                    let response = if nth == 1 {
                        vec![
                            json!({"type":"response.created","response":{"id":"resp_1"}}),
                            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":""}}),
                            json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\": \"x\"}"}),
                            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{\"path\": \"x\"}","status":"completed"}}),
                            json!({"type":"response.completed","response":{"id":"resp_1","usage":{"input_tokens":3,"output_tokens":4}}}),
                        ]
                    } else {
                        text_response_frames("resp_2", "Done")
                    };
                    for frame in response {
                        ws.send(Message::Text(frame.to_string())).await.unwrap();
                    }
                }
            });
        }
    });

    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_transport(super::websocket::Transport::Websocket);
    let first = request(vec![InputMessage::user_text("read x")], None, None);
    let mut stream = client.stream_message(&first).await.expect("first request");
    drain_text(&mut stream).await;

    let (assistant, result) = tool_round_messages();
    let second = request(
        vec![InputMessage::user_text("read x"), assistant, result],
        None,
        None,
    );
    let mut stream = client.stream_message(&second).await.expect("second request");
    let text = drain_text(&mut stream).await;
    server.abort();

    assert_eq!(text, "Done");
    assert_eq!(
        connections.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one connection carried both requests"
    );
    let frames = std::mem::take(&mut *frames.lock().unwrap());
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert!(
        frames[0].get("previous_response_id").is_none(),
        "the first request is whole: {}",
        frames[0]
    );
    assert_eq!(frames[1]["type"], json!("response.create"));
    assert_eq!(frames[1]["previous_response_id"], json!("resp_1"));
    assert_eq!(frames[1]["model"], frames[0]["model"]);
    let delta = frames[1]["input"].as_array().expect("input rides the frame");
    assert_eq!(delta.len(), 1, "only the tool result is new: {}", frames[1]["input"]);
    assert_eq!(delta[0]["type"], json!("function_call_output"));
    assert_eq!(delta[0]["call_id"], json!("call_1"));
}

/// A continuation the server no longer holds (`previous_response_not_found`)
/// goes out again whole on a fresh connection at once — no retry counted, no
/// backoff — as codex retries the full request.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_continuation_the_server_no_longer_holds_is_sent_whole_on_a_fresh_connection() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let frames: std::sync::Arc<std::sync::Mutex<Vec<(usize, serde_json::Value)>>> =
        std::sync::Arc::default();
    let server_frames = frames.clone();
    let server = tokio::spawn(async move {
        let mut connection = 0;
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            connection += 1;
            let frames = server_frames.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let create: serde_json::Value = serde_json::from_str(&text).unwrap();
                    let continuation = create.get("previous_response_id").is_some();
                    frames.lock().unwrap().push((connection, create));
                    let response = if continuation {
                        vec![json!({"type":"error","error":{"code":"previous_response_not_found","message":"Previous response was not found."}})]
                    } else if connection == 1 {
                        text_response_frames("resp_1", "Hi")
                    } else {
                        text_response_frames("resp_3", "Done")
                    };
                    for frame in response {
                        ws.send(Message::Text(frame.to_string())).await.unwrap();
                    }
                }
            });
        }
    });

    let client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_transport(super::websocket::Transport::Websocket);
    let first = request(vec![InputMessage::user_text("hi")], None, None);
    let mut stream = client.stream_message(&first).await.expect("first request");
    assert_eq!(drain_text(&mut stream).await, "Hi");

    let answer = InputMessage {
        role: "assistant".into(),
        content: vec![InputContentBlock::Text {
            text: "Hi".into(),
            cache_control: None,
        }],
        thought_signature: None,
        reasoning_replay: None,
    };
    let second = request(
        vec![
            InputMessage::user_text("hi"),
            answer,
            InputMessage::user_text("and then?"),
        ],
        None,
        None,
    );
    let notices = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = notices.clone();
    let started = std::time::Instant::now();
    let mut stream = client
        .stream_message(&second)
        .await
        .expect("second request")
        .with_retry_notice_callback(move |_notice| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
    let text = drain_text(&mut stream).await;
    server.abort();

    assert_eq!(text, "Done");
    assert_eq!(notices.load(std::sync::atomic::Ordering::SeqCst), 0, "no retry was announced");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "no backoff");
    let frames = std::mem::take(&mut *frames.lock().unwrap());
    let shape: Vec<(usize, bool, usize)> = frames
        .iter()
        .map(|(connection, create)| {
            (
                *connection,
                create.get("previous_response_id").is_some(),
                create["input"].as_array().map_or(0, Vec::len),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![(1, false, 1), (1, true, 1), (2, false, 3)],
        "whole, then a continuation the server refused, then whole again on a new connection: {frames:?}"
    );
}


#[test]
fn only_response_level_events_are_progress() {
    assert!(super::is_response_level_event(
        &json!({"type":"response.created","response":{"id":"r"}})
    ));
    assert!(super::is_response_level_event(
        &json!({"type":"response.reasoning_summary_text.delta","delta":"x"})
    ));
    assert!(super::is_response_level_event(
        &json!({"type":"response.completed"})
    ));
    assert!(
        !super::is_response_level_event(&json!({"type":"response.failed"})),
        "a failed response ends; it does not progress"
    );
    assert!(!super::is_response_level_event(
        &json!({"type":"response.incomplete"})
    ));
    assert!(!super::is_response_level_event(
        &json!({"type":"error","code":"server_error"})
    ));
    assert!(!super::is_response_level_event(
        &json!({"type":"codex.rate_limits"})
    ));
    assert!(!super::is_response_level_event(&json!({})));
}

// --- Stall-window scenes (t-43970) ------------------------------------------
//
// Each scene plays a scripted backend against the real stream: one script per
// accepted connection, each beat after its pause. The stall window is scaled
// from the production 240 s to SCENE_WINDOW, and the bundle ceiling keeps
// production's ratio (120 s of 240 s) as SCENE_CEILING. A bundle is a run of
// failed attempts with no response-level event between them. The `eprintln!`
// lines are the measurements the report quotes; run with `--nocapture`.
// Every time below is at scale 1 times [`STALL_SCALE`]; the numbers in these
// comments are at scale 1.

/// The production stall window (240 s), scaled down for these scenes.
const SCENE_WINDOW: std::time::Duration = stall_ms(300);
/// The production bundle ceiling (120 s), at the same ratio to the window.
const SCENE_CEILING: std::time::Duration = stall_ms(150);
/// Slack on a scene's expected duration: scheduler and socket overhead.
///
/// What it must stay under is the gap between the end a scene asserts and the
/// end it rules out, and in both scenes that use it that gap is one ceiling: a
/// window and the ceiling against two windows (450 against 600 ms), the ceiling
/// against a whole window (150 against 300 ms). So two thirds of a ceiling still
/// tells the two ends apart in both, and a busy machine has room: at 50 ms one
/// run ended 201.4 ms in, under a load of 34 to 66, and the same scene reached
/// 191 ms at a load of 28 (2026-11-16; alone it takes 152 to 155 ms). The
/// backoff scene is judged by the pause it chose instead (2026-11-28).
const SCENE_SLACK: std::time::Duration = stall_ms(100);
const _: () = assert!(
    SCENE_SLACK.as_millis() < SCENE_CEILING.as_millis(),
    "a slack of a whole ceiling could not tell a scene's end from the end it rules out"
);
/// A reconnect backoff four ceilings long: even its lowest jitter outlasts the bundle, so a
/// scene can show what a pause the bundle cannot afford does to the turn's end.
const SCENE_LONG_BACKOFF: std::time::Duration = stall_ms(600);
/// Upper bound on one scene. A scene that reaches it has hung.
const SCENE_LIMIT: std::time::Duration = stall_ms(20_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SceneWire {
    Sse,
    WebSocket,
}

/// What the scripted backend does on one connection.
#[derive(Clone)]
enum SceneBeat {
    /// A transport keep-alive: an SSE comment line, or a WebSocket ping.
    KeepAlive,
    /// One decoded Responses event.
    Event(serde_json::Value),
    /// Refuse the request with a 503 before any stream opens (SSE only).
    Refuse,
}

/// `(pause before the beat, beat)` pairs, played in order on one connection.
type SceneScript = Vec<(std::time::Duration, SceneBeat)>;

fn keep_alives(count: usize, every: std::time::Duration) -> SceneScript {
    (0..count).map(|_| (every, SceneBeat::KeepAlive)).collect()
}

/// Keep-alives and no events for about two windows, so the stall fires first.
fn silent_connection() -> SceneScript {
    keep_alives(100, stall_ms(20))
}

fn in_progress_beats(count: usize, every: std::time::Duration) -> SceneScript {
    (0..count)
        .map(|_| {
            (
                every,
                SceneBeat::Event(json!({"type":"response.in_progress","response":{"id":"resp_scene"}})),
            )
        })
        .collect()
}

/// A complete text answer; its first frame (`response.created`) arrives after
/// `first_after`, and the rest follow at once.
fn answer_after(first_after: std::time::Duration, text: &str) -> SceneScript {
    text_response_frames("resp_scene", text)
        .into_iter()
        .enumerate()
        .map(|(index, frame)| {
            let pause = if index == 0 {
                first_after
            } else {
                std::time::Duration::ZERO
            };
            (pause, SceneBeat::Event(frame))
        })
        .collect()
}

fn answer(text: &str) -> SceneScript {
    answer_after(std::time::Duration::ZERO, text)
}

/// A retryable failure frame, the shape a backend sends when it drops a response.
/// The code rides both places a backend puts it: top level (SSE `error` events)
/// and under `error` (the WebSocket error frame).
fn server_error_connection() -> SceneScript {
    server_error_connection_after(std::time::Duration::ZERO)
}

/// [`server_error_connection`], its failure frame arriving after `pause`: a
/// connection as slow as the backend or the machine makes it.
fn server_error_connection_after(pause: std::time::Duration) -> SceneScript {
    vec![(
        pause,
        SceneBeat::Event(json!({
            "type": "error",
            "code": "server_error",
            "message": "retry",
            "error": {"code": "server_error", "message": "retry"},
        })),
    )]
}

/// A reconnect the backend refuses at the door: its own open fails.
fn refused_connection() -> SceneScript {
    vec![(std::time::Duration::ZERO, SceneBeat::Refuse)]
}

/// Serve one script per accepted connection. Each connection gets its own task,
/// so a client that drops one never holds up the next accept.
async fn serve_scene_scripts(
    listener: tokio::net::TcpListener,
    scripts: Vec<SceneScript>,
    wire: SceneWire,
    connections: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    for script in scripts {
        let Ok((socket, _)) = listener.accept().await else {
            return;
        };
        connections.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::spawn(play_scene_script(socket, script, wire));
    }
}

async fn play_scene_script(mut socket: tokio::net::TcpStream, script: SceneScript, wire: SceneWire) {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::AsyncWriteExt;
    use tokio_tungstenite::tungstenite::Message;

    match wire {
        SceneWire::Sse => {
            let _ = read_http_request(&mut socket).await;
            if matches!(script.first(), Some((_, SceneBeat::Refuse))) {
                let _ = socket
                    .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n")
                    .await;
                return;
            }
            let head = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
            if socket.write_all(head).await.is_err() {
                return;
            }
            for (pause, beat) in script {
                tokio::time::sleep(pause).await;
                let line = match beat {
                    SceneBeat::KeepAlive => ": keepalive\n\n".to_string(),
                    SceneBeat::Event(frame) => format!("data: {frame}\n\n"),
                    SceneBeat::Refuse => return,
                };
                if socket.write_all(line.as_bytes()).await.is_err()
                    || socket.flush().await.is_err()
                {
                    return;
                }
            }
        }
        SceneWire::WebSocket => {
            let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else {
                return;
            };
            // The `response.create` frame; the script answers it.
            let _ = ws.next().await;
            for (pause, beat) in script {
                tokio::time::sleep(pause).await;
                let message = match beat {
                    SceneBeat::KeepAlive => Message::Ping(Vec::new()),
                    SceneBeat::Event(frame) => Message::Text(frame.to_string()),
                    SceneBeat::Refuse => return,
                };
                if ws.send(message).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// The client a scene runs against: the production restart policy with backoff
/// in milliseconds, the bundle ceiling scaled to the window, and the transport
/// pinned so the environment cannot change which one a scene runs.
fn scene_client(addr: std::net::SocketAddr, wire: SceneWire) -> super::ChatGptBackendClient {
    scene_client_backing_off(
        addr,
        wire,
        (stall_ms(1), stall_ms(2)),
    )
}

/// A scene client whose reconnects back off between `backoff.0` and `backoff.1` (jittered
/// in between by the production spread), for the scene where the pause outlasts the ceiling.
fn scene_client_backing_off(
    addr: std::net::SocketAddr,
    wire: SceneWire,
    backoff: (std::time::Duration, std::time::Duration),
) -> super::ChatGptBackendClient {
    let mut client = super::ChatGptBackendClient::new("token", None)
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(super::DEFAULT_STREAM_MAX_RETRIES, backoff.0, backoff.1);
    client.max_restart_wallclock = SCENE_CEILING;
    match wire {
        SceneWire::Sse => client.with_transport(super::websocket::Transport::Sse),
        SceneWire::WebSocket => client.with_transport(super::websocket::Transport::Websocket),
    }
}

/// A bundle clock that stands still: every reading is the first one, so a
/// bundle never runs out by the machine's time (t-76270).
fn held_restart_clock() -> std::time::Instant {
    static HELD: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *HELD.get_or_init(std::time::Instant::now)
}

/// The notices a scene's stream raised, in order.
type SceneNotices = std::sync::Arc<std::sync::Mutex<Vec<core_types::StreamRetryNotice>>>;

/// Drive one turn to its end: the text it produced and the error that ended it.
async fn play_scene_turn(client: &super::ChatGptBackendClient) -> (String, Option<ApiError>) {
    play_scene_turn_noting(client, &SceneNotices::default()).await
}

/// [`play_scene_turn`], keeping the notices the stream raised in `notices`.
async fn play_scene_turn_noting(
    client: &super::ChatGptBackendClient,
    notices: &SceneNotices,
) -> (String, Option<ApiError>) {
    let message_request = request(vec![InputMessage::user_text("hi")], None, None);
    let sink = notices.clone();
    let mut stream = match client.stream_message(&message_request).await {
        Ok(stream) => stream
            .with_retry_notice_callback(move |notice| sink.lock().unwrap().push(notice)),
        Err(error) => return (String::new(), Some(error)),
    };
    let mut text = String::new();
    loop {
        match stream.next_event().await {
            Ok(Some(StreamEvent::ContentBlockDelta(delta))) => {
                if let ContentBlockDelta::TextDelta { text: chunk } = delta.delta {
                    text.push_str(&chunk);
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => return (text, None),
            Err(error) => return (text, Some(error)),
        }
    }
}

fn restore_env(key: &str, value: Option<String>) {
    match value {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
}

/// Run one turn of `scripts` against a scripted backend with the scene window.
/// Returns the text, the error that ended the turn, the connections the backend
/// accepted (one per request sent), and the turn's wall-clock time.
#[allow(clippy::await_holding_lock)]
async fn run_scene(
    wire: SceneWire,
    scripts: Vec<SceneScript>,
) -> (String, Option<ApiError>, usize, std::time::Duration) {
    run_scene_backing_off(wire, scripts, None).await
}

/// [`run_scene`] with the reconnect backoff pinned to `backoff` when one is given; `None`
/// is the scene client's millisecond backoff.
#[allow(clippy::await_holding_lock)]
async fn run_scene_backing_off(
    wire: SceneWire,
    scripts: Vec<SceneScript>,
    backoff: Option<(std::time::Duration, std::time::Duration)>,
) -> (String, Option<ApiError>, usize, std::time::Duration) {
    run_scene_noting(wire, scripts, backoff, &SceneNotices::default()).await
}

/// [`run_scene_backing_off`], keeping the notices the stream raised in `notices`.
#[allow(clippy::await_holding_lock)]
async fn run_scene_noting(
    wire: SceneWire,
    scripts: Vec<SceneScript>,
    backoff: Option<(std::time::Duration, std::time::Duration)>,
    notices: &SceneNotices,
) -> (String, Option<ApiError>, usize, std::time::Duration) {
    run_scene_shaped(wire, scripts, backoff, notices, |_| {}).await
}

/// [`run_scene_noting`] on a scene client `shape` has set up first.
#[allow(clippy::await_holding_lock)]
async fn run_scene_shaped(
    wire: SceneWire,
    scripts: Vec<SceneScript>,
    backoff: Option<(std::time::Duration, std::time::Duration)>,
    notices: &SceneNotices,
    shape: impl FnOnce(&mut super::ChatGptBackendClient),
) -> (String, Option<ApiError>, usize, std::time::Duration) {
    let _guard = env_lock();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server = tokio::spawn(serve_scene_scripts(
        listener,
        scripts,
        wire,
        connections.clone(),
    ));
    let key = super::CHATGPT_STARTUP_NO_PROGRESS_TIMEOUT_ENV;
    let restore = std::env::var(key).ok();
    std::env::set_var(key, SCENE_WINDOW.as_millis().to_string());
    let mut client = match backoff {
        Some(backoff) => scene_client_backing_off(addr, wire, backoff),
        None => scene_client(addr, wire),
    };
    shape(&mut client);
    let started = std::time::Instant::now();
    let (text, error) = tokio::time::timeout(SCENE_LIMIT, play_scene_turn_noting(&client, notices))
        .await
        .expect("a scene ends within its limit");
    let elapsed = started.elapsed();
    restore_env(key, restore);
    server.abort();
    let connections = connections.load(std::sync::atomic::Ordering::SeqCst);
    (text, error, connections, elapsed)
}

fn report_scene(
    name: &str,
    text: &str,
    error: Option<&ApiError>,
    connections: usize,
    elapsed: std::time::Duration,
) {
    let error = error.map_or_else(|| "none".to_string(), ToString::to_string);
    eprintln!(
        "[t-43970 scene {name}] connections={connections} elapsed_ms={} text={text:?} error={error}",
        elapsed.as_millis(),
    );
}

/// The stream error type a turn ended with, looking through the retry wrapper.
fn scene_error_type(error: &ApiError) -> Option<&str> {
    match error {
        ApiError::RetriesExhausted { last_error, .. } => scene_error_type(last_error),
        ApiError::StreamApi { error_type, .. } => error_type.as_deref(),
        _ => None,
    }
}

/// Scene A: the backend keeps the socket alive and never answers. The first
/// window ends one connection; the bundle allows one reconnect, which may run
/// only to the bundle ceiling, so the turn ends after window + ceiling.
async fn check_silent_backend_gives_up(wire: SceneWire, name: &str) {
    let scripts = vec![silent_connection(), silent_connection(), silent_connection()];
    let (text, error, connections, elapsed) = run_scene(wire, scripts).await;
    report_scene(name, &text, error.as_ref(), connections, elapsed);
    assert!(text.is_empty(), "nothing was answered: {text:?}");
    let error = error.expect("a backend that never answers must end the turn");
    assert_eq!(scene_error_type(&error), Some("stream_startup_no_progress"), "{error}");
    assert!(
        matches!(error, ApiError::RetriesExhausted { attempts: 2, .. }),
        "two connections were tried: {error}"
    );
    assert_eq!(connections, 2, "one silent connection, one reconnect, then the turn ends");
    assert!(
        elapsed <= SCENE_WINDOW + SCENE_CEILING + SCENE_SLACK,
        "the reconnect may run only to the bundle ceiling: {elapsed:?}"
    );
}

#[tokio::test]
async fn silent_backend_gives_up_at_the_bundle_ceiling_sse() {
    if delegated_to_own_process() {
        return;
    }
    check_silent_backend_gives_up(SceneWire::Sse, "A-silent-sse").await;
}

#[tokio::test]
async fn silent_backend_gives_up_at_the_bundle_ceiling_websocket() {
    if delegated_to_own_process() {
        return;
    }
    check_silent_backend_gives_up(SceneWire::WebSocket, "A-silent-ws").await;
}

/// Scene B: three quick failures, then a silent connection. The bundle opened at
/// the first failure has a ceiling, and the silent connection may wait only the
/// rest of it: it ends the turn at the ceiling, not after a full window.
async fn check_quick_failures_then_silence(wire: SceneWire, name: &str) {
    let scripts = vec![
        server_error_connection(),
        server_error_connection(),
        server_error_connection(),
        silent_connection(),
        answer("never reached"),
    ];
    let (text, error, connections, elapsed) = run_scene(wire, scripts).await;
    report_scene(name, &text, error.as_ref(), connections, elapsed);
    assert!(text.is_empty(), "nothing was answered: {text:?}");
    let error = error.expect("the silent fourth connection ends the turn");
    assert_eq!(scene_error_type(&error), Some("stream_startup_no_progress"), "{error}");
    assert!(
        matches!(error, ApiError::RetriesExhausted { attempts: 4, .. }),
        "four connections were tried: {error}"
    );
    assert_eq!(connections, 4, "three quick failures and the silent fourth");
    assert!(
        elapsed <= SCENE_CEILING + SCENE_SLACK,
        "the silent wait is bounded by the bundle ceiling: {elapsed:?}"
    );
}

#[tokio::test]
async fn quick_failures_then_silence_end_at_the_ceiling_sse() {
    if delegated_to_own_process() {
        return;
    }
    check_quick_failures_then_silence(SceneWire::Sse, "B-quick-then-silent-sse").await;
}

#[tokio::test]
async fn quick_failures_then_silence_end_at_the_ceiling_websocket() {
    if delegated_to_own_process() {
        return;
    }
    check_quick_failures_then_silence(SceneWire::WebSocket, "B-quick-then-silent-ws").await;
}

/// Scene R: seven server errors in a row, then silence: the shape of the
/// reported turn. The eighth connection waits only the bundle's rest, and the
/// final error names the seven server errors that came before it.
///
/// Each error comes a fifth of the ceiling after its connection opens, as
/// slow as a Windows runner opens one (about 29 ms, t-76270): seven of them
/// outlast the ceiling by the machine's time. The scene holds the bundle's
/// clock still ([`held_restart_clock`]), so the bundle is judged by the count
/// and order of its connections, not by how fast the machine opens them, and
/// no elapsed time is asserted; [`SCENE_LIMIT`] still bounds a hang. That the
/// eighth waits only the bundle's rest is read from the final error, which
/// says how long it waited: the whole ceiling on the held clock, not the
/// window.
#[tokio::test]
async fn seven_server_errors_then_silence_names_the_bundle_and_ends_at_the_ceiling() {
    if delegated_to_own_process() {
        return;
    }
    let slow = SCENE_CEILING / 5;
    let mut scripts: Vec<SceneScript> =
        (0..7).map(|_| server_error_connection_after(slow)).collect();
    scripts.push(silent_connection());
    scripts.push(answer("never reached"));
    let (text, error, connections, elapsed) = run_scene_shaped(
        SceneWire::Sse,
        scripts,
        None,
        &SceneNotices::default(),
        |client| client.restart_clock = held_restart_clock,
    )
    .await;
    report_scene("R-seven-errors-then-silence-sse", &text, error.as_ref(), connections, elapsed);
    assert!(text.is_empty(), "nothing was answered: {text:?}");
    let error = error.expect("the silent eighth connection ends the turn");
    assert_eq!(
        scene_error_type(&error),
        Some("stream_startup_no_progress"),
        "the silent eighth's wait ends the turn: {error}"
    );
    assert!(
        matches!(error, ApiError::RetriesExhausted { attempts: 8, .. }),
        "eight connections were tried: {error}"
    );
    assert_eq!(connections, 8, "seven server errors and the silent eighth");
    let rest = format!("for {:.1}s after server_error x7", SCENE_CEILING.as_secs_f64());
    assert!(
        error.to_string().contains(&rest),
        "the silent eighth waits only the bundle's rest, after its seven server errors: {error}"
    );
}

/// Scene S: a quick failure whose reconnect backoff outlasts the bundle's ceiling. The
/// pause is cut to what the bundle has left, so the turn ends at the ceiling — not a whole
/// backoff past it with "reconnecting" on screen the while. Judged by the pause the client
/// chose, which its reconnect notice carries and it also sleeps: every pause at most the
/// ceiling, so a 600 ms backoff left uncut fails however busy the machine (CI 2026-11-28:
/// the pause was cut to 0.1 s and the turn still took 254 ms on a busy runner), and the turn
/// under a whole backoff, the end the scene rules out. That the pause equals the bundle's
/// rest exactly is not measured here.
async fn check_a_backoff_past_the_ceiling_is_cut(wire: SceneWire, name: &str) {
    let scripts = vec![
        server_error_connection(),
        silent_connection(),
        answer("never reached"),
    ];
    let notices = SceneNotices::default();
    let (text, error, connections, elapsed) = run_scene_noting(
        wire,
        scripts,
        Some((SCENE_LONG_BACKOFF, SCENE_LONG_BACKOFF)),
        &notices,
    )
    .await;
    report_scene(name, &text, error.as_ref(), connections, elapsed);
    assert!(text.is_empty(), "nothing was answered: {text:?}");
    let error = error.expect("the bundle ends the turn");
    assert!(
        matches!(error, ApiError::RetriesExhausted { attempts: 2, .. }),
        "the failed first connection and the reconnect the ceiling cut short: {error}"
    );
    let pauses: Vec<std::time::Duration> = notices
        .lock()
        .unwrap()
        .iter()
        .filter(|notice| notice.kind == core_types::StreamNoticeKind::Reconnect)
        .map(|notice| notice.delay)
        .collect();
    assert!(
        !pauses.is_empty() && pauses.iter().all(|pause| *pause <= SCENE_CEILING),
        "the pause is cut to the bundle's rest, at most the ceiling and not the whole backoff: {pauses:?}"
    );
    assert!(
        elapsed < SCENE_LONG_BACKOFF,
        "the turn ends before a whole backoff could pass: {elapsed:?}"
    );
}

#[tokio::test]
async fn a_backoff_past_the_ceiling_is_cut_to_the_bundles_rest_sse() {
    if delegated_to_own_process() {
        return;
    }
    check_a_backoff_past_the_ceiling_is_cut(SceneWire::Sse, "S-backoff-past-ceiling-sse").await;
}

#[tokio::test]
async fn a_backoff_past_the_ceiling_is_cut_to_the_bundles_rest_websocket() {
    if delegated_to_own_process() {
        return;
    }
    check_a_backoff_past_the_ceiling_is_cut(SceneWire::WebSocket, "S-backoff-past-ceiling-ws")
        .await;
}

/// One connection of the reported turn's shape (t-68710): the backend makes the response
/// (`response.created`) and then sends only keep-alives.
fn created_then_silent() -> SceneScript {
    let mut script: SceneScript = vec![(
        std::time::Duration::ZERO,
        SceneBeat::Event(json!({"type":"response.created","response":{"id":"resp_scene"}})),
    )];
    script.extend(silent_connection());
    script
}

/// Scene U: the reported turn (t-68710) as its code and timing allow it to be read; the turn's
/// own record kept no event names. Every connection answers `response.created` and then sends
/// only keep-alives, so each one closes its bundle and the ceiling never ends the run: the
/// ladder went on for eight full windows (33 minutes at 240 s). zo stops sending the request
/// after two cuts in a row, within two windows. The stop names the model, the wait and what
/// each attempt heard, and the one reconnect between the cuts names the model and the wait
/// too — never a transient provider error.
async fn check_a_model_that_makes_no_progress_is_stopped_after_two_cuts(
    wire: SceneWire,
    name: &str,
) {
    let scripts = (0..9).map(|_| created_then_silent()).collect();
    let notices = SceneNotices::default();
    let (text, error, connections, elapsed) = run_scene_noting(wire, scripts, None, &notices).await;
    report_scene(name, &text, error.as_ref(), connections, elapsed);
    for notice in notices.lock().unwrap().iter() {
        eprintln!(
            "[t-68710 scene {name}] notice label={:?} attempt={}/{} delay_ms={} no_progress={:?}",
            notice.label,
            notice.attempt,
            notice.max_attempts,
            notice.delay.as_millis(),
            notice.no_progress,
        );
    }
    assert!(text.is_empty(), "nothing was answered: {text:?}");
    let error = error.expect("a model that makes no progress must end the request");
    assert_eq!(scene_error_type(&error), Some("stream_startup_no_progress"), "{error}");
    assert_eq!(connections, 2, "two cuts in a row, then the request is not sent again");
    assert!(
        matches!(error, ApiError::RetriesExhausted { attempts: 2, .. }),
        "two attempts: {error}"
    );
    assert!(
        elapsed < SCENE_WINDOW * 3,
        "the request ends after two windows, before a third could pass: {elapsed:?}"
    );
    let said = error.to_string();
    // The words give a wait of a second or more in whole seconds: the window
    // (300 ms at scale 1, 1.5 s on this scale) reads "1s".
    assert!(
        said.contains(
            "gpt-5.6-sol made no progress for 1s, so zo cut the request (2/2) \
             and stopped sending it;"
        ),
        "the stop names the model, the wait and the cut: {said}"
    );
    assert!(
        said.contains(
            "attempt 1 heard response.created, then keep-alives only; \
             attempt 2 heard response.created, then keep-alives only"
        ),
        "the record says what each attempt heard: {said}"
    );
    assert_eq!(
        core_types::retry_signal::classify_error_text(&said),
        core_types::retry_signal::RetrySignal::Transient,
        "{said}"
    );
    let notices = notices.lock().unwrap();
    assert_eq!(notices.len(), 1, "one reconnect between the two cuts: {notices:?}");
    assert_eq!(
        notices[0].no_progress,
        Some(core_types::NoProgressCut {
            model: "gpt-5.6-sol".to_string(),
            waited: SCENE_WINDOW,
            cut: 1,
            of: 2,
        }),
        "the reconnect names the model and the wait"
    );
    assert_ne!(notices[0].label, "transient provider error");
}

#[tokio::test]
async fn a_model_that_makes_no_progress_is_stopped_after_two_cuts_sse() {
    if delegated_to_own_process() {
        return;
    }
    check_a_model_that_makes_no_progress_is_stopped_after_two_cuts(SceneWire::Sse, "U-no-progress-sse")
        .await;
}

#[tokio::test]
async fn a_model_that_makes_no_progress_is_stopped_after_two_cuts_websocket() {
    if delegated_to_own_process() {
        return;
    }
    check_a_model_that_makes_no_progress_is_stopped_after_two_cuts(
        SceneWire::WebSocket,
        "U-no-progress-ws",
    )
    .await;
}

/// Scene V: two cuts with a server error between them are not two in a row (t-68710). The
/// server error keeps the ladder's own rule, and the request goes out again and answers.
#[tokio::test]
async fn cuts_with_another_failure_between_them_are_not_in_a_row_sse() {
    if delegated_to_own_process() {
        return;
    }
    let mut failing: SceneScript = vec![(
        std::time::Duration::ZERO,
        SceneBeat::Event(json!({"type":"response.created","response":{"id":"resp_scene"}})),
    )];
    failing.extend(server_error_connection());
    let scripts = vec![
        created_then_silent(),
        failing,
        created_then_silent(),
        answer("answered after two cuts apart"),
    ];
    let (text, error, connections, elapsed) = run_scene(SceneWire::Sse, scripts).await;
    report_scene("V-cuts-apart-sse", &text, error.as_ref(), connections, elapsed);
    assert!(error.is_none(), "the request must go on: {error:?}");
    assert_eq!(text, "answered after two cuts apart");
    assert_eq!(connections, 4, "a cut, a server error, a cut, the answer");
}

/// Scene C: response-level events (`response.in_progress`) a third of a window
/// apart for three windows, with no text. The server is working on this
/// response, so the window must not end the connection.
async fn check_response_events_keep_the_window_open(wire: SceneWire, name: &str) {
    let frames = text_response_frames("resp_scene", "kept alive");
    let mut first: SceneScript = vec![(
        std::time::Duration::ZERO,
        SceneBeat::Event(frames[0].clone()),
    )];
    first.extend(in_progress_beats(9, SCENE_WINDOW / 3));
    first.extend(
        frames[1..]
            .iter()
            .cloned()
            .map(|frame| (std::time::Duration::ZERO, SceneBeat::Event(frame))),
    );
    let (text, error, connections, elapsed) =
        run_scene(wire, vec![first, answer("reconnected")]).await;
    report_scene(name, &text, error.as_ref(), connections, elapsed);
    assert!(error.is_none(), "the turn must not end: {error:?}");
    assert_eq!(text, "kept alive", "the first connection carries the answer");
    assert_eq!(connections, 1, "no reconnect while the server reports progress");
}

#[tokio::test]
async fn response_events_keep_the_window_open_sse() {
    if delegated_to_own_process() {
        return;
    }
    check_response_events_keep_the_window_open(SceneWire::Sse, "C-response-events-sse").await;
}

#[tokio::test]
async fn response_events_keep_the_window_open_websocket() {
    if delegated_to_own_process() {
        return;
    }
    check_response_events_keep_the_window_open(SceneWire::WebSocket, "C-response-events-ws").await;
}

/// Scene D: a reasoning summary that keeps arriving for four windows, with a
/// gap of a third of a window between deltas. Each delta is progress, so the
/// reasoning finishes on its first connection.
#[tokio::test]
async fn reasoning_summary_deltas_keep_one_connection_alive_sse() {
    if delegated_to_own_process() {
        return;
    }
    let frames = text_response_frames("resp_scene", "finished reasoning");
    let mut first: SceneScript = vec![
        (std::time::Duration::ZERO, SceneBeat::Event(frames[0].clone())),
        (
            std::time::Duration::ZERO,
            SceneBeat::Event(json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_scene"}})),
        ),
    ];
    first.extend((0..12).map(|_| {
        (
            SCENE_WINDOW / 3,
            SceneBeat::Event(json!({"type":"response.reasoning_summary_text.delta","output_index":0,"delta":"thinking"})),
        )
    }));
    first.extend(
        frames[1..]
            .iter()
            .cloned()
            .map(|frame| (std::time::Duration::ZERO, SceneBeat::Event(frame))),
    );
    let (text, error, connections, elapsed) =
        run_scene(SceneWire::Sse, vec![first, answer("reconnected")]).await;
    report_scene("D-reasoning-sse", &text, error.as_ref(), connections, elapsed);
    assert!(error.is_none(), "the turn must not end: {error:?}");
    assert_eq!(text, "finished reasoning", "the reasoning kept its first connection");
    assert_eq!(connections, 1, "no reconnect while reasoning deltas keep arriving");
}

/// How long a quiet-stretch scene stays quiet before its notice: under the
/// window its in-progress beats keep open, so the notice comes on the first
/// connection, long before the answer.
const SCENE_QUIET: std::time::Duration = stall_ms(150);

/// The notices one quiet stretch raises (t-71285): `response.created`, the
/// `opening` frames, `response.in_progress` beats a third of a window apart
/// for three windows — progress, but no content — then an answer on output
/// index 1, all on one SSE connection.
async fn quiet_stretch_notices(
    name: &str,
    opening: Vec<serde_json::Value>,
) -> Vec<core_types::StreamRetryNotice> {
    let frames = |frames: Vec<serde_json::Value>| {
        frames
            .into_iter()
            .map(|frame| (std::time::Duration::ZERO, SceneBeat::Event(frame)))
            .collect::<SceneScript>()
    };
    let mut script = frames(
        std::iter::once(json!({"type":"response.created","response":{"id":"resp_scene"}}))
            .chain(opening)
            .collect(),
    );
    script.extend(in_progress_beats(9, SCENE_WINDOW / 3));
    script.extend(frames(vec![
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"message","role":"assistant"}}),
        json!({"type":"response.output_text.delta","output_index":1,"delta":"answered"}),
        json!({"type":"response.output_item.done","output_index":1,"item":{"type":"message","id":"msg","role":"assistant","status":"completed","content":[{"type":"output_text","text":"answered","annotations":[]}]}}),
        json!({"type":"response.completed","response":{"id":"resp_scene","usage":{"input_tokens":3,"output_tokens":4}}}),
    ]));
    let notices = SceneNotices::default();
    let (text, error, connections, elapsed) =
        run_scene_shaped(SceneWire::Sse, vec![script], None, &notices, |client| {
            client.quiet_notice_after = SCENE_QUIET;
        })
        .await;
    let raised = notices.lock().unwrap().clone();
    report_scene(name, &text, error.as_ref(), connections, elapsed);
    assert!(error.is_none(), "the turn must not end: {error:?}");
    assert_eq!(text, "answered");
    assert_eq!(connections, 1, "no reconnect while the server reports progress");
    raised
}

/// The one quiet-stretch notice among `notices`.
fn the_quiet_notice(notices: &[core_types::StreamRetryNotice]) -> &core_types::StreamRetryNotice {
    let quiet = notices
        .iter()
        .filter(|notice| notice.kind != core_types::StreamNoticeKind::Reconnect)
        .collect::<Vec<_>>();
    assert_eq!(quiet.len(), 1, "one quiet stretch, one notice: {notices:?}");
    quiet[0]
}

/// A quiet stretch with no reasoning signal — the response was accepted and is
/// in progress, and nothing else came — is a wait, not reasoning (t-71285):
/// the notice still comes, and it does not say the model is reasoning.
#[tokio::test]
async fn a_quiet_stretch_without_a_reasoning_signal_is_not_called_reasoning() {
    if delegated_to_own_process() {
        return;
    }
    let notices = quiet_stretch_notices("Q-no-signal-sse", Vec::new()).await;
    let notice = the_quiet_notice(&notices);
    assert_ne!(
        notice.kind,
        core_types::StreamNoticeKind::QuietReasoning,
        "no reasoning item came, so the wait is not reasoning: {notice:?}"
    );
    assert_ne!(notice.label, core_types::QUIET_REASONING_LABEL, "{notice:?}");
}

/// A reasoning item that has closed is no signal for the quiet after it.
#[tokio::test]
async fn a_quiet_stretch_after_the_reasoning_item_closed_is_not_called_reasoning() {
    if delegated_to_own_process() {
        return;
    }
    let notices = quiet_stretch_notices(
        "Q-reasoning-closed-sse",
        vec![
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_scene"}}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_scene"}}),
        ],
    )
    .await;
    let notice = the_quiet_notice(&notices);
    assert_ne!(
        notice.kind,
        core_types::StreamNoticeKind::QuietReasoning,
        "the reasoning item closed before the quiet: {notice:?}"
    );
}

/// A quiet stretch inside an open reasoning item is reasoning: the model said
/// it began to think and has not written since.
#[tokio::test]
async fn a_quiet_stretch_inside_an_open_reasoning_item_is_called_reasoning() {
    if delegated_to_own_process() {
        return;
    }
    let notices = quiet_stretch_notices(
        "Q-reasoning-open-sse",
        vec![json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_scene"}})],
    )
    .await;
    let notice = the_quiet_notice(&notices);
    assert_eq!(notice.kind, core_types::StreamNoticeKind::QuietReasoning, "{notice:?}");
    assert_eq!(notice.label, core_types::QUIET_REASONING_LABEL);
}

/// The record a quiet stretch leaves in the restart log names the request, the
/// stretch, the event kinds and the keep-alives, and nothing the events
/// carried: no text, no reasoning, no id, and no event kind the server chose
/// off zo's list (t-71285).
#[test]
fn the_quiet_stretch_record_names_kinds_and_counts_and_carries_no_content() {
    let mut heard = super::AttemptHeard::sent_at(std::time::Instant::now());
    heard.hear(&[json!({"type":"response.created","response":{"id":"resp_PRIVATE"}})]);
    heard.hear(&[json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_PRIVATE","summary":[{"text":"PRIVATE summary"}]}})]);
    heard.hear(&[json!({"type":"response.reasoning_summary_text.delta","output_index":0,"delta":"PRIVATE thought"})]);
    heard.hear(&[json!({"type":"response.PRIVATE_kind","text":"PRIVATE text"})]);
    heard.hear(&[]);
    heard.hear(&[]);

    let words = heard.quiet_words(super::StreamRequestKind::CompactionSummary);
    assert!(!words.contains("PRIVATE"), "the record carries content: {words}");
    for said in [
        "compaction summary request",
        core_types::QuietStretch::Reasoning.words().phrase,
        "response.created",
        "response.output_item.added (reasoning)",
        "response.reasoning_summary_text.delta",
        "another response event",
        "2 keep-alives",
    ] {
        assert!(words.contains(said), "the record does not say {said:?}: {words}");
    }
    assert!(
        super::AttemptHeard::sent_at(std::time::Instant::now())
            .quiet_words(super::StreamRequestKind::Turn)
            .starts_with("turn request, waiting for the model;"),
        "a turn's record with nothing heard"
    );
}

/// Scene E: the server accepts the response (`response.created`), then goes
/// silent with keep-alives only. The window must still end that connection, so a
/// response-level event never switches the window off for good.
#[tokio::test]
async fn silence_after_a_response_event_still_ends_the_connection_sse() {
    if delegated_to_own_process() {
        return;
    }
    let frames = text_response_frames("resp_scene", "unused");
    let mut first: SceneScript = vec![(
        std::time::Duration::ZERO,
        SceneBeat::Event(frames[0].clone()),
    )];
    first.extend(silent_connection());
    let (text, error, connections, elapsed) =
        run_scene(SceneWire::Sse, vec![first, answer("reconnected after a dead tail")]).await;
    report_scene("E-dead-tail-sse", &text, error.as_ref(), connections, elapsed);
    assert!(error.is_none(), "the reconnect must answer: {error:?}");
    assert_eq!(text, "reconnected after a dead tail");
    assert_eq!(connections, 2, "the dead tail ends its connection");
}

/// Scene G: progress closes the bundle. The silent first connection opens a
/// bundle; the reconnect answers its `response.created` (progress) and then
/// fails fast, after more than the ceiling since the bundle opened. That failure
/// is not part of the old bundle, so one more reconnect answers.
#[tokio::test]
async fn progress_closes_the_bundle_so_a_later_failure_gets_a_fresh_one_sse() {
    if delegated_to_own_process() {
        return;
    }
    let frames = text_response_frames("resp_scene", "unused");
    let mut second: SceneScript = vec![(
        std::time::Duration::ZERO,
        SceneBeat::Event(frames[0].clone()),
    )];
    second.extend(keep_alives(9, stall_ms(20)));
    second.extend(server_error_connection());
    let scripts = vec![silent_connection(), second, answer("fresh bundle after progress")];
    let (text, error, connections, elapsed) = run_scene(SceneWire::Sse, scripts).await;
    report_scene("G-progress-closes-bundle-sse", &text, error.as_ref(), connections, elapsed);
    assert!(error.is_none(), "the later failure must be retried: {error:?}");
    assert_eq!(text, "fresh bundle after progress");
    assert_eq!(connections, 3, "silent, progress then a fast failure, the answer");
}

/// Scene H: a reconnect the backend refuses at the door (503 before any stream)
/// is one more failed attempt, and the turn goes on to the next one.
#[tokio::test]
async fn a_refused_reconnect_is_one_more_attempt_sse() {
    if delegated_to_own_process() {
        return;
    }
    let scripts = vec![
        server_error_connection(),
        refused_connection(),
        answer("recovered after a refused reconnect"),
    ];
    let (text, error, connections, elapsed) = run_scene(SceneWire::Sse, scripts).await;
    report_scene("H-refused-reconnect-sse", &text, error.as_ref(), connections, elapsed);
    assert!(error.is_none(), "the refused reconnect must be retried: {error:?}");
    assert_eq!(text, "recovered after a refused reconnect");
    assert_eq!(connections, 3, "a server error, the refusal, the answer");
}

/// Scene F: a reconnect that answers inside the bundle's budget succeeds, and the
/// next turn starts on a new connection with nothing carried over.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn reconnect_inside_the_bundle_answers_and_the_next_turn_starts_clean_sse() {
    if delegated_to_own_process() {
        return;
    }
    let _guard = env_lock();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let scripts = vec![
        silent_connection(),
        answer_after(SCENE_WINDOW / 5, "answered inside the bundle"),
        answer("second turn"),
    ];
    let server = tokio::spawn(serve_scene_scripts(
        listener,
        scripts,
        SceneWire::Sse,
        connections.clone(),
    ));
    let key = super::CHATGPT_STARTUP_NO_PROGRESS_TIMEOUT_ENV;
    let restore = std::env::var(key).ok();
    std::env::set_var(key, SCENE_WINDOW.as_millis().to_string());
    let client = scene_client(addr, SceneWire::Sse);

    let started = std::time::Instant::now();
    let (first_text, first_error) = tokio::time::timeout(SCENE_LIMIT, play_scene_turn(&client))
        .await
        .expect("the first turn ends within its limit");
    let first_elapsed = started.elapsed();
    let after_first = connections.load(std::sync::atomic::Ordering::SeqCst);

    let started = std::time::Instant::now();
    let (second_text, second_error) = tokio::time::timeout(SCENE_LIMIT, play_scene_turn(&client))
        .await
        .expect("the second turn ends within its limit");
    let second_elapsed = started.elapsed();
    let total = connections.load(std::sync::atomic::Ordering::SeqCst);

    restore_env(key, restore);
    server.abort();
    report_scene("F-reconnect-inside-bundle", &first_text, first_error.as_ref(), after_first, first_elapsed);
    report_scene("F-next-turn", &second_text, second_error.as_ref(), total, second_elapsed);
    assert!(first_error.is_none(), "the reconnect answers in its budget: {first_error:?}");
    assert_eq!(first_text, "answered inside the bundle");
    assert_eq!(after_first, 2, "the silent connection and its reconnect");
    assert!(second_error.is_none(), "the next turn starts clean: {second_error:?}");
    assert_eq!(second_text, "second turn");
    assert_eq!(total, 3, "the next turn opens its own connection");
    assert!(second_elapsed < SCENE_WINDOW, "the next turn answers at once: {second_elapsed:?}");
}

/// How long one measured request may take before its record says it timed out.
const MEASURE_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// The rest between two measured requests, so neither leans on the one before.
const MEASURE_PAUSE: std::time::Duration = std::time::Duration::from_secs(5);

/// Item 7 of t-68710, a measurement and not a rule: the user agent zo sends against
/// the installed Codex's, the rest of zo's request path the same, in six pairs on the
/// person's own ChatGPT login. The order inside a pair alternates, so a drift in the
/// backend falls on both versions. A record keeps timings, event kinds and their
/// counts, never the answer, the prompt or the login. The job names the record file,
/// the model and the installed version in `ZO_UA_MEASURE_OUT`, `ZO_UA_MEASURE_MODEL`
/// and `ZO_UA_MEASURE_NEW`; without them nothing is sent.
#[tokio::test]
#[ignore = "measurement, not a rule: live ChatGPT requests; run with --ignored --nocapture"]
async fn user_agent_versions_compared_live() {
    use std::io::Write as _;
    let (Ok(out), Ok(model), Ok(installed)) = (
        std::env::var("ZO_UA_MEASURE_OUT"),
        std::env::var("ZO_UA_MEASURE_MODEL"),
        std::env::var("ZO_UA_MEASURE_NEW"),
    ) else {
        eprintln!("[t-68710 ua] ZO_UA_MEASURE_OUT, ZO_UA_MEASURE_MODEL or ZO_UA_MEASURE_NEW is unset; nothing sent");
        return;
    };
    let login = chatgpt_login();
    let shipped = user_agent_version(super::USER_AGENT).to_string();
    let request = MessageRequest {
        model,
        max_tokens: 64,
        messages: vec![InputMessage::user_text("Reply with the single word: ready.")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: true,
        thinking: None,
        output_config: None,
        effort: Some(EffortLevel::Low),
        effort_band_ceiling: None,
    };
    let mut sink = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(out)
        .expect("the record file opens");
    for pair in 1..=6_u32 {
        let sequence = if pair % 2 == 1 { [&shipped, &installed] } else { [&installed, &shipped] };
        for (order, version) in (1_u32..).zip(sequence) {
            let mut client =
                super::ChatGptBackendClient::new(login.access_token.clone(), login.account_id.clone());
            client.user_agent = super::USER_AGENT.replacen(shipped.as_str(), version, 1);
            let mut record = measure_one(&client, &request).await;
            record["pair"] = json!(pair);
            record["order"] = json!(order);
            record["version"] = json!(version);
            eprintln!("[t-68710 ua] {record}");
            writeln!(sink, "{record}").expect("the record is written");
            tokio::time::sleep(MEASURE_PAUSE).await;
        }
    }
}

/// The person's own ChatGPT login, for a measurement.
fn chatgpt_login() -> super::ChatGptBackendClient {
    match crate::client::ProviderClient::from_provider_kind_with_auth_route(
        crate::providers::ProviderKind::OpenAi,
        crate::client::AuthRoute::OAuth,
    ) {
        Ok(crate::client::ProviderClient::ChatGpt(client)) => client,
        Ok(_) => panic!("the OpenAI login is not a ChatGPT login"),
        Err(error) => panic!("no ChatGPT login: {error}"),
    }
}

/// Whether the backend takes the system text at the head of the input and reads it
/// back from its cache: one conversation of two requests, its system text of some
/// 6,000 tokens new to the cache. Each record keeps token counts, the reasoning
/// context the backend chose and how many items it took out of the input, never the
/// answer or the login. The job names the model in `ZO_HEAD_MEASURE_MODEL`; without
/// it nothing is sent.
#[tokio::test]
#[ignore = "measurement: two live ChatGPT requests; run with --ignored --nocapture"]
async fn the_system_text_at_the_head_is_read_from_the_cache_live() {
    use std::fmt::Write as _;
    let Ok(model) = std::env::var("ZO_HEAD_MEASURE_MODEL") else {
        eprintln!("[head] ZO_HEAD_MEASURE_MODEL is unset; nothing sent");
        return;
    };
    let client = chatgpt_login();
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock")
        .as_nanos();
    let mut system = String::new();
    for rule in 1..=400_u32 {
        writeln!(system, "Rule {rule} of run {run}: answer in one word when one word is asked for.")
            .expect("a line");
    }
    let mut request = MessageRequest {
        model,
        max_tokens: 64,
        messages: vec![InputMessage::user_text("Reply with the single word: ready.")],
        system: Some(crate::types::system_from_string(system)),
        tools: None,
        tool_choice: None,
        stream: true,
        thinking: None,
        output_config: None,
        effort: Some(EffortLevel::Low),
        effort_band_ceiling: None,
    };
    let first = measure_one(&client, &request).await;
    eprintln!("[head] first {first}");
    tokio::time::sleep(MEASURE_PAUSE).await;
    request.messages.push(InputMessage {
        role: "assistant".into(),
        content: vec![InputContentBlock::Text { text: "ready".into(), cache_control: None }],
        thought_signature: None,
        reasoning_replay: None,
    });
    request.messages.push(InputMessage::user_text("Once more, please."));
    let second = measure_one(&client, &request).await;
    eprintln!("[head] second {second}");
    assert_eq!(second["status"], json!("response.completed"));
    let count = |name: &str| second[name].as_u64().unwrap_or_default();
    assert!(
        count("cached_tokens") * 10 > count("input_tokens") * 8,
        "the system text was billed again: {second}"
    );
}

/// One measured request: when its first response event and its first answer text came
/// after it was sent, each event kind it heard with its count, what its last event
/// says it cost, and how it ended.
async fn measure_one(client: &super::ChatGptBackendClient, request: &MessageRequest) -> serde_json::Value {
    let sent = std::time::Instant::now();
    let since_sent = || u64::try_from(sent.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut transport = match client.open_transport(request, false).await {
        Ok(transport) => transport,
        Err(error) => {
            return json!({"status": format!("not opened: {}", error_kind(&error)), "total_ms": since_sent()});
        }
    };
    let wire = if matches!(transport, super::ChatGptTransport::Ws(_)) { "websocket" } else { "sse" };
    let mut counts = std::collections::BTreeMap::<String, u32>::new();
    let (mut first_response, mut first_text, mut empty_batches) = (None, None, 0_u32);
    let mut last = serde_json::Value::Null;
    let status = loop {
        let left = MEASURE_LIMIT.saturating_sub(sent.elapsed());
        let batch = match tokio::time::timeout(left, transport.next_batch()).await {
            Err(_) => break "timed out".to_string(),
            Ok(Err(error)) => break error_kind(&error),
            Ok(Ok(None)) => break "stream ended".to_string(),
            Ok(Ok(Some(batch))) => batch,
        };
        let at = since_sent();
        empty_batches += u32::from(batch.is_empty());
        let mut ended = None;
        for event in &batch {
            let kind = plain_name(event.get("type").and_then(serde_json::Value::as_str).unwrap_or_default())
                .unwrap_or("other")
                .to_string();
            if kind.starts_with("response.") && first_response.is_none() {
                first_response = Some(at);
            }
            if kind == "response.output_text.delta" && first_text.is_none() {
                first_text = Some(at);
            }
            if matches!(kind.as_str(), "response.completed" | "response.failed" | "response.incomplete" | "error") {
                ended = Some(kind.clone());
                last = event["response"].clone();
            }
            *counts.entry(kind).or_default() += 1;
        }
        if let Some(kind) = ended {
            break kind;
        }
    };
    json!({
        "wire": wire,
        "status": status,
        "first_response_ms": first_response,
        "first_text_ms": first_text,
        "total_ms": since_sent(),
        "kinds": counts,
        "empty_batches": empty_batches,
        "input_tokens": last["usage"]["input_tokens"].as_u64(),
        "cached_tokens": super::usage_cached_tokens(last.get("usage")),
        "reasoning_context": last["reasoning"]["context"].as_str().and_then(plain_name),
        "input_transformations": last["input_transformations"].as_array().map(Vec::len),
    })
}

/// `name` when it is a plain dotted name of lower-case words
/// (`response.output_text.delta`, `server_error`): all the measurement keeps of the
/// server's words, so nothing else it wrote enters a record.
fn plain_name(name: &str) -> Option<&str> {
    let plain = (1..=64).contains(&name.len())
        && name
            .split('.')
            .all(|word| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_'));
    plain.then_some(name)
}

/// A measured request's error by its kind only: the HTTP status, or the stream
/// error's type.
fn error_kind(error: &ApiError) -> String {
    match error {
        ApiError::Api { status, .. } => format!("http {}", status.as_u16()),
        ApiError::StreamApi { error_type, .. } => {
            format!("stream error {}", error_type.as_deref().and_then(plain_name).unwrap_or("untyped"))
        }
        ApiError::Http(_) => "transport error".to_string(),
        _ => "other error".to_string(),
    }
}

/// The version in a Codex user agent: `0.144.1` in
/// `codex_cli_rs/0.144.1 (Mac OS; arm64) zo`.
fn user_agent_version(agent: &str) -> &str {
    agent
        .split_once('/')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .unwrap_or(agent)
}

#[test]
fn random_session_id_draws_distinct_thirty_two_char_hex_strings() {
    let first = super::random_session_id();
    let second = super::random_session_id();
    assert_eq!(first.len(), 32, "the session id is 16 bytes encoded as 32 hex chars");
    assert_eq!(second.len(), 32, "the session id is 16 bytes encoded as 32 hex chars");
    assert!(
        first.chars().all(|c| c.is_ascii_hexdigit()),
        "the session id is lowercase hex: {first}",
    );
    assert!(
        second.chars().all(|c| c.is_ascii_hexdigit()),
        "the session id is lowercase hex: {second}",
    );
    assert_ne!(first, second, "each session id is distinct");
}

/// zo's one tool list reaches a Responses model as written: every portable
/// schema keyword survives as `parameters` (t-96186).
#[test]
fn a_tool_reaches_the_responses_api_with_every_portable_keyword_as_written() {
    let tool = ToolDefinition {
        name: "Read".to_string(),
        description: Some("Read a file.".to_string()),
        input_schema: crate::tool_schema::every_portable_keyword(),
    };
    let wire = responses_tool(&tool);
    assert_eq!(wire["name"], "Read");
    assert_eq!(wire["parameters"], crate::tool_schema::every_portable_keyword());
}

/// A `{client:?}` — in a panic, a log, or the stream's own debug line — names
/// no login: neither the access token nor the account it belongs to.
#[test]
fn a_chatgpt_clients_debug_line_carries_no_token() {
    let client = super::ChatGptBackendClient::new(
        "fixture-chatgpt-access-token",
        Some("fixture-account-id".to_string()),
    );
    let line = format!("{client:?}");
    assert!(!line.contains("fixture-chatgpt-access-token"), "the token never prints: {line}");
    assert!(!line.contains("fixture-account-id"), "the account never prints: {line}");
    assert!(client.speaks_with_bearer("fixture-chatgpt-access-token"));
    assert!(!client.speaks_with_bearer("another-token"));
}
