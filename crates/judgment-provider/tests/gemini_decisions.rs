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
