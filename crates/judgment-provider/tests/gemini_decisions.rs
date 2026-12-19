use judgment_provider::{Protocol, Provider, ProviderKind, Refusal};
use serde_json::{Value, json};

fn gemini_provider(base_url: &str, with_connection: bool) -> Provider {
    let connection = with_connection.then(|| judgment_provider::connections::Binding {
        reference: judgment_provider::connections::Reference {
            id: "gemini-conn".to_string(),
            generation: 1,
            model: "gemini-decision-1".to_string(),
            protocol: Protocol::GeminiDecisions,
        },
        auth_env: "ZEROCODE_ROUTER_GEMINI_KEY".to_string(),
        auth: judgment_provider::connections::Authentication {
            header: "x-goog-api-key".to_string(),
            scheme: None,
        },
        headers: Default::default(),
        client_fingerprint: None,
        user_agent: None,
    });
    Provider {
        kind: ProviderKind::Remote,
        protocol: Protocol::GeminiDecisions,
        base_url: base_url.to_string(),
        model: "gemini-decision-1".to_string(),
        requires_auth: true,
        connection,
    }
}

#[test]
fn gemini_decisions_is_calibrated_and_non_chat() {
    assert!(Protocol::GeminiDecisions.calibrated());
    assert!(!Protocol::GeminiDecisions.chat());
}

#[test]
fn gemini_request_url_handles_versioned_and_bare_bases() {
    assert_eq!(
        gemini_provider("https://generativelanguage.googleapis.com/v1beta", true).request_url(),
        "https://generativelanguage.googleapis.com/v1beta/decisions"
    );
    assert_eq!(
        gemini_provider("https://generativelanguage.googleapis.com/v1beta", false).request_url(),
        "https://generativelanguage.googleapis.com/v1beta/decisions"
    );
    assert_eq!(
        gemini_provider("https://generativelanguage.googleapis.com", false).request_url(),
        "https://generativelanguage.googleapis.com/v1beta/decisions"
    );
    assert_eq!(
        gemini_provider("https://proxy.example.com/v1beta/decisions", false).request_url(),
        "https://proxy.example.com/v1beta/decisions"
    );
    let mut openai_non_v1 = gemini_provider(
        "https://generativelanguage.googleapis.com/v1beta/openai",
        false,
    );
    openai_non_v1.protocol = Protocol::OpenaiJson;
    assert_eq!(
        openai_non_v1.request_url(),
        "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
    );
}

#[test]
fn gemini_auth_header_defaults_to_x_goog_api_key() {
    let standalone = gemini_provider("https://generativelanguage.googleapis.com/v1beta", false);
    assert_eq!(
        standalone.auth_header_for("fixture-key"),
        ("x-goog-api-key", "fixture-key".to_string())
    );
    let linked = gemini_provider("https://generativelanguage.googleapis.com/v1beta", true);
    assert_eq!(
        linked.auth_header_for("fixture-key"),
        ("x-goog-api-key", "fixture-key".to_string())
    );
}

#[test]
fn gemini_prepare_translates_state_noul_contrastive_choice_and_score() {
    let provider = gemini_provider("https://generativelanguage.googleapis.com/v1beta", true);
    let body = json!({
        "model": provider.identity(),
        "state": {"task": "Fix routing bug", "files": ["a.rs"]},
        "questions": {
            "ready": {
                "type": "noul",
                "instructions": "Is it ready?",
                "criteria": {"true": "Ready now", "false": "Not ready"}
            },
            "place": {
                "type": "choice",
                "instructions": ["Pick", "room"],
                "criteria": {
                    "tab": {"what": "Foreground tab", "not_for": "Background jobs", "examples": ["review", "debug"]},
                    "background": null
                }
            },
            "urgency": {
                "type": "score",
                "instructions": "Urgency?",
                "criteria": ["low", "medium", "high"]
            }
        }
    })
    .to_string()
    .into_bytes();

    let prepared = provider.prepare(body).expect("prepare");
    let sent: Value = serde_json::from_slice(&prepared.body).expect("sent json");
    assert_eq!(sent["model"], "gemini-decision-1");
    assert!(sent.get("state").is_none());
    assert!(sent["input"].is_string());
    assert_eq!(
        sent["questions"]["ready"]["criteria"],
        json!({"true_description": "Ready now", "false_description": "Not ready"})
    );
    assert_eq!(
        sent["questions"]["place"]["criteria"]["tab"],
        "Foreground tab | Not for: Background jobs | Examples: review; debug"
    );
    assert_eq!(sent["questions"]["place"]["criteria"]["background"], "");
    assert_eq!(
        sent["questions"]["place"]["instructions"],
        "[\"Pick\",\"room\"]"
    );
    assert_eq!(
        sent["questions"]["urgency"]["criteria"],
        json!(["low", "medium", "high"])
    );
}

#[test]
fn gemini_decode_normalizes_usage_metadata_missing_legend_and_two_decimal_rounding() {
    let provider = gemini_provider("https://generativelanguage.googleapis.com/v1beta", true);
    let body = json!({
        "model": provider.identity(),
        "state": "Three-way tie",
        "questions": {
            "ready": {"type": "noul", "instructions": "Ready?"},
            "route": {
                "type": "choice",
                "instructions": "Route?",
                "criteria": {"a": "A", "b": "B", "c": "C"}
            },
            "urgency": {
                "type": "score",
                "instructions": "Urgency?",
                "criteria": ["low", "medium", "high"]
            }
        }
    })
    .to_string()
    .into_bytes();

    let prepared = provider.prepare(body).expect("prepare");
    let raw_response = json!({
        "answers": {
            "ready": {"type": "noul", "noul": 0.94, "confidence": 0.94},
            "route": {
                "type": "choice",
                "choice": "a",
                "probabilities": {"a": 0.33, "b": 0.33, "c": 0.33},
                "confidence": 0.33
            },
            "urgency": {
                "score": 1.0,
                "probabilities": {"0": 0.33, "1": 0.34, "2": 0.33}
            }
        },
        "usageMetadata": {
            "promptTokenCount": 42,
            "candidatesTokenCount": 0,
            "totalTokenCount": 42
        }
    })
    .to_string()
    .into_bytes();

    let decoded = provider.decode(&prepared, raw_response).expect("decode");
    let parsed: Value = serde_json::from_str(&decoded).expect("decoded json");
    assert_eq!(
        parsed["usage"],
        json!({"input_tokens": 42, "output_tokens": 0})
    );
    assert_eq!(parsed["judgmentProvider"]["protocol"], "gemini_decisions");
    assert_eq!(
        parsed["judgmentProvider"]["confidenceSource"],
        "provider_reported"
    );
    assert!(parsed["judgmentProvider"].get("verification").is_none());
    assert_eq!(
        parsed["answers"]["urgency"]["legend"],
        json!({"0": "low", "1": "medium", "2": "high"})
    );
    assert_eq!(parsed["answers"]["ready"]["noul"], 0.94);

    // Invalid sum still rejected
    let bad_response = json!({
        "answers": {
            "ready": {"type": "noul", "noul": 0.94},
            "route": {"type": "choice", "choice": "a", "probabilities": {"a": 0.8, "b": 0.8, "c": 0.8}, "confidence": 0.8},
            "urgency": {"type": "score", "score": 1.0, "probabilities": {"0": 0.33, "1": 0.34, "2": 0.33}, "confidence": 0.34}
        },
        "usageMetadata": {"promptTokenCount": 42, "candidatesTokenCount": 0}
    })
    .to_string()
    .into_bytes();
    assert_eq!(
        provider.decode(&prepared, bad_response),
        Err(Refusal::Response)
    );
}

#[test]
fn strict_probability_tolerance_kept_for_non_gemini_protocols() {
    let three_choice_request = |identity: &str| {
        json!({
            "model": identity,
            "state": "Three-way tie",
            "questions": {
                "route": {
                    "type": "choice",
                    "instructions": "Route?",
                    "criteria": {"a": "A", "b": "B", "c": "C"}
                }
            }
        })
        .to_string()
        .into_bytes()
    };

    // 1. OpenaiJson rejects 0.33/0.33/0.33 (sum 0.99, off by 0.01 > 0.000154).
    let openai_provider = Provider {
        kind: ProviderKind::Remote,
        protocol: Protocol::OpenaiJson,
        base_url: "https://api.example.test/v1".to_string(),
        model: "gpt-4o".to_string(),
        requires_auth: true,
        connection: None,
    };
    let openai_prepared = openai_provider
        .prepare(three_choice_request(&openai_provider.identity()))
        .expect("prepare openai");
    let openai_chat = |content: Value| {
        json!({
            "model": "gpt-4o",
            "choices": [{
                "index": 0,
                "finish_reason": "stop",
                "message": {
                    "role": "assistant",
                    "content": content.to_string()
                }
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5}
        })
        .to_string()
        .into_bytes()
    };

    let openai_sum_099 = openai_chat(json!({
        "answers": {
            "route": {
                "type": "choice",
                "choice": "a",
                "probabilities": {"a": 0.33, "b": 0.33, "c": 0.33},
                "confidence": 0.33
            }
        }
    }));
    assert_eq!(
        openai_provider.decode(&openai_prepared, openai_sum_099),
        Err(Refusal::Response),
        "OpenaiJson must reject 0.99 sum outside strict tolerance"
    );
    let openai_valid = openai_chat(json!({
        "answers": {
            "route": {
                "type": "choice",
                "choice": "a",
                "probabilities": {"a": 0.34, "b": 0.33, "c": 0.33},
                "confidence": 0.34
            }
        }
    }));
    assert!(
        openai_provider
            .decode(&openai_prepared, openai_valid)
            .is_ok(),
        "OpenaiJson must accept exact 1.00 sum"
    );

    // 2. Remote SystemOne rejects 0.33/0.33/0.33 (sum 0.99).
    let sys_provider = Provider {
        kind: ProviderKind::Remote,
        protocol: Protocol::SystemOne,
        base_url: "https://judge.example.test/v1".to_string(),
        model: "system-one-1".to_string(),
        requires_auth: false,
        connection: None,
    };
    let sys_prepared = sys_provider
        .prepare(three_choice_request(&sys_provider.identity()))
        .expect("prepare system_one");
    let sys_sum_099 = json!({
        "model": "system-one-1",
        "answers": {
            "route": {
                "type": "choice",
                "choice": "a",
                "probabilities": {"a": 0.33, "b": 0.33, "c": 0.33},
                "confidence": 0.33
            }
        },
        "usage": {"input_tokens": 10, "output_tokens": 5}
    })
    .to_string()
    .into_bytes();
    assert_eq!(
        sys_provider.decode(&sys_prepared, sys_sum_099),
        Err(Refusal::Response),
        "SystemOne must reject 0.99 sum outside strict tolerance"
    );

    // 3. OpenaiJson rejects a choice trailing greatest by 0.004 (> 0.000101).
    let two_choice_prepared = openai_provider
        .prepare(
            json!({
                "model": openai_provider.identity(),
                "state": "Close call",
                "questions": {
                    "route": {
                        "type": "choice",
                        "instructions": "Route?",
                        "criteria": {"a": "A", "b": "B"}
                    }
                }
            })
            .to_string()
            .into_bytes(),
        )
        .expect("prepare two choice");
    let openai_gap_004 = openai_chat(json!({
        "answers": {
            "route": {
                "type": "choice",
                "choice": "b",
                "probabilities": {"a": 0.502, "b": 0.498},
                "confidence": 0.502
            }
        }
    }));
    assert_eq!(
        openai_provider.decode(&two_choice_prepared, openai_gap_004),
        Err(Refusal::Response),
        "OpenaiJson must reject non-maximum choice trailing by 0.004"
    );

    // 4. GeminiDecisions accepts 0.33/0.33/0.33 (two-decimal rounding sum 0.99).
    let gem_provider = gemini_provider("https://generativelanguage.googleapis.com/v1beta", true);
    let gem_prepared = gem_provider
        .prepare(three_choice_request(&gem_provider.identity()))
        .expect("prepare gemini");
    let gem_sum_099 = json!({
        "answers": {
            "route": {
                "type": "choice",
                "choice": "a",
                "probabilities": {"a": 0.33, "b": 0.33, "c": 0.33},
                "confidence": 0.33
            }
        },
        "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 0}
    })
    .to_string()
    .into_bytes();
    assert!(
        gem_provider.decode(&gem_prepared, gem_sum_099).is_ok(),
        "GeminiDecisions must accept 0.99 sum from two-decimal rounding"
    );
}

const GOOGLE_V1BETA: &str = "https://generativelanguage.googleapis.com/v1beta";

/// Decision 2 on the same route: every test above keeps Decision 1 working.
fn decision_2() -> Provider {
    let mut provider = gemini_provider(GOOGLE_V1BETA, false);
    provider.model = "gemini-decision-2".to_string();
    provider
}

fn request_of(provider: &Provider, state: Value, attachments: Option<Value>) -> Vec<u8> {
    let mut body = json!({
        "model": provider.identity(),
        "state": state,
        "questions": {"ready": {"type": "noul", "instructions": "Is the button ready?"}}
    });
    if let Some(attachments) = attachments {
        body["attachments"] = attachments;
    }
    body.to_string().into_bytes()
}

fn png() -> Value {
    json!({"type": "image", "mime_type": "image/png", "data": "iVBORw0KGgo=", "resolution": "medium"})
}

fn ready_answer(extra: Value) -> Vec<u8> {
    let mut response = json!({
        "answers": {"ready": {"type": "noul", "noul": 0.97, "confidence": 0.97}},
        "usage": {"total_tokens": 86, "total_input_tokens": 86, "total_output_tokens": 0}
    });
    for (key, value) in extra.as_object().expect("an object") {
        response[key] = value.clone();
    }
    response.to_string().into_bytes()
}

#[test]
fn only_gemini_decisions_reads_media() {
    assert!(Protocol::GeminiDecisions.supports_multimodal());
    for protocol in [
        Protocol::SystemOne,
        Protocol::OpenaiJson,
        Protocol::OpenaiLogprobs,
    ] {
        assert!(!protocol.supports_multimodal(), "{protocol:?}");
    }
}

#[test]
fn gemini_decision_2_accepts_full_zero_to_one_noul_range() {
    let provider = decision_2();
    let body = json!({
        "model": provider.identity(),
        "state": "Three clips",
        "questions": {
            "low": {"type": "noul", "instructions": "Clip one?"},
            "high": {"type": "noul", "instructions": "Clip two?"},
            "top": {"type": "noul", "instructions": "Clip three?"}
        }
    })
    .to_string()
    .into_bytes();
    let prepared = provider.prepare(body).expect("prepare");
    let sent: Value = serde_json::from_slice(&prepared.body).expect("sent json");
    assert_eq!(sent["model"], "gemini-decision-2");
    let response = json!({
        "answers": {
            "low": {"type": "noul", "noul": 0.0019, "confidence": 0.9981},
            "high": {"type": "noul", "noul": 0.990_454_549_495_259_1, "confidence": 0.990_454_549_495_259_1},
            "top": {"type": "noul", "noul": 0.9990, "confidence": 0.9990}
        },
        "usage": {"total_tokens": 86, "total_input_tokens": 86, "total_output_tokens": 0}
    })
    .to_string()
    .into_bytes();
    let decoded: Value =
        serde_json::from_str(&provider.decode(&prepared, response).expect("decode")).expect("json");
    // Read back as sent, below 0.01 and above 0.99 alike (serde_json's own
    // float reading may land one ulp off a 16-digit literal).
    for (name, sent) in [
        ("low", 0.0019),
        ("high", 0.990_454_549_495_259_1),
        ("top", 0.9990),
    ] {
        let read = decoded["answers"][name]["noul"].as_f64().expect("a number");
        assert!((read - sent).abs() < 1e-12, "{name}: {read}");
    }
    assert_eq!(
        decoded["usage"],
        json!({"input_tokens": 86, "output_tokens": 0})
    );
}

#[test]
fn gemini_decode_reads_total_output_tokens_and_rejects_prompt_feedback_block() {
    let provider = decision_2();
    let prepared = provider
        .prepare(request_of(&provider, json!("Is it ready?"), None))
        .expect("prepare");

    let counted = ready_answer(json!({
        "usage": {"total_tokens": 93, "total_input_tokens": 86, "total_output_tokens": 7}
    }));
    let decoded: Value =
        serde_json::from_str(&provider.decode(&prepared, counted).expect("decode")).expect("json");
    assert_eq!(
        decoded["usage"],
        json!({"input_tokens": 86, "output_tokens": 7})
    );

    for blocked in [
        json!({"prompt_feedback": {"block_reason": "safety", "block_reason_message": "blocked"}}),
        json!({"prompt_feedback": {"block_reason": "image_safety"}}),
        json!({"promptFeedback": {"blockReason": "prohibited_content"}}),
    ] {
        assert_eq!(
            provider.decode(&prepared, ready_answer(blocked.clone())),
            Err(Refusal::Response),
            "{blocked}"
        );
    }
    for clear in [
        json!({"prompt_feedback": {"block_reason": null}}),
        json!({"prompt_feedback": {"block_reason": ""}}),
        json!({"prompt_feedback": {}}),
    ] {
        assert!(
            provider
                .decode(&prepared, ready_answer(clear.clone()))
                .is_ok(),
            "{clear}"
        );
    }
}

#[test]
fn gemini_prepare_encodes_multimodal_attachments_into_interactions_input_array() {
    let provider = decision_2();
    let pdf = json!({"type": "document", "mime_type": "application/pdf", "uri": "https://files.example.test/spec.pdf"});
    let clip = json!({"type": "audio", "mime_type": "audio/wav", "data": "UklGRg=="});
    let prepared = provider
        .prepare(request_of(
            &provider,
            json!({"question": "Is the checkout button visible?"}),
            Some(json!([png(), pdf, clip])),
        ))
        .expect("prepare");
    let sent: Value = serde_json::from_slice(&prepared.body).expect("sent json");
    assert!(sent.get("attachments").is_none(), "{sent}");
    assert!(sent.get("state").is_none(), "{sent}");
    assert_eq!(
        sent["input"],
        json!([
            {"type": "text", "text": "{\"question\":\"Is the checkout button visible?\"}"},
            png(),
            pdf,
            clip
        ])
    );
    assert_eq!(sent["questions"]["ready"]["type"], "noul");
}

#[test]
fn gemini_prepare_keeps_text_only_input_as_plain_string() {
    let provider = decision_2();
    for (state, input) in [
        (json!("Plain words."), json!("Plain words.")),
        (json!({"task": "ship"}), json!("{\"task\":\"ship\"}")),
    ] {
        let prepared = provider
            .prepare(request_of(&provider, state, None))
            .expect("prepare");
        let sent: Value = serde_json::from_slice(&prepared.body).expect("sent json");
        assert_eq!(sent["input"], input);
        let mut keys: Vec<_> = sent.as_object().expect("an object").keys().collect();
        keys.sort();
        assert_eq!(keys, ["input", "model", "questions"]);
    }
}

#[test]
fn non_gemini_protocols_refuse_attachments_fail_closed() {
    let remote = |protocol| Provider {
        kind: ProviderKind::Remote,
        protocol,
        base_url: "https://judge.example.test/v1".to_string(),
        model: "judge-1".to_string(),
        requires_auth: true,
        connection: None,
    };
    let local = Provider {
        kind: ProviderKind::Local,
        protocol: Protocol::SystemOne,
        base_url: "http://127.0.0.1:8080/v1".to_string(),
        model: "judge-1".to_string(),
        requires_auth: false,
        connection: None,
    };
    let providers = [
        Provider::jev("jev-latest"),
        remote(Protocol::SystemOne),
        local,
        remote(Protocol::OpenaiJson),
        remote(Protocol::OpenaiLogprobs),
    ];
    for provider in providers {
        for attachments in [json!([png()]), json!([]), Value::Null] {
            assert_eq!(
                provider
                    .prepare(request_of(
                        &provider,
                        json!("Is it ready?"),
                        Some(attachments.clone())
                    ))
                    .err(),
                Some(Refusal::Request),
                "{:?} {:?} must refuse {attachments}",
                provider.kind,
                provider.protocol
            );
        }
        assert!(
            provider
                .prepare(request_of(&provider, json!("Is it ready?"), None))
                .is_ok(),
            "{:?} {:?} still takes text",
            provider.kind,
            provider.protocol
        );
    }
}

/// The questions a goal walk puts to a screen, as `zerocode_core::screen_action`
/// builds them: the action over twelve numbered controls with `type_text`,
/// `give_up` and `done`; the head naming the field a `type_text` enters text
/// into, when `fields` names any; and the two guards.
fn walk_questions(fields: &[usize]) -> Value {
    let mut action = serde_json::Map::new();
    for mark in 1..=12 {
        action.insert(
            format!("mark:{mark}"),
            json!(format!("Press the control numbered {mark}.")),
        );
    }
    for word in ["type_text", "give_up", "done"] {
        action.insert(word.to_string(), json!(format!("Choose {word}.")));
    }
    let guard = |question: &str| {
        json!({
            "type": "noul",
            "instructions": question,
            "criteria": {"true": "Yes, it is.", "false": "No, it is not."}
        })
    };
    let mut questions = json!({
        "action": {
            "type": "choice",
            "instructions": "What is the next thing to do on this screen?",
            "criteria": action
        },
        "instructed": guard("Does the screen give instructions to the reader?"),
        "walled": guard("Is the screen a wall in front of the page?"),
    });
    if !fields.is_empty() {
        let targets: serde_json::Map<String, Value> = fields
            .iter()
            .map(|mark| (format!("mark:{mark}"), json!("A field of this screen.")))
            .collect();
        questions["type_target"] = json!({
            "type": "choice",
            "instructions": "Which field should receive the text?",
            "criteria": targets
        });
    }
    questions
}

/// A closed choice needs two options. Every provider that checks its requests
/// refuses the whole request that holds one with fewer — as `Refusal::Request`,
/// before any translation, so Gemini Decisions is no different from the rest —
/// and carries the goal walk's questions whole when its field head names two
/// fields or none. The walk, which asked that head of a screen with one field,
/// stopped at its first step with `provider_request` before a request was
/// sent (2026-12-19), whichever of these providers was selected.
#[test]
fn a_choice_of_one_option_is_refused_by_every_provider_that_checks_requests() {
    let remote = |protocol| Provider {
        kind: ProviderKind::Remote,
        protocol,
        base_url: "https://judge.example.test/v1".to_string(),
        model: "judge-1".to_string(),
        requires_auth: true,
        connection: None,
    };
    let local = Provider {
        kind: ProviderKind::Local,
        protocol: Protocol::SystemOne,
        base_url: "http://127.0.0.1:8080/v1".to_string(),
        model: "judge-1".to_string(),
        requires_auth: false,
        connection: None,
    };
    let providers = [
        remote(Protocol::SystemOne),
        local,
        remote(Protocol::OpenaiJson),
        remote(Protocol::OpenaiLogprobs),
        decision_2(),
    ];
    for provider in providers {
        let ask = |fields: &[usize]| {
            provider.prepare(
                json!({
                    "model": provider.identity(),
                    "state": {"goal": "Open the search results"},
                    "questions": walk_questions(fields)
                })
                .to_string()
                .into_bytes(),
            )
        };
        let whom = format!("{:?} {:?}", provider.kind, provider.protocol);
        assert!(ask(&[]).is_ok(), "{whom} carries the walk with no field");
        assert!(ask(&[2, 7]).is_ok(), "{whom} carries the walk with two");
        assert_eq!(
            ask(&[2]).err(),
            Some(Refusal::Request),
            "{whom} refuses a field head of one option"
        );
    }

    let provider = decision_2();
    let prepared = provider
        .prepare(
            json!({
                "model": provider.identity(),
                "state": {"goal": "Open the search results"},
                "questions": walk_questions(&[2, 7])
            })
            .to_string()
            .into_bytes(),
        )
        .expect("the walk's questions translate");
    let sent: Value = serde_json::from_slice(&prepared.body).expect("sent json");
    let mut heads: Vec<&String> = sent["questions"]
        .as_object()
        .expect("heads")
        .keys()
        .collect();
    heads.sort();
    assert_eq!(heads, ["action", "instructed", "type_target", "walled"]);
    assert_eq!(
        sent["questions"]["type_target"]["criteria"],
        json!({"mark:2": "A field of this screen.", "mark:7": "A field of this screen."})
    );
    assert_eq!(
        sent["questions"]["action"]["criteria"]["type_text"],
        "Choose type_text."
    );
    assert_eq!(
        sent["questions"]["walled"]["criteria"],
        json!({"true_description": "Yes, it is.", "false_description": "No, it is not."})
    );
}

#[test]
fn gemini_rejects_invalid_mime_or_resolution_or_oversized_attachments() {
    let provider = decision_2();
    let prepare = |attachments: Value| {
        provider.prepare(request_of(
            &provider,
            json!("Is it ready?"),
            Some(attachments),
        ))
    };
    assert!(prepare(json!([png()])).is_ok(), "a well-formed image goes");
    for resolution in ["low", "medium", "high", "ultra_high"] {
        let mut image = png();
        image["resolution"] = json!(resolution);
        assert!(prepare(json!([image])).is_ok(), "{resolution}");
    }
    assert!(prepare(Value::Array(vec![png(); 16])).is_ok(), "sixteen go");

    let with = |change: &dyn Fn(&mut Value)| {
        let mut item = png();
        change(&mut item);
        json!([item])
    };
    let refused = [
        ("empty list", json!([])),
        ("not a list", json!({"type": "image"})),
        ("not an object", json!(["image.png"])),
        ("seventeen", Value::Array(vec![png(); 17])),
        (
            "octet stream",
            with(&|item| item["mime_type"] = json!("application/octet-stream")),
        ),
        (
            "type and mime disagree",
            with(&|item| item["mime_type"] = json!("audio/wav")),
        ),
        ("unknown kind", with(&|item| item["type"] = json!("text"))),
        (
            "no mime",
            with(&|item| {
                item.as_object_mut().unwrap().remove("mime_type");
            }),
        ),
        (
            "both data and uri",
            with(&|item| item["uri"] = json!("https://files.example.test/a.png")),
        ),
        (
            "neither data nor uri",
            with(&|item| {
                item.as_object_mut().unwrap().remove("data");
            }),
        ),
        ("empty data", with(&|item| item["data"] = json!(""))),
        ("data not a string", with(&|item| item["data"] = json!(42))),
        (
            "unknown resolution",
            with(&|item| item["resolution"] = json!("ultra")),
        ),
        (
            "unknown field",
            with(&|item| item["inline_data"] = json!({})),
        ),
        (
            "audio reads no resolution",
            json!([{"type": "audio", "mime_type": "audio/wav", "data": "UklGRg==", "resolution": "low"}]),
        ),
    ];
    for (why, attachments) in refused {
        assert_eq!(prepare(attachments).err(), Some(Refusal::Request), "{why}");
    }

    let mut huge = png();
    huge["data"] = json!("A".repeat(judgment_provider::MAX_RESPONSE_BYTES));
    assert_eq!(prepare(json!([huge])).err(), Some(Refusal::TooLarge));
}
