use super::*;
// `flatten_tool_result_content` moved to `providers::mod`, so the production
// module no longer re-exports `ToolResultContentBlock` through `super::*`.
use crate::types::ToolResultContentBlock;
use core_types::{PkceChallengeMethod, PkceCodePair};

const TEST_OAUTH_CLIENT_ID: &str = "test-client.apps.googleusercontent.com";
const TEST_OAUTH_CLIENT_SECRET: &str = "test-client-secret";

#[test]
fn oauth_config_uses_caller_owned_client() {
    let config = oauth_config_for_client(TEST_OAUTH_CLIENT_ID.to_string());
    assert_eq!(config.client_id, TEST_OAUTH_CLIENT_ID);
    assert_eq!(config.token_url, "https://oauth2.googleapis.com/token");
    assert_eq!(config.callback_port, Some(ANTIGRAVITY_CALLBACK_PORT));
    assert!(config.scopes.contains(&CLOUD_PLATFORM_SCOPE.to_string()));
    assert!(config.scopes.contains(&USERINFO_EMAIL_SCOPE.to_string()));
    assert!(config.scopes.contains(&USERINFO_PROFILE_SCOPE.to_string()));
    assert!(config.scopes.contains(&CCLOG_SCOPE.to_string()));
    assert!(config.scopes.contains(&EXPERIMENTS_SCOPE.to_string()));
}

/// A stand-in for the secret the release lane builds in: the tests never read
/// the real one, so they are the same green with it or without it.
const TEST_BUILT_IN_SECRET: &str = "test-built-in-secret";

#[test]
fn resolve_client_uses_builtin_antigravity_pair_when_the_build_has_one() {
    // No override (or blank) → Antigravity's built-in installed-app client
    // (id + the secret this build was given), so `/login google` runs
    // Antigravity's sign-in with no setup.
    let (id, secret) = resolve_client(None, None, Some(TEST_BUILT_IN_SECRET)).expect("built in");
    assert_eq!(id, ANTIGRAVITY_OAUTH_CLIENT_ID);
    assert_eq!(secret.as_deref(), Some(TEST_BUILT_IN_SECRET));
    let (id, secret) = resolve_client(
        Some("   ".to_string()),
        Some("   ".to_string()),
        Some(TEST_BUILT_IN_SECRET),
    )
    .expect("built in");
    assert_eq!(id, ANTIGRAVITY_OAUTH_CLIENT_ID);
    assert_eq!(secret.as_deref(), Some(TEST_BUILT_IN_SECRET));
}

#[test]
fn resolve_client_without_a_built_in_secret_or_override_is_unconfigured() {
    // A build made without the secret has no built-in client: the built-in id
    // is never sent alone, so the answer is an error naming the road, and the
    // callers (`oauth_config`, `exchange_code`, `refresh_tokens`) return it
    // before any request is built. A blank built-in value (the variable set
    // but empty at build time) is the same as none.
    for built_in in [None, Some(""), Some("  ")] {
        let error = resolve_client(None, None, built_in).expect_err("no client");
        let ApiError::Auth(message) = &error else {
            panic!("an unconfigured client is an auth error, got {error:?}");
        };
        assert!(message.contains(GEMINI_CODE_ASSIST_OAUTH_CLIENT_ID_ENV), "{message}");
        assert!(message.contains(GEMINI_CODE_ASSIST_OAUTH_CLIENT_SECRET_ENV), "{message}");
        assert!(message.contains("published"), "{message}");
        assert!(!message.contains(ANTIGRAVITY_OAUTH_CLIENT_ID), "{message}");
        // A secret override with no id override is no client either.
        assert!(resolve_client(None, Some(TEST_OAUTH_CLIENT_SECRET.to_string()), built_in).is_err());
    }
}

#[test]
fn resolve_client_override_pairs_own_id_never_with_builtin_secret() {
    for built_in in [Some(TEST_BUILT_IN_SECRET), None] {
        // A caller-owned id is trimmed and paired with its own trimmed secret.
        let (id, secret) = resolve_client(
            Some(format!(" {TEST_OAUTH_CLIENT_ID} ")),
            Some(format!(" {TEST_OAUTH_CLIENT_SECRET} ")),
            built_in,
        )
        .expect("override");
        assert_eq!(id, TEST_OAUTH_CLIENT_ID);
        assert_eq!(secret.as_deref(), Some(TEST_OAUTH_CLIENT_SECRET));
        // Overriding only the id yields a public PKCE client (no secret); the
        // built-in secret is never paired with a caller-owned id, and a build
        // without one still signs in this way.
        let (id, secret) =
            resolve_client(Some(TEST_OAUTH_CLIENT_ID.to_string()), None, built_in).expect("override");
        assert_eq!(id, TEST_OAUTH_CLIENT_ID);
        assert_eq!(secret, None);
    }
}

#[test]
fn authorize_url_uses_loopback_offline_pkce() {
    let pkce = PkceCodePair {
        verifier: "verifier".to_string(),
        challenge: "challenge".to_string(),
        challenge_method: PkceChallengeMethod::S256,
    };
    let config = oauth_config_for_client(TEST_OAUTH_CLIENT_ID.to_string());
    let url = authorize_url(&config, &redirect_uri(54545), "state value", &pkce);
    assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    assert!(url.contains("client_id=test-client.apps.googleusercontent.com"));
    assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A54545%2Foauth-callback"));
    assert!(url.contains("access_type=offline"));
    assert!(url.contains("prompt=consent"));
    assert!(url.contains("code_challenge=challenge"));
}

/// The Gemini (Antigravity) road opens its system instruction with the served
/// model's identity, never the manual's Claude Code line, and names neither
/// Claude Code nor Anthropic.
#[test]
fn a_gemini_system_instruction_never_opens_as_claude_code() {
    let request = MessageRequest {
        model: "gemini-4-argon".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hello")],
        // The runtime sends the identity line as a block of its own.
        system: Some(vec![
            SystemBlock::text(crate::providers::CLAUDE_CODE_IDENTITY_LINE),
            SystemBlock::text("You carry out software engineering tasks.\n\n# System\n - Work."),
        ]),
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let body = build_generate_content_request(&request, Some("proj-1"));
    let text = body["request"]["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .expect("systemInstruction text");
    let first_line = text.lines().next().unwrap_or_default();
    assert!(
        first_line.starts_with("You are gemini-4-argon, a large language model made by Google"),
        "{first_line}"
    );
    assert!(!text.contains("Claude Code") && !text.contains("Anthropic"), "{text}");
    assert!(text.contains("You carry out software engineering tasks."));
}

#[test]
fn builds_code_assist_generate_content_request() {
    let request = MessageRequest {
        model: "gemini-3-flash-preview".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hello")],
        system: Some(vec![SystemBlock::text("be concise")]),
        tools: Some(vec![ToolDefinition {
            name: "answer".to_string(),
            description: Some("structured answer".to_string()),
            input_schema: json!({"type":"object"}),
        }]),
        tool_choice: Some(ToolChoice::Auto),
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let body = build_generate_content_request(&request, Some("proj-1"));
    // Flash alias collapses to the bare wire id; effort None defaults the
    // thinkingLevel to the conservative "low".
    assert_eq!(body["model"], "gemini-3-flash");
    assert_eq!(
        body["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "low"
    );
    // Thought summaries are requested so the wait shows the model reasoning
    // instead of a blank screen (decoded into reasoning blocks).
    assert_eq!(
        body["request"]["generationConfig"]["thinkingConfig"]["includeThoughts"],
        true
    );
    // Antigravity body wrapper.
    assert_eq!(body["userAgent"], "antigravity");
    assert!(
        body["requestId"]
            .as_str()
            .is_some_and(|id| id.starts_with("zo-")),
        "requestId should be a zo-prefixed id"
    );
    assert_eq!(body["project"], "proj-1");
    assert_eq!(body["request"]["contents"][0]["role"], "user");
    // The Claude-authored system body is preserved, now under the shared
    // non-Anthropic identity override so a Gemini-served model does not
    // introduce itself as Claude (Gemini has no system role, so the override
    // rides in the leading systemInstruction text).
    let system_text = body["request"]["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .expect("systemInstruction text is a string");
    assert!(
        system_text.contains("be concise"),
        "system body preserved: {system_text}"
    );
    assert!(
        system_text.contains("gemini-3-flash-preview")
            && system_text.contains("Google")
            && system_text.contains("do not claim to be another assistant"),
        "Gemini identity override present: {system_text}"
    );
    // A model that is not Claude is not told it is another assistant.
    assert!(
        !system_text.contains("Claude") && !system_text.contains("Anthropic"),
        "another assistant named to Google: {system_text}"
    );
    assert_eq!(
        body["request"]["tools"][0]["functionDeclarations"][0]["name"],
        "answer"
    );
}

#[test]
fn refresh_backoff_marks_and_clears() {
    super::clear_refresh_failure();
    assert!(
        !super::refresh_in_backoff(),
        "clean state is not in backoff"
    );
    super::mark_refresh_failure();
    assert!(super::refresh_in_backoff(), "after a failure we back off");
    super::clear_refresh_failure();
    assert!(!super::refresh_in_backoff(), "a success clears the backoff");
}

#[test]
fn gemini_wire_reads_the_tier_from_the_catalog() {
    // Reads the override catalog too, so it takes the same lock the tests
    // that declare overrides hold — see `gemini_wire_never_invents_a_variant_for_an_unknown_id`.
    let _lock = crate::test_env_lock();
    // Flash publishes three rungs, so each effort keeps its own served id and
    // its own thinkingLevel.
    assert_eq!(
        gemini_wire(
            "gemini-3.5-flash",
            ReasoningRequest::Effort(EffortLevel::Medium)
        ),
        ("gemini-3.5-flash-low".to_string(), "medium")
    );
    assert_eq!(
        gemini_wire(
            "gemini-3.5-flash",
            ReasoningRequest::Effort(EffortLevel::Max)
        ),
        ("gemini-3-flash-agent".to_string(), "high")
    );
    assert_eq!(
        gemini_wire(
            "gemini-3.5-flash",
            ReasoningRequest::Effort(EffortLevel::Ultra)
        ),
        ("gemini-3-flash-agent".to_string(), "high")
    );
    // An alias resolves through the catalog before the wire lookup, and absent
    // effort takes the conservative low rung.
    assert_eq!(
        gemini_wire("gemini-flash", ReasoningRequest::Auto),
        ("gemini-3.6-flash-low".to_string(), "low")
    );
    // Pro publishes low|high only. A medium request resolves UP to the high
    // rung, and the level follows the id it landed on rather than naming a
    // tier that model does not expose.
    assert_eq!(
        gemini_wire("gemini-pro", ReasoningRequest::Effort(EffortLevel::Low)),
        ("gemini-3.1-pro-low".to_string(), "low")
    );
    assert_eq!(
        gemini_wire(
            "gemini-3.1-pro-preview",
            ReasoningRequest::Effort(EffortLevel::Medium)
        ),
        ("gemini-pro-agent".to_string(), "high")
    );
    assert_eq!(
        gemini_wire("gemini-pro", ReasoningRequest::Auto),
        ("gemini-3.1-pro-low".to_string(), "low")
    );
}

/// A window hands its panes the model catalog it published — the person's
/// settings-declared and discovered models — and a test run from such a pane
/// inherits it. Run the wire test above under one shaped like that (Flash
/// declared with no high rung): it must still read the shipped catalog.
#[test]
fn a_catalog_the_window_published_does_not_reach_the_wire_test() {
    let _lock = crate::test_env_lock();
    let published = r#"{"models":[{"ids":["gemini-3.5-flash"],"provider":"google","context_window":1048576,"wire":{"low":"gemini-3.5-flash-extra-low","medium":"gemini-3.5-flash-low"}}]}"#;
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "providers::gemini_code_assist::tests::gemini_wire_reads_the_tier_from_the_catalog",
            "--exact",
        ])
        .env(crate::MODEL_CONTEXT_WINDOWS_ENV, published)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "a catalog the window published reached the wire test:\n{stdout}"
    );
}

/// The rule that replaced the version-collapsing heuristic: an id the catalog
/// does not carry is sent unchanged.
///
/// The old code derived a wire id from the id's *shape*, so every
/// `gemini-<n>.<m>-flash` — including versions that do not exist — became
/// `gemini-3-flash`. Picking a newer Flash silently served an older model and
/// nothing in the request said so. Passing an unknown id through means Google
/// answers with a 404 naming it, which is a diagnosable failure instead of a
/// silent substitution.
#[test]
fn gemini_wire_never_invents_a_variant_for_an_unknown_id() {
    // The override catalog is process-global (an environment variable), and
    // the sibling test below declares served ids for `gemini-3.7-flash` in it.
    // Without the lock this test could read that declaration mid-flight and
    // see `gemini-3.7-flash-high` for an id it calls unknown (observed
    // 2026-09-03). Holding the lock makes "unknown" mean unknown here, and an
    // id no registry serves keeps it unknown everywhere.
    let _lock = crate::test_env_lock();
    for model in [
        "gemini-42.0-flash",
        "gemini-12.4-flash-preview",
        "gemini-3-pro",
        "gemini-omni-flash",
        "gemini-3.6-flash-image",
        "gemini-3.6-pro-preview-image",
    ] {
        assert_eq!(
            gemini_wire(model, ReasoningRequest::Effort(EffortLevel::High)),
            (model.to_string(), "high"),
            "{model}"
        );
    }
}

/// The payoff: a model zo has never heard of becomes usable by declaring its
/// served ids, with no code change. This is the same override catalog the
/// settings bridge publishes, so what is exercised here is the path a user
/// takes when Google ships the next Flash.
#[test]
fn a_declared_model_gets_its_served_ids_without_a_code_change() {
    let _lock = crate::test_env_lock();
    let _env = EnvVarGuard::set(
        crate::providers::MODEL_CONTEXT_WINDOWS_ENV,
        Some(
            r#"{"models":[{"provider":"google","ids":["gemini-3.7-flash"],"wire":{"low":"gemini-3.7-flash-low","medium":"gemini-3.7-flash-medium","high":"gemini-3.7-flash-high"}}]}"#,
        ),
    );

    assert_eq!(
        gemini_wire("gemini-3.7-flash", ReasoningRequest::Auto),
        ("gemini-3.7-flash-low".to_string(), "low")
    );
    assert_eq!(
        gemini_wire(
            "gemini-3.7-flash",
            ReasoningRequest::Effort(EffortLevel::Medium)
        ),
        ("gemini-3.7-flash-medium".to_string(), "medium")
    );
    assert_eq!(
        gemini_wire(
            "gemini-3.7-flash",
            ReasoningRequest::Effort(EffortLevel::Max)
        ),
        ("gemini-3.7-flash-high".to_string(), "high")
    );
}

/// A declared model may publish a single served id, and an override wins over
/// the built-in catalog for an id both carry.
#[test]
fn a_declared_wire_id_may_be_flat_and_overrides_the_builtin() {
    let _lock = crate::test_env_lock();
    let _env = EnvVarGuard::set(
        crate::providers::MODEL_CONTEXT_WINDOWS_ENV,
        Some(
            r#"{"models":[{"provider":"google","ids":["gemini-3.6-flash"],"wire":"gemini-3.6-flash-tiered"}]}"#,
        ),
    );

    for reasoning in [
        ReasoningRequest::Auto,
        ReasoningRequest::Effort(EffortLevel::Medium),
        ReasoningRequest::Effort(EffortLevel::Max),
    ] {
        assert_eq!(
            gemini_wire("gemini-3.6-flash", reasoning).0,
            "gemini-3.6-flash-tiered",
            "{reasoning:?}"
        );
    }
}

#[test]
fn not_found_context_does_not_claim_the_model_is_definitively_unavailable() {
    let error = request_not_found_context(
        ApiError::Api {
            status: reqwest::StatusCode::NOT_FOUND,
            error_type: Some("NOT_FOUND".to_string()),
            message: Some("Requested entity was not found.".to_string()),
            body: r#"{"error":{"status":"NOT_FOUND","message":"Requested entity was not found."}}"#
                .to_string(),
            retryable: false,
            retry_after: None,
        },
        "gemini-3.6-flash",
    );

    let ApiError::Api {
        message,
        body,
        retryable,
        ..
    } = error
    else {
        panic!("expected API error");
    };
    let message = message.unwrap();
    assert!(message.contains("HTTP 404 while requesting model `gemini-3.6-flash`"));
    assert!(message.contains("does not prove that the model ID is unavailable"));
    assert!(message.contains("project, endpoint, and API version"));
    assert!(!message.contains("does not currently expose model"));
    assert!(body.contains("Requested entity was not found"));
    assert!(!retryable);
}

/// The legacy `thinkingBudget` path folds into the same three rungs the
/// catalog publishes, so a budget selects a served id like any other effort.
#[test]
fn gemini_wire_flash_budget_uses_existing_effort_buckets() {
    // Reads the override catalog too, so it takes the same lock the tests
    // that declare overrides hold — see `gemini_wire_never_invents_a_variant_for_an_unknown_id`.
    let _lock = crate::test_env_lock();
    assert_eq!(
        gemini_wire("gemini-flash", ReasoningRequest::BudgetTokens(16_000)),
        ("gemini-3.6-flash-high".to_string(), "high")
    );
    assert_eq!(
        gemini_wire("gemini-flash", ReasoningRequest::BudgetTokens(6_000)),
        ("gemini-3.6-flash-medium".to_string(), "medium")
    );
    assert_eq!(
        gemini_wire("gemini-flash", ReasoningRequest::BudgetTokens(1_000)),
        ("gemini-3.6-flash-low".to_string(), "low")
    );
}

/// What the Antigravity request body names in `"model"` for `model` at `effort`.
fn antigravity_model(model: &str, effort: EffortLevel) -> String {
    let request = MessageRequest {
        model: model.to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hello")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: Some(effort),
        effort_band_ceiling: None,
    };
    build_generate_content_request(&request, None)["model"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// The login road is the one the registry's tier ids are for, and it keeps
/// sending them in the request body whatever the Google API key road names
/// (t-72047): Pro publishes `low` and `high` only, so a medium pick goes out
/// under the high id; a Flash release has one id per rung.
#[test]
fn the_antigravity_body_keeps_the_registrys_tier_id_at_every_effort() {
    use EffortLevel::{High, Low, Max, Medium, Ultra, Xhigh};
    let _lock = crate::test_env_lock();
    for model in ["gemini-3.1-pro-preview", "gemini-3.1-pro-preview-customtools", "gemini-3-pro-preview"] {
        assert_eq!(antigravity_model(model, Low), "gemini-3.1-pro-low", "{model}");
        for effort in [Medium, High, Xhigh, Max, Ultra] {
            assert_eq!(antigravity_model(model, effort), "gemini-pro-agent", "{model} at {effort:?}");
        }
    }
    for (effort, rung) in [(Low, "low"), (Medium, "medium"), (High, "high"), (Xhigh, "high"), (Max, "high"), (Ultra, "high")] {
        assert_eq!(
            antigravity_model("gemini-3.6-flash", effort),
            format!("gemini-3.6-flash-{rung}"),
            "gemini-3.6-flash at {effort:?}"
        );
    }
    for (effort, id) in [(Low, "gemini-3.5-flash-extra-low"), (Medium, "gemini-3.5-flash-low"), (High, "gemini-3-flash-agent")] {
        assert_eq!(antigravity_model("gemini-3.5-flash", effort), id, "gemini-3.5-flash at {effort:?}");
    }
    for effort in [Low, Medium, High] {
        assert_eq!(antigravity_model("gemini-3-flash-preview", effort), "gemini-3-flash");
        assert_eq!(antigravity_model("gemini-3.1-flash-lite", effort), "gemini-3.1-flash-lite");
    }
}

/// A row published with its wire marked as the registry's is the login road's
/// own: it resolves there exactly as one that names no road does (t-72047).
#[test]
fn a_published_row_marked_as_the_registrys_still_resolves_on_the_login_road() {
    let _lock = crate::test_env_lock();
    let _env = EnvVarGuard::set(
        crate::providers::MODEL_CONTEXT_WINDOWS_ENV,
        Some(
            r#"{"models":[{"provider":"google","ids":["gemini-3.7-flash"],"wire":{"low":"gemini-3.7-flash-low","medium":"gemini-3.7-flash-medium","high":"gemini-3.7-flash-high"},"wire_route":"antigravity"}]}"#,
        ),
    );
    assert_eq!(
        gemini_wire("gemini-3.7-flash", ReasoningRequest::Auto),
        ("gemini-3.7-flash-low".to_string(), "low")
    );
    assert_eq!(
        gemini_wire("gemini-3.7-flash", ReasoningRequest::Effort(EffortLevel::Medium)),
        ("gemini-3.7-flash-medium".to_string(), "medium")
    );
    assert_eq!(
        gemini_wire("gemini-3.7-flash", ReasoningRequest::Effort(EffortLevel::Max)),
        ("gemini-3.7-flash-high".to_string(), "high")
    );
}

#[test]
fn client_metadata_spoofs_antigravity_ide() {
    let metadata = client_metadata(Some("proj-7"));
    assert_eq!(metadata["ideType"], "ANTIGRAVITY");
    assert_eq!(metadata["pluginType"], "GEMINI");
    assert_eq!(metadata["duetProject"], "proj-7");
    // The header form carries no project.
    assert!(client_metadata(None).get("duetProject").is_none());
    // platform must be a valid ClientMetadata.Platform proto enum, never a
    // free label like "MACOS" (which 400s INVALID_ARGUMENT).
    assert_eq!(metadata["platform"], client_platform());
    assert!(
        [
            "DARWIN_ARM64",
            "DARWIN_AMD64",
            "LINUX_ARM64",
            "LINUX_AMD64",
            "WINDOWS_AMD64",
            "PLATFORM_UNSPECIFIED",
        ]
        .contains(&client_platform())
    );
    assert_ne!(client_platform(), "MACOS");
}

#[test]
fn the_client_version_never_drops_below_the_floor_and_follows_a_newer_cli() {
    assert_eq!(newest_version(None, "1.4.12"), "1.4.12");
    assert_eq!(newest_version(Some("1.3.9".into()), "1.4.12"), "1.4.12");
    assert_eq!(newest_version(Some("1.10.0".into()), "1.4.12"), "1.10.0");
    assert_eq!(newest_version(Some("2.0".into()), "1.4.12"), "2.0");
    assert_eq!(cli_short_version("1.4.12\n").as_deref(), Some("1.4.12"));
    assert_eq!(
        cli_short_version("agy version v1.5.0 (darwin/arm64)").as_deref(),
        Some("1.5.0")
    );
    assert_eq!(cli_short_version("1.5.0-beta"), None);
    assert_eq!(cli_short_version(""), None);
}

#[test]
fn the_default_backend_is_the_one_the_antigravity_clients_call() {
    let _lock = crate::test_env_lock();
    let _endpoint = EnvVarGuard::set(CODE_ASSIST_ENDPOINT_ENV, None);
    let _version = EnvVarGuard::set(CODE_ASSIST_API_VERSION_ENV, None);
    assert_eq!(
        method_url("generateContent"),
        "https://daily-cloudcode-pa.googleapis.com/v1internal:generateContent"
    );
}

#[test]
fn antigravity_user_agent_is_overridable() {
    let _lock = crate::test_env_lock();
    let _clear = EnvVarGuard::set(ANTIGRAVITY_VERSION_ENV, None);
    assert!(antigravity_user_agent().starts_with("antigravity/cli/"));
    assert!(antigravity_user_agent().ends_with(" darwin/arm64"));

    let _override = EnvVarGuard::set(ANTIGRAVITY_VERSION_ENV, Some(" 1.9.0 "));
    assert_eq!(antigravity_user_agent(), "antigravity/cli/1.9.0 darwin/arm64");
}

#[test]
fn parallel_tool_results_collapse_into_one_user_turn() {
    // Regression: a parallel tool call emits N functionCalls in one model
    // turn, but Zo persists each result as its own message, so the naive
    // 1:1 mapping produced N separate single-functionResponse user contents.
    // Gemini rejects that with "the number of function response parts is
    // equal to the number of function call parts". The two adjacent results
    // must collapse into a single user content carrying both responses.
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage::user_text("read both files"),
            InputMessage {
                role: "assistant".to_string(),
                content: vec![
                    InputContentBlock::ToolUse {
                        id: "call_a".to_string(),
                        name: "read_file".to_string(),
                        input: json!({ "path": "a.rs" }),
                                            cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "call_b".to_string(),
                        name: "read_file".to_string(),
                        input: json!({ "path": "b.rs" }),
                                            cache_control: None,
                    },
                ],
                thought_signature: None,
                reasoning_replay: None,
            },
            InputMessage::user_tool_result("call_a", "contents of a", false),
            InputMessage::user_tool_result("call_b", "contents of b", false),
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let body = build_generate_content_request(&request, None);
    let contents = body["request"]["contents"].as_array().unwrap();
    // user question, model(2 functionCalls), user(2 functionResponses)
    assert_eq!(contents.len(), 3, "the two tool results must merge");

    let model_turn = &contents[1];
    assert_eq!(model_turn["role"], "model");
    let calls = model_turn["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part.get("functionCall").is_some())
        .count();

    let response_turn = &contents[2];
    assert_eq!(response_turn["role"], "user");
    let responses = response_turn["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part.get("functionResponse").is_some())
        .count();

    assert_eq!(calls, 2, "model turn keeps both calls");
    assert_eq!(
        responses, calls,
        "function response parts must equal function call parts"
    );
}

#[test]
fn tool_ledger_parts_preserve_function_call_and_response_payloads() {
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage {
                role: "assistant".to_string(),
                content: vec![InputContentBlock::ToolUse {
                    id: "call_a".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "a.rs" }),
                                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            },
            InputMessage::user_tool_result("call_a", "contents of a", true),
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let body = build_generate_content_request(&request, None);
    let contents = body["request"]["contents"].as_array().unwrap();
    assert_eq!(
        contents[0]["parts"][0]["functionCall"]["id"],
        json!("call_a")
    );
    assert_eq!(
        contents[0]["parts"][0]["functionCall"]["name"],
        json!("read_file")
    );
    assert_eq!(
        contents[0]["parts"][0]["functionCall"]["args"],
        json!({ "path": "a.rs" })
    );
    // Gemini matches a functionResponse to its functionCall by `name` (the
    // declared function name) and `id` (the call id) — mirroring the official
    // Gemini CLI's `{ id: callId, name: toolName, response }` shape. The name
    // is resolved from the matching functionCall, NOT the opaque tool_use_id.
    assert_eq!(
        contents[1]["parts"][0]["functionResponse"]["name"],
        json!("read_file")
    );
    assert_eq!(
        contents[1]["parts"][0]["functionResponse"]["id"],
        json!("call_a")
    );
    assert_eq!(
        contents[1]["parts"][0]["functionResponse"]["response"]["content"],
        json!("contents of a")
    );
    assert_eq!(
        contents[1]["parts"][0]["functionResponse"]["response"]["is_error"],
        json!(true)
    );
}

#[test]
fn function_response_name_resolves_from_matching_function_call() {
    // Regression for the Gemini-only runaway loop: a tool result must carry the
    // matching functionCall's declared name (here `read_file`), not the opaque
    // tool_use_id. Gemini pairs response→call by name+id; a name mismatch makes
    // the model believe the result never arrived and re-issue the tool forever
    // until the sub-agent hits its iteration cap.
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage::user_text("read a.rs"),
            InputMessage {
                role: "assistant".to_string(),
                content: vec![InputContentBlock::ToolUse {
                    id: "call_xyz".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "a.rs" }),
                                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            },
            InputMessage::user_tool_result("call_xyz", "contents of a", false),
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let body = build_generate_content_request(&request, None);
    let contents = body["request"]["contents"].as_array().unwrap();
    let response = &contents[2]["parts"][0]["functionResponse"];
    assert_eq!(response["name"], json!("read_file"));
    assert_eq!(response["id"], json!("call_xyz"));
    assert_eq!(response["response"]["content"], json!("contents of a"));
}

/// Gemini mints `functionCall.id` itself and does not keep it unique across a
/// conversation: on 2026-09-11 it issued `call_18194` to a `bash` call and, 36
/// turns later, to a `read_file` call. Replaying both made every following
/// request a bare `400 INVALID_ARGUMENT` (the 09-06 session died the same way on
/// `call_1147386`). The wire must carry unique ids — a repeat and the result
/// that answers it renamed together — with each response named after its own
/// call, while the first call keeps the provider's id.
#[test]
fn a_tool_call_id_gemini_reused_later_is_made_unique_on_the_wire() {
    let tool_use = |id: &str, name: &str, input: Value| InputContentBlock::ToolUse {
        id: id.to_string(),
        name: name.to_string(),
        input,
        cache_control: None,
    };
    let assistant = |content: Vec<InputContentBlock>| InputMessage {
        role: "assistant".to_string(),
        content,
        thought_signature: None,
        reasoning_replay: None,
    };
    let request = MessageRequest {
        model: "gemini-3.8-flash".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage::user_text("go"),
            assistant(vec![tool_use("call_18194", "bash", json!({ "command": "ls" }))]),
            InputMessage::user_tool_result("call_18194", "listing", false),
            assistant(vec![
                tool_use("call_18186", "read_file", json!({ "path": "a" })),
                tool_use("call_18194", "read_file", json!({ "path": "b" })),
            ]),
            InputMessage::user_tool_result("call_18186", "a body", false),
            InputMessage::user_tool_result("call_18194", "b body", false),
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let body = build_generate_content_request(&request, None);
    let parts: Vec<&Value> = body["request"]["contents"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|content| content["parts"].as_array().unwrap().iter())
        .collect();
    let pair = |value: &Value| {
        (
            value["id"].as_str().unwrap().to_string(),
            value["name"].as_str().unwrap().to_string(),
        )
    };
    let calls: Vec<(String, String)> = parts
        .iter()
        .filter_map(|part| part.get("functionCall"))
        .map(pair)
        .collect();
    let responses: Vec<(String, String)> = parts
        .iter()
        .filter_map(|part| part.get("functionResponse"))
        .map(pair)
        .collect();
    let unique: std::collections::HashSet<&str> = calls.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(unique.len(), calls.len(), "a functionCall id repeats on the wire: {calls:?}");
    assert_eq!(calls[0], ("call_18194".to_string(), "bash".to_string()));
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0], ("call_18194".to_string(), "bash".to_string()));
    let repeat = calls[2].clone();
    assert_ne!(repeat.0, "call_18194", "the repeat kept the provider's colliding id");
    assert_eq!(repeat.1, "read_file");
    assert_eq!(responses[2], repeat, "the repeat's result was not renamed with its call");
    for (id, name) in &responses {
        assert!(
            calls.iter().any(|(call_id, call_name)| call_id == id && call_name == name),
            "response {id}/{name} answers no call on the wire: {calls:?}"
        );
    }
}

/// One response carrying the same id twice: the results that follow answer
/// that response's calls in call order — the first result the first call, the
/// second the renamed repeat — never both the repeat, which left the first
/// call unanswered and the request still invalid.
#[test]
fn a_same_turn_duplicate_id_answers_each_call_with_its_own_result() {
    let tool_use = |path: &str| InputContentBlock::ToolUse {
        id: "call_7".to_string(),
        name: "read_file".to_string(),
        input: json!({ "path": path }),
        cache_control: None,
    };
    let request = MessageRequest {
        model: "gemini-3.8-flash".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage::user_text("read both"),
            InputMessage {
                role: "assistant".to_string(),
                content: vec![tool_use("a"), tool_use("c")],
                thought_signature: None,
                reasoning_replay: None,
            },
            InputMessage::user_tool_result("call_7", "a body", false),
            InputMessage::user_tool_result("call_7", "c body", false),
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let body = build_generate_content_request(&request, None);
    let parts: Vec<&Value> = body["request"]["contents"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|content| content["parts"].as_array().unwrap().iter())
        .collect();
    let call_ids: Vec<&str> = parts
        .iter()
        .filter_map(|part| part["functionCall"]["id"].as_str())
        .collect();
    let responses: Vec<(&str, &str)> = parts
        .iter()
        .filter_map(|part| part.get("functionResponse"))
        .map(|response| {
            (
                response["id"].as_str().unwrap(),
                response["response"]["content"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(call_ids.len(), 2);
    assert_ne!(call_ids[0], call_ids[1], "a functionCall id repeats on the wire");
    assert_eq!(
        responses,
        vec![(call_ids[0], "a body"), (call_ids[1], "c body")],
        "each call must be answered by its own result, in call order"
    );
}

#[test]
fn parallel_function_responses_match_each_call_name_by_id() {
    // Two parallel calls of *different* functions: each response must resolve
    // its own function name through its own id, never collapse to one name.
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage {
                role: "assistant".to_string(),
                content: vec![
                    InputContentBlock::ToolUse {
                        id: "call_a".to_string(),
                        name: "read_file".to_string(),
                        input: json!({ "path": "a.rs" }),
                                            cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "call_b".to_string(),
                        name: "grep_search".to_string(),
                        input: json!({ "pattern": "TODO" }),
                                            cache_control: None,
                    },
                ],
                thought_signature: None,
                reasoning_replay: None,
            },
            // Results arrive in the opposite order to prove the match is by id,
            // not positional.
            InputMessage::user_tool_result("call_b", "two matches", false),
            InputMessage::user_tool_result("call_a", "file body", false),
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let body = build_generate_content_request(&request, None);
    let contents = body["request"]["contents"].as_array().unwrap();
    let response_parts = contents[1]["parts"].as_array().unwrap();
    assert_eq!(response_parts[0]["functionResponse"]["id"], json!("call_b"));
    assert_eq!(
        response_parts[0]["functionResponse"]["name"],
        json!("grep_search")
    );
    assert_eq!(response_parts[1]["functionResponse"]["id"], json!("call_a"));
    assert_eq!(
        response_parts[1]["functionResponse"]["name"],
        json!("read_file")
    );
}

#[test]
fn function_response_falls_back_to_id_when_call_name_unknown() {
    // An orphan tool result with no preceding functionCall (e.g. a replayed or
    // truncated session) cannot resolve a name. Fall back to the id for both
    // fields rather than dropping the part, so the request stays well-formed.
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_tool_result(
            "orphan_call",
            "stranded output",
            false,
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

    let body = build_generate_content_request(&request, None);
    let contents = body["request"]["contents"].as_array().unwrap();
    let response = &contents[0]["parts"][0]["functionResponse"];
    assert_eq!(response["name"], json!("orphan_call"));
    assert_eq!(response["id"], json!("orphan_call"));
    assert_eq!(response["response"]["content"], json!("stranded output"));
}

#[test]
// One line over the threshold from the added `reasoning_replay: None` field
// literal (api-wide addition, unrelated to this test's own logic).
#[allow(clippy::too_many_lines)]
fn mixed_text_parallel_tool_parts_keep_order_payloads_and_signature_slots() {
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage {
                role: "assistant".to_string(),
                content: vec![
                    InputContentBlock::Text {
                        text: "I'll inspect both.".to_string(),
                        cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "call_a".to_string(),
                        name: "read_file".to_string(),
                        input: json!({ "path": "a.rs" }),
                                            cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "call_b".to_string(),
                        name: "grep_search".to_string(),
                        input: json!({ "pattern": "TODO" }),
                                            cache_control: None,
                    },
                ],
                thought_signature: Some(r#"[null,"SIG_B"]"#.to_string()),
                reasoning_replay: None,
            },
            InputMessage::user_tool_result("call_a", "contents of a", false),
            InputMessage {
                role: "user".to_string(),
                content: vec![InputContentBlock::ToolResult {
                    tool_use_id: "call_b".to_string(),
                    content: vec![
                        ToolResultContentBlock::Json {
                            value: json!({ "matches": 2 }),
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
                }],
                thought_signature: None,
                reasoning_replay: None,
            },
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    let body = build_generate_content_request(&request, None);
    let contents = body["request"]["contents"].as_array().unwrap();
    assert_eq!(
        contents.len(),
        2,
        "adjacent tool results merge into one user turn"
    );

    let model_parts = contents[0]["parts"].as_array().unwrap();
    assert_eq!(model_parts[0]["text"], json!("I'll inspect both."));
    assert_eq!(model_parts[1]["functionCall"]["id"], json!("call_a"));
    assert_eq!(model_parts[1]["functionCall"]["name"], json!("read_file"));
    assert_eq!(
        model_parts[1]["functionCall"]["args"],
        json!({ "path": "a.rs" })
    );
    // `call_a` carried no real signature (stored as the leading `null` in the
    // `[null,"SIG_B"]` array), so the request-assembly backfill stamps Google's
    // skip sentinel rather than leaving it unsigned — an unsigned functionCall
    // would 400 the multi-turn request.
    assert_eq!(
        model_parts[1]["thoughtSignature"],
        json!("skip_thought_signature_validator")
    );
    assert_eq!(model_parts[2]["functionCall"]["id"], json!("call_b"));
    assert_eq!(model_parts[2]["functionCall"]["name"], json!("grep_search"));
    assert_eq!(
        model_parts[2]["functionCall"]["args"],
        json!({ "pattern": "TODO" })
    );
    // `call_b`'s genuine signature is preserved untouched — the backfill only
    // fills gaps, never overwrites a real signature.
    assert_eq!(model_parts[2]["thoughtSignature"], json!("SIG_B"));

    let response_parts = contents[1]["parts"].as_array().unwrap();
    assert_eq!(
        response_parts[0]["functionResponse"]["name"],
        json!("read_file")
    );
    assert_eq!(response_parts[0]["functionResponse"]["id"], json!("call_a"));
    assert_eq!(
        response_parts[0]["functionResponse"]["response"],
        json!({"content": "contents of a", "is_error": false})
    );
    assert_eq!(
        response_parts[1]["functionResponse"]["name"],
        json!("grep_search")
    );
    assert_eq!(response_parts[1]["functionResponse"]["id"], json!("call_b"));
    assert_eq!(
        response_parts[1]["functionResponse"]["response"],
        json!({"content": "{\"matches\":2}\n[image image/png]", "is_error": true})
    );
}

#[test]
fn captures_thought_signature_from_first_function_call() {
    // Gemini 3 attaches a `thoughtSignature` (sibling of `functionCall` at
    // the part level) to the first tool call. Normalize must surface it on
    // the message so the next request can echo it back — without it the
    // follow-up turn 400s ("functionCall ... is missing a thought_signature").
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("read it")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let payload = json!({
        "response": {
            "candidates": [{
                "content": { "parts": [{
                    "functionCall": { "name": "read_file", "args": { "path": "a.rs" } },
                    "thoughtSignature": "SIG_ABC123"
                }]}
            }]
        }
    });
    let response = normalize_generate_content_response(&request, &payload).unwrap();
    assert_eq!(response.thought_signature.as_deref(), Some("SIG_ABC123"));
}

#[test]
fn thought_parts_become_reasoning_not_answer_text() {
    // Gemini thought summaries (enabled by `includeThoughts`) arrive as text
    // parts flagged `"thought": true`. They must decode into a reasoning block,
    // never the answer, so the wait shows the model thinking and the final
    // answer is not polluted with its scratch work.
    let request = MessageRequest {
        model: "gemini-3.5-flash".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("solve it")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let payload = json!({
        "response": {
            "candidates": [{
                "content": { "parts": [
                    { "text": "Let me reason about this.", "thought": true },
                    { "text": "The answer is 42." }
                ]}
            }]
        }
    });
    let response = normalize_generate_content_response(&request, &payload).unwrap();
    assert_eq!(response.content.len(), 2, "one thought + one answer block");
    match &response.content[0] {
        OutputContentBlock::Thinking { thinking, .. } => {
            assert_eq!(thinking, "Let me reason about this.");
        }
        other => panic!("first block must be reasoning, got {other:?}"),
    }
    match &response.content[1] {
        OutputContentBlock::Text { text } => assert_eq!(text, "The answer is 42."),
        other => panic!("second block must be answer text, got {other:?}"),
    }
}

#[test]
fn late_thought_after_answer_does_not_reopen_reasoning_block() {
    // A thought part arriving AFTER the answer text has begun must be dropped,
    // not surface a live reasoning block after visible output. That tail-region
    // reasoning changes suppression/height calculations and can force relayouts
    // while the user is watching streamed prose (Gemini's contract is
    // thoughts-before-answer).
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());

    let _ = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "Thinking about it.", "thought": true }
        ]}}]}
    }));
    let _ = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "The answer is 42." }
        ]}}]}
    }));

    let late = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "(stray late thought)", "thought": true }
        ]}}]}
    }));

    assert!(
        !late.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index: GEMINI_THOUGHT_BLOCK_INDEX,
                ..
            })
        )),
        "late thought must not reopen the reasoning block: {late:?}"
    );
    assert!(
        !late.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                delta: ContentBlockDelta::ThinkingDelta { .. },
                ..
            })
        )),
        "late thought must not emit a reasoning delta after the answer started: {late:?}"
    );
}

#[test]
fn late_thought_after_tool_call_does_not_reopen_reasoning_block() {
    // Regression for the flicker path that survived the earlier guard: a
    // functionCall closes the answer text (`text_open = false`), so using
    // `text_open` as the "answer already started" guard allowed a later thought
    // part to surface live reasoning after visible output.
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());

    let _ = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "Thinking before answer.", "thought": true }
        ]}}]}
    }));
    let _ = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "I'll inspect it." }
        ]}}]}
    }));
    let tool = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [{
            "functionCall": {
                "name": "read_file",
                "args": { "path": "a.rs" }
            }
        }]}}]}
    }));
    assert!(
        tool.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                index: GEMINI_TEXT_BLOCK_INDEX
            })
        )),
        "tool call should close prose before the regression late-thought frame"
    );

    let late = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "(late thought after tool)", "thought": true }
        ]}}]}
    }));

    assert!(
        !late.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index: GEMINI_THOUGHT_BLOCK_INDEX,
                ..
            })
        )),
        "late thought after tool must not reopen the reasoning block: {late:?}"
    );
    assert!(
        !late.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                delta: ContentBlockDelta::ThinkingDelta { .. },
                ..
            })
        )),
        "late thought after tool must not emit a reasoning delta: {late:?}"
    );
}

fn fresh_text_block_index(events: &[StreamEvent]) -> u32 {
    events
        .iter()
        .find_map(|event| match event {
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index,
                content_block: OutputContentBlock::Text { .. },
            }) => Some(*index),
            _ => None,
        })
        .expect("text after a tool is preserved in a fresh text block")
}

fn assert_text_delta(events: &[StreamEvent], index: u32, expected: &str) {
    assert!(
        events.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                index: delta_index,
                delta: ContentBlockDelta::TextDelta { text },
            }) if *delta_index == index && text == expected
        )),
        "text must emit its delta on the fresh block: {events:?}"
    );
}

fn first_block_start_position(
    events: &[StreamEvent],
    is_expected: fn(&OutputContentBlock) -> bool,
) -> usize {
    events
        .iter()
        .position(|event| matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent { content_block, .. })
                if is_expected(content_block)
        ))
        .expect("expected content block start event")
}

#[test]
fn text_after_tool_call_uses_fresh_append_only_text_block() {
    // Streaming keeps rows append-only: do not rewrite the settled first prose
    // block, and do not drop model text that arrives after a tool.
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());

    let _ = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "I'll inspect it first." },
            {
                "functionCall": {
                    "name": "read_file",
                    "args": { "path": "a.rs" }
                }
            }
        ]}}]}
    }));

    let late_text = state.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "Continuing after the tool call is preserved." }
        ]}}]}
    }));
    let appended_text_index = fresh_text_block_index(&late_text);

    assert_ne!(appended_text_index, GEMINI_TEXT_BLOCK_INDEX);
    assert_text_delta(
        &late_text,
        appended_text_index,
        "Continuing after the tool call is preserved.",
    );
    assert!(
        state.finish().iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStop(ContentBlockStopEvent { index })
                if *index == appended_text_index
        )),
        "finish must close the fresh text block"
    );

    let mut same_frame = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let events = same_frame.ingest(&json!({
        "response": { "candidates": [{ "content": { "parts": [
            {
                "functionCall": {
                    "name": "read_file",
                    "args": { "path": "a.rs" }
                }
            },
            { "text": "Text after a tool in the same frame." }
        ]}}]}
    }));
    let tool_start = first_block_start_position(&events, |block| {
        matches!(block, OutputContentBlock::ToolUse { .. })
    });
    let text_start = first_block_start_position(&events, |block| {
        matches!(block, OutputContentBlock::Text { .. })
    });
    let same_frame_text_index = fresh_text_block_index(&events);

    assert!(tool_start < text_start);
    assert_ne!(same_frame_text_index, GEMINI_TEXT_BLOCK_INDEX);
    assert_text_delta(&events, same_frame_text_index, "Text after a tool in the same frame.");
}

fn first_tool_use_id(events: &[StreamEvent]) -> &str {
    events
        .iter()
        .find_map(|event| match event {
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                content_block: OutputContentBlock::ToolUse { id, .. },
                ..
            }) => Some(id.as_str()),
            _ => None,
        })
        .expect("tool use start event")
}

#[test]
fn streaming_idless_function_calls_get_unique_fallback_ids_across_streams() {
    let payload = json!({
        "response": {
            "candidates": [{
                "content": { "parts": [{
                    "functionCall": {
                        "name": "glob_search",
                        "args": { "pattern": "**/*.rs" }
                    }
                }]}
            }]
        }
    });
    let mut first = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let mut second = GeminiStreamState::new("gemini-3.5-flash".to_string());

    let first_id = first_tool_use_id(&first.ingest(&payload)).to_string();
    let second_id = first_tool_use_id(&second.ingest(&payload)).to_string();

    assert!(first_id.starts_with("gemini_tool_call_"));
    assert!(second_id.starts_with("gemini_tool_call_"));
    assert_ne!(
        first_id, second_id,
        "id-less Gemini functionCalls from separate streams must not overwrite prior TUI rows"
    );
}

#[test]
fn streaming_parallel_idless_function_calls_share_scope_but_keep_distinct_indices() {
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let payload = json!({
        "response": {
            "candidates": [{
                "content": { "parts": [
                    { "functionCall": { "name": "glob_search", "args": { "pattern": "**/*.rs" } } },
                    { "functionCall": { "name": "read_file", "args": { "path": "a.rs" } } }
                ]}
            }]
        }
    });

    let events = state.ingest(&payload);
    let ids = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                content_block: OutputContentBlock::ToolUse { id, .. },
                ..
            }) => Some(id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(ids.len(), 2);
    assert!(ids.iter().all(|id| id.starts_with("gemini_tool_call_")));
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn streaming_function_call_preserves_provider_id_when_present() {
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let payload = json!({
        "response": {
            "candidates": [{
                "content": { "parts": [{
                    "functionCall": {
                        "id": "gemini-provider-id",
                        "name": "read_file",
                        "args": { "path": "a.rs" }
                    }
                }]}
            }]
        }
    });

    assert_eq!(first_tool_use_id(&state.ingest(&payload)), "gemini-provider-id");
}

#[test]
fn streaming_function_call_prefills_args_without_duplicate_delta() {
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let payload = json!({
        "response": {
            "candidates": [{
                "content": { "parts": [{
                    "functionCall": {
                        "name": "read_file",
                        "args": { "path": "a.rs" }
                    }
                }]}
            }]
        }
    });

    let events = state.ingest(&payload);
    assert!(
        events.iter().all(|event| !matches!(
            event,
            StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                delta: ContentBlockDelta::InputJsonDelta { .. },
                ..
            })
        )),
        "Gemini complete args must not be emitted again as input_json_delta"
    );

    let tool_start = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                content_block: OutputContentBlock::ToolUse { name, input, .. },
                ..
            }) => Some((name, input)),
            _ => None,
        })
        .expect("tool start event");
    assert_eq!(tool_start.0, "read_file");
    assert_eq!(tool_start.1, &json!({ "path": "a.rs" }));
}

#[test]
fn streaming_function_call_closes_open_text_before_tool() {
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let payload = json!({
        "response": {
            "candidates": [{
                "content": { "parts": [
                    { "text": "I'll inspect it first." },
                    {
                        "functionCall": {
                            "name": "read_file",
                            "args": { "path": "a.rs" }
                        }
                    }
                ]}
            }]
        }
    });

    let events = state.ingest(&payload);
    let text_stop = events
        .iter()
        .position(|event| {
            matches!(
                event,
                StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                    index: GEMINI_TEXT_BLOCK_INDEX
                })
            )
        })
        .expect("text block should close before tool call");
    let tool_start = events
        .iter()
        .position(|event| {
            matches!(
                event,
                StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                    content_block: OutputContentBlock::ToolUse { .. },
                    ..
                })
            )
        })
        .expect("tool start event");
    assert!(
        text_stop < tool_start,
        "text must settle before tool row starts"
    );

    let finish_events = state.finish();
    assert!(
        finish_events.iter().all(|event| !matches!(
            event,
            StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                index: GEMINI_TEXT_BLOCK_INDEX
            })
        )),
        "finish must not emit a second empty text stop after a tool flushed prose"
    );
}

#[test]
fn streaming_answer_text_settles_open_thought_block() {
    // Gemini streams thought summaries ("thought": true) before the answer.
    // When the answer begins, the thought block must settle (ContentBlockStop)
    // so the TUI does not keep a `Reasoning { done: false }` above live prose —
    // which forces a full reasoning+answer re-layout on every token (flicker).
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let thought = json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "Let me reason about this.", "thought": true }
        ]}}]}
    });
    let _ = state.ingest(&thought);

    let answer = json!({
        "response": { "candidates": [{ "content": { "parts": [
            { "text": "Here is the answer." }
        ]}}]}
    });
    let events = state.ingest(&answer);

    let thought_stop = events
        .iter()
        .position(|event| {
            matches!(
                event,
                StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                    index: GEMINI_THOUGHT_BLOCK_INDEX
                })
            )
        })
        .expect("thought block must settle when the answer begins");
    let text_start = events
        .iter()
        .position(|event| {
            matches!(
                event,
                StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                    index: GEMINI_TEXT_BLOCK_INDEX,
                    ..
                })
            )
        })
        .expect("answer text block opens");
    assert!(
        thought_stop < text_start,
        "thought settles before the answer text opens"
    );
}

#[test]
fn echoes_thought_signature_back_on_first_function_call() {
    // Round-trip: a stored assistant turn carrying a Gemini signature must
    // re-attach it to its functionCall part on the next request.
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![
            InputMessage::user_text("read it"),
            InputMessage {
                role: "assistant".to_string(),
                content: vec![InputContentBlock::ToolUse {
                    id: "call_a".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "a.rs" }),
                                    cache_control: None,
                }],
                thought_signature: Some("SIG_ABC123".to_string()),
                reasoning_replay: None,
            },
            InputMessage::user_tool_result("call_a", "contents", false),
        ],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let body = build_generate_content_request(&request, None);
    let model_turn = &body["request"]["contents"][1];
    assert_eq!(model_turn["role"], "model");
    let call_part = model_turn["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part.get("functionCall").is_some())
        .expect("functionCall part present");
    assert_eq!(call_part["thoughtSignature"], "SIG_ABC123");
}

#[test]
fn captures_and_echoes_per_part_signatures_for_parallel_calls() {
    // Gemini 3 Flash signs the first one or two parts of a parallel call.
    // Capturing only the first dropped position 2's signature, so the
    // follow-up turn 400'd ("missing a thought_signature ... position 2").
    // Each part's own signature must round-trip back onto its own part.
    let request = MessageRequest {
        model: "gemini-3-flash".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("read both")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let payload = json!({
        "response": { "candidates": [{ "content": { "parts": [
            {
                "functionCall": { "name": "glob_search", "args": { "q": "**/*.md" } },
                "thoughtSignature": "SIG_ONE"
            },
            {
                "functionCall": { "name": "read_file", "args": { "path": "a.rs" } },
                "thoughtSignature": "SIG_TWO"
            }
        ]}}]}
    });
    let response = normalize_generate_content_response(&request, &payload).unwrap();

    // Round-trip the captured signature through a stored assistant turn back
    // into a follow-up request, mirroring how the conversation loop replays it.
    let follow_up = MessageRequest {
        messages: vec![
            InputMessage::user_text("read both"),
            InputMessage {
                role: "assistant".to_string(),
                content: vec![
                    InputContentBlock::ToolUse {
                        id: "call_a".to_string(),
                        name: "glob_search".to_string(),
                        input: json!({ "q": "**/*.md" }),
                                            cache_control: None,
                    },
                    InputContentBlock::ToolUse {
                        id: "call_b".to_string(),
                        name: "read_file".to_string(),
                        input: json!({ "path": "a.rs" }),
                                            cache_control: None,
                    },
                ],
                thought_signature: response.thought_signature.clone(),
                reasoning_replay: None,
            },
            InputMessage::user_tool_result("call_a", "x", false),
            InputMessage::user_tool_result("call_b", "y", false),
        ],
        ..request
    };
    let body = build_generate_content_request(&follow_up, None);
    let parts = body["request"]["contents"][1]["parts"].as_array().unwrap();
    let calls: Vec<&Value> = parts
        .iter()
        .filter(|part| part.get("functionCall").is_some())
        .collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["thoughtSignature"], "SIG_ONE");
    assert_eq!(
        calls[1]["thoughtSignature"], "SIG_TWO",
        "position 2 must keep its own signature, not be dropped"
    );
}

#[test]
fn parallel_signature_encoding_skips_unsigned_trailing_parts() {
    // When the model signs only the first of three parallel calls (its known
    // inconsistency), the unsigned parts get no field — never a wrong one.
    let encoded =
        encode_thought_signatures(&[Some("SIG".to_string()), None, None]).expect("encoded");
    let mut parts = vec![
        json!({ "functionCall": { "name": "a" } }),
        json!({ "functionCall": { "name": "b" } }),
        json!({ "functionCall": { "name": "c" } }),
    ];
    distribute_thought_signatures(&encoded, &mut parts);
    assert_eq!(parts[0]["thoughtSignature"], "SIG");
    assert!(parts[1].get("thoughtSignature").is_none());
    assert!(parts[2].get("thoughtSignature").is_none());

    // A lone signature stays a plain string (legacy single-call shape).
    assert_eq!(
        encode_thought_signatures(&[Some("SOLO".to_string())]).as_deref(),
        Some("SOLO")
    );
    assert_eq!(encode_thought_signatures(&[None, None]), None);
}

#[test]
fn parallel_signature_encoding_preserves_unsigned_gaps() {
    // Some Gemini parallel tool turns sign non-contiguous parts. The JSON array
    // encoding must preserve unsigned gaps so later signatures stay attached to
    // their original functionCall position.
    let encoded = encode_thought_signatures(&[
        Some("SIG_ONE".to_string()),
        None,
        Some("SIG_THREE".to_string()),
    ])
    .expect("encoded");
    let mut parts = vec![
        json!({ "functionCall": { "name": "a" } }),
        json!({ "functionCall": { "name": "b" } }),
        json!({ "functionCall": { "name": "c" } }),
    ];

    distribute_thought_signatures(&encoded, &mut parts);

    assert_eq!(parts[0]["thoughtSignature"], "SIG_ONE");
    assert!(parts[1].get("thoughtSignature").is_none());
    assert_eq!(parts[2]["thoughtSignature"], "SIG_THREE");
}

#[test]
fn foreign_model_tool_calls_get_skip_sentinel_not_400() {
    // A mid-conversation swap TO Gemini leaves earlier tool calls that some other
    // model emitted with no `thought_signature` at all. Sending them unsigned
    // 400s ("Function call is missing a thought_signature in functionCall
    // parts"); the request-assembly backfill must stamp Google's skip sentinel on
    // every such call so the turn is accepted.
    let request = MessageRequest {
        model: "gemini-3.1-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage {
            role: "assistant".to_string(),
            content: vec![
                InputContentBlock::ToolUse {
                    id: "call_a".to_string(),
                    name: "TodoWrite".to_string(),
                    input: json!({ "todos": [] }),
                                    cache_control: None,
                },
                InputContentBlock::ToolUse {
                    id: "call_b".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "b.rs" }),
                                    cache_control: None,
                },
            ],
            // No signature: the calls came from a non-Gemini model's turn.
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
    };

    let body = build_generate_content_request(&request, None);
    let parts = body["request"]["contents"][0]["parts"].as_array().unwrap();
    assert_eq!(
        parts[0]["thoughtSignature"],
        json!("skip_thought_signature_validator")
    );
    assert_eq!(
        parts[1]["thoughtSignature"],
        json!("skip_thought_signature_validator")
    );
}

#[test]
fn backfill_never_overwrites_a_real_signature() {
    // The gap-filler must be idempotent w.r.t. genuine signatures: a real one is
    // reasoning continuity Google cryptographically checks, so it stays verbatim
    // while only the unsigned sibling receives the sentinel.
    let mut parts = vec![
        json!({ "functionCall": { "name": "a" }, "thoughtSignature": "REAL" }),
        json!({ "functionCall": { "name": "b" } }),
        json!({ "text": "not a call" }),
    ];
    backfill_missing_thought_signatures(&mut parts);
    assert_eq!(parts[0]["thoughtSignature"], json!("REAL"));
    assert_eq!(
        parts[1]["thoughtSignature"],
        json!("skip_thought_signature_validator")
    );
    // Non-functionCall parts are never stamped.
    assert!(parts[2].get("thoughtSignature").is_none());
}

#[test]
fn backfill_missing_thought_signatures_is_idempotent() {
    // Two applications must equal one: a genuine signature is left alone (as
    // `backfill_never_overwrites_a_real_signature` already pins), and the
    // second pass over an already-stamped or already-signed part finds
    // nothing left to change — `missing` becomes false everywhere.
    let mut parts = vec![
        json!({ "functionCall": { "name": "a" }, "thoughtSignature": "REAL" }),
        json!({ "functionCall": { "name": "b" } }),
        json!({ "functionCall": { "name": "c" }, "thoughtSignature": "" }),
        json!({ "text": "not a call" }),
    ];
    backfill_missing_thought_signatures(&mut parts);
    let once = parts.clone();

    backfill_missing_thought_signatures(&mut parts);
    assert_eq!(
        parts, once,
        "applying the backfill a second time must equal applying it once"
    );
}

#[test]
fn nonstream_idless_function_calls_get_unique_fallback_ids_across_responses() {
    let request = MessageRequest {
        model: "gemini-3-flash".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("use tools")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let payload = json!({
        "response": { "candidates": [{ "content": { "parts": [{
            "functionCall": { "name": "glob_search", "args": { "pattern": "**/*.rs" } }
        }]}}]}
    });

    let first = normalize_generate_content_response(&request, &payload).unwrap();
    let second = normalize_generate_content_response(&request, &payload).unwrap();
    let first_id = match &first.content[0] {
        OutputContentBlock::ToolUse { id, .. } => id,
        other => panic!("expected tool use, got {other:?}"),
    };
    let second_id = match &second.content[0] {
        OutputContentBlock::ToolUse { id, .. } => id,
        other => panic!("expected tool use, got {other:?}"),
    };

    assert!(first_id.starts_with("gemini_tool_call_"));
    assert!(second_id.starts_with("gemini_tool_call_"));
    assert_ne!(
        first_id, second_id,
        "non-stream fallback ids must be unique across separate responses too"
    );
}

#[test]
fn nonstream_function_call_preserves_provider_id_when_present() {
    let request = MessageRequest {
        model: "gemini-3-flash".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("use tool")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let payload = json!({
        "response": { "candidates": [{ "content": { "parts": [{
            "functionCall": {
                "id": "provider-call-id",
                "name": "read_file",
                "args": { "path": "a.rs" }
            }
        }]}}]}
    });

    let response = normalize_generate_content_response(&request, &payload).unwrap();
    let id = match &response.content[0] {
        OutputContentBlock::ToolUse { id, .. } => id,
        other => panic!("expected tool use, got {other:?}"),
    };
    assert_eq!(id, "provider-call-id");
}

#[test]
fn normalizes_code_assist_response() {
    let request = MessageRequest {
        model: "gemini-3-flash-preview".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hello")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let payload = json!({
        "traceId": "trace-1",
        "response": {
            "modelVersion": "gemini-3-flash-preview",
            "usageMetadata": {
                "promptTokenCount": 3,
                "candidatesTokenCount": 5
            },
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": "hi" }] }
            }]
        }
    });
    let response = normalize_generate_content_response(&request, &payload).unwrap();
    assert_eq!(response.id, "trace-1");
    assert_eq!(response.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(response.usage.input_tokens, 3);
    assert_eq!(response.usage.output_tokens, 5);
    assert_eq!(
        response.content,
        vec![OutputContentBlock::Text { text: "hi".into() }]
    );
}

/// Gemini bills reasoning tokens in `thoughtsTokenCount` SEPARATELY from
/// `candidatesTokenCount`, and reports `promptTokenCount` INCLUDING the cached
/// subset `cachedContentTokenCount`. The usage mapping must fold thoughts into
/// output and split cache reads out of input (kept disjoint so `total_tokens`
/// doesn't double-count) — otherwise a thinking turn's cost/context is undercounted.
#[test]
fn usage_counts_thinking_tokens_as_output_and_splits_cached_prompt_tokens() {
    let request = MessageRequest {
        model: "gemini-3-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hello")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let payload = json!({
        "traceId": "trace-usage",
        "response": {
            "modelVersion": "gemini-3-pro-preview",
            "usageMetadata": {
                "promptTokenCount": 100,
                "cachedContentTokenCount": 30,
                "candidatesTokenCount": 50,
                "thoughtsTokenCount": 200,
                "totalTokenCount": 350
            },
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": "answer" }] }
            }]
        }
    });
    let usage = normalize_generate_content_response(&request, &payload)
        .unwrap()
        .usage;
    // Input excludes the cached subset; cache reads are surfaced separately.
    assert_eq!(usage.input_tokens, 70, "input = prompt(100) - cached(30)");
    assert_eq!(
        usage.cache_read_input_tokens, 30,
        "cached prompt tokens must be surfaced, not dropped"
    );
    assert_eq!(usage.cache_creation_input_tokens, 0);
    // Output folds the visible answer + the reasoning/thinking tokens.
    assert_eq!(
        usage.output_tokens, 250,
        "output = candidates(50) + thoughts(200)"
    );
    // Disjoint model: total must not double-count the cached subset.
    assert_eq!(usage.total_tokens(), 350);
}

#[test]
fn rewrites_multi_type_union_into_anyof() {
    // Regression: the Config tool's `value` carries a JSON Schema type union
    // (`["string", "boolean", "number"]`). Gemini's proto Schema rejects a
    // list-valued `type`; it must become an `anyOf` of single-type schemas.
    let schema = json!({
        "type": "object",
        "properties": {
            "setting": { "type": "string" },
            "value": { "type": ["string", "boolean", "number"] }
        },
        "required": ["setting"],
        "additionalProperties": false
    });

    let out = gemini_parameter_schema(&schema);

    assert_eq!(out["type"], "object");
    assert_eq!(out["properties"]["setting"]["type"], "string");
    let value = &out["properties"]["value"];
    assert!(value.get("type").is_none(), "union must not stay a list");
    assert_eq!(
        value["anyOf"],
        json!([{ "type": "string" }, { "type": "boolean" }, { "type": "number" }])
    );
    // Sibling keywords are preserved untouched.
    assert_eq!(out["required"], json!(["setting"]));
    assert_eq!(out["additionalProperties"], false);
}

#[test]
fn rewrites_nullable_union_into_nullable_flag() {
    let schema = json!({ "type": ["string", "null"] });
    let out = gemini_parameter_schema(&schema);
    assert_eq!(out["type"], "string");
    assert_eq!(out["nullable"], true);
    assert!(out.get("anyOf").is_none());
}

#[test]
fn rewrites_multi_type_union_with_null_into_nullable_anyof() {
    let schema = json!({ "type": ["string", "number", "null"] });
    let out = gemini_parameter_schema(&schema);
    assert!(out.get("type").is_none());
    assert_eq!(
        out["anyOf"],
        json!([{ "type": "string" }, { "type": "number" }])
    );
    assert_eq!(out["nullable"], true);
}

#[test]
fn recurses_through_nested_objects_and_arrays() {
    let schema = json!({
        "type": "object",
        "properties": {
            "rows": {
                "type": "array",
                "items": { "type": ["integer", "null"] }
            }
        }
    });
    let out = gemini_parameter_schema(&schema);
    let item = &out["properties"]["rows"]["items"];
    assert_eq!(item["type"], "integer");
    assert_eq!(item["nullable"], true);
}

#[test]
fn strips_json_schema_metadata_keywords() {
    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://example.invalid/tool.schema.json",
        "$defs": { "unused": { "type": "string" } },
        "$ref": "#/$defs/unused",
        "definitions": { "legacy": { "type": "number" } },
        "type": "object",
        "properties": {
            "payload": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "string"
            },
            "$schema": { "type": "string" }
        }
    });

    let out = gemini_parameter_schema(&schema);

    assert!(out.get("$schema").is_none());
    assert!(out.get("$id").is_none());
    assert!(out.get("$defs").is_none());
    assert!(out.get("$ref").is_none());
    assert!(out.get("definitions").is_none());
    assert!(out["properties"]["payload"].get("$schema").is_none());
    assert_eq!(out["properties"]["payload"]["type"], "string");
    // A property literally named "$schema" is an argument name, not a Schema
    // keyword; preserve it while sanitizing its schema value.
    assert_eq!(out["properties"]["$schema"]["type"], "string");
}

#[test]
fn leaves_plain_single_type_schemas_unchanged() {
    let schema = json!({
        "type": "object",
        "properties": {
            "message": { "type": "string", "description": "text" },
            "count": { "type": "integer", "minimum": 1 }
        },
        "required": ["message"]
    });
    assert_eq!(gemini_parameter_schema(&schema), schema);
}

#[test]
fn strips_gemini_unsupported_composition_and_constraint_keywords() {
    // Regression: live MCP tool schemas (playwright `browser_drop.data`,
    // chrome-devtools `list_console_messages.pageSize`) carry `propertyNames`,
    // `patternProperties`, `exclusiveMinimum`, and `not`, all of which Gemini's
    // proto Schema rejects with "Unknown name ... Cannot find field", 400ing the
    // whole tool declaration. They must be sanitized, not passed through.
    let schema = json!({
        "type": "object",
        "properties": {
            "data": {
                "type": "object",
                "propertyNames": { "type": "string" },
                "patternProperties": { "^x-": { "type": "string" } },
                "additionalProperties": { "type": "string" }
            },
            "pageSize": { "type": "integer", "exclusiveMinimum": 0 },
            "ratio": { "type": "number", "exclusiveMaximum": 1 },
            "flagged": { "not": { "const": "no" } }
        }
    });

    let out = gemini_parameter_schema(&schema);

    let data = &out["properties"]["data"];
    assert!(data.get("propertyNames").is_none());
    assert!(data.get("patternProperties").is_none());
    // `additionalProperties` has a Gemini field and is preserved.
    assert_eq!(data["additionalProperties"]["type"], "string");
    // Numeric exclusive bounds fold into the inclusive form so the constraint
    // survives rather than being silently dropped.
    let page = &out["properties"]["pageSize"];
    assert!(page.get("exclusiveMinimum").is_none());
    assert_eq!(page["minimum"], json!(0));
    let ratio = &out["properties"]["ratio"];
    assert!(ratio.get("exclusiveMaximum").is_none());
    assert_eq!(ratio["maximum"], json!(1));
    // `not` has no Gemini equivalent and is stripped, leaving the field usable.
    assert!(out["properties"]["flagged"].get("not").is_none());
}

#[test]
fn rewrites_string_const_into_single_value_enum() {
    // Regression: atlassian `createJiraIssue.description` uses an anyOf branch
    // with `{ "const": "doc" }`; Gemini has no `const`. A string literal becomes
    // a one-value string enum so the constraint is preserved.
    let schema = json!({
        "type": "object",
        "properties": {
            "kind": {
                "anyOf": [
                    { "type": "string" },
                    { "type": "object", "properties": { "type": { "const": "doc" } } }
                ]
            }
        }
    });

    let out = gemini_parameter_schema(&schema);
    let branch = &out["properties"]["kind"]["anyOf"][1]["properties"]["type"];
    assert!(branch.get("const").is_none());
    assert_eq!(branch["type"], "string");
    assert_eq!(branch["enum"], json!(["doc"]));
}

#[test]
fn rewrites_oneof_into_anyof_and_sanitizes_branches() {
    let schema = json!({
        "oneOf": [
            { "type": "string", "exclusiveMinimum": 0 },
            { "type": ["integer", "null"] }
        ]
    });
    let out = gemini_parameter_schema(&schema);
    assert!(out.get("oneOf").is_none());
    // Branch 0's exclusive bound was folded; branch 1's null union became
    // a nullable flag — proving branches are recursively sanitized.
    assert_eq!(out["anyOf"][0]["type"], "string");
    assert_eq!(out["anyOf"][1]["type"], "integer");
    assert_eq!(out["anyOf"][1]["nullable"], true);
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

// `ZO_STREAM_IDLE_TIMEOUT_MS` is process-wide and other modules' tests set it
// too, so these tests serialise on the crate's one env lock.
fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::test_env_lock()
}

fn streaming_request() -> MessageRequest {
    MessageRequest {
        model: "gemini-3-flash".to_string(),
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

async fn open_test_stream(
    client: &GeminiCodeAssistClient,
    url: &str,
    body: Vec<u8>,
) -> GeminiCodeAssistStream {
    let response = client
        .open_stream_response(url, body.clone(), "gemini-3-flash")
        .await
        .expect("open stream");
    GeminiCodeAssistStream::new(
        response,
        client.clone(),
        url.to_string(),
        body,
        "gemini-3-flash".to_string(),
    )
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_stalled_precommit_stream_restarts_and_recovers() {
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
            "data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"recovered\"}]},",
            "\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":1}}}\n\n"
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
    let client = GeminiCodeAssistClient::new("token").with_retry_policy(
        3,
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(50),
    );
    let body = serde_json::to_vec(&build_generate_content_request(&streaming_request(), None)).unwrap();
    let url = format!("http://{addr}/v1internal:streamGenerateContent?alt=sse");
    let mut stream = open_test_stream(&client, &url, body).await;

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

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_restart_budget_exhausted_surfaces_error() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut conn, _) = listener.accept().await.unwrap();
            server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut scratch = [0u8; 1024];
            let _ = conn.read(&mut scratch).await;
            conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
                .await
                .unwrap();
            conn.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        }
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = GeminiCodeAssistClient::new("token").with_retry_policy(
        1,
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(50),
    );
    let body = serde_json::to_vec(&build_generate_content_request(&streaming_request(), None)).unwrap();
    let url = format!("http://{addr}/v1internal:streamGenerateContent?alt=sse");
    let mut stream = open_test_stream(&client, &url, body).await;

    let error = stream.next_event().await.expect_err("budget exhausted");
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

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_committed_stream_propagates_instead_of_restarting() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut scratch = [0u8; 1024];
        let _ = conn.read(&mut scratch).await;
        conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        conn.write_all(b"data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}}\n\n")
            .await
            .unwrap();
        conn.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = GeminiCodeAssistClient::new("token").with_retry_policy(
        3,
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(50),
    );
    let body = serde_json::to_vec(&build_generate_content_request(&streaming_request(), None)).unwrap();
    let url = format!("http://{addr}/v1internal:streamGenerateContent?alt=sse");
    let mut stream = open_test_stream(&client, &url, body).await;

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
    let error = stream.next_event().await.expect_err("post-commit error");
    assert!(
        matches!(
            error,
            ApiError::StreamApi { error_type, .. }
                if error_type.as_deref() == Some("stream_idle_timeout")
        ),
        "post-commit idle must propagate"
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.abort();
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_restart_reopen_is_bounded_by_the_wallclock_budget() {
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

        // Reopen: accept the connection but never answer it. Without the
        // remaining-window timeout around the reopen this would park the
        // stream indefinitely (the shared client has no blanket timeout).
        let (mut second, _) = listener.accept().await.unwrap();
        let _ = second.read(&mut scratch).await;
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = GeminiCodeAssistClient::new("token").with_retry_policy(
        3,
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(50),
    );
    let body =
        serde_json::to_vec(&build_generate_content_request(&streaming_request(), None)).unwrap();
    let url = format!("http://{addr}/v1internal:streamGenerateContent?alt=sse");
    let mut stream = open_test_stream(&client, &url, body).await;
    // Shrink the restart window so the never-answered reopen fails out in
    // test time instead of the production 120s ceiling.
    let window = std::time::Duration::from_millis(500);
    stream.max_restart_wallclock = window;

    let started = std::time::Instant::now();
    let error = stream.next_event().await.expect_err("reopen must time out");
    let waited = started.elapsed();
    assert!(
        matches!(
            &error,
            ApiError::RetriesExhausted { attempts: 2, last_error }
                if matches!(last_error.as_ref(), ApiError::StreamApi { error_type, .. }
                    if error_type.as_deref() == Some("stream_restart_timeout"))
        ),
        "expected exhausted wrapper around stream_restart_timeout, got: {error:?}"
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
async fn gemini_restart_fires_the_retry_notice_sink() {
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
            "data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"recovered\"}]},",
            "\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":1}}}\n\n"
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
    let client = GeminiCodeAssistClient::new("token").with_retry_policy(
        3,
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(50),
    );
    let body =
        serde_json::to_vec(&build_generate_content_request(&streaming_request(), None)).unwrap();
    let url = format!("http://{addr}/v1internal:streamGenerateContent?alt=sse");
    let notices = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = notices.clone();
    let mut stream = open_test_stream(&client, &url, body)
        .await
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

/// A Gemini `functionCall` is surfaced as a single `ContentBlockStart` carrying
/// the COMPLETE arguments (no streamed `InputJsonDelta`, unlike the other
/// backends), so the shared commit boundary never commits it. Without the
/// Gemini-specific rule a retryable fault after the tool call would `restart()`
/// and re-emit it, duplicating a side-effecting tool execution. A surfaced
/// tool-call start must commit (disarm restart); replay-safe framing/reasoning
/// and empty placeholders must not.
#[test]
fn a_surfaced_gemini_tool_call_commits_the_stream_so_a_fault_cannot_duplicate_it() {
    let tool_start = StreamEvent::ContentBlockStart(ContentBlockStartEvent {
        index: 0,
        content_block: OutputContentBlock::ToolUse {
            id: "call_1".to_string(),
            name: "write_file".to_string(),
            input: json!({"path": "x", "content": "y"}),
        },
    });
    // Precondition: the shared boundary alone does NOT commit a Gemini tool call
    // (it carries no InputJsonDelta) — exactly why the extra rule is needed.
    assert!(
        !crosses_restart_commit_boundary(&tool_start),
        "shared boundary must not commit a functionCall start on its own"
    );
    assert!(
        gemini_stream_commit_boundary(&tool_start),
        "a surfaced Gemini tool call must commit so a fault cannot replay/duplicate it"
    );

    // A no-arg functionCall (empty seeded args) is just as non-replay-safe.
    let no_arg_start = StreamEvent::ContentBlockStart(ContentBlockStartEvent {
        index: 1,
        content_block: OutputContentBlock::ToolUse {
            id: "call_2".to_string(),
            name: "list_dir".to_string(),
            input: json!({}),
        },
    });
    assert!(gemini_stream_commit_boundary(&no_arg_start));

    // Replay-safe framing, reasoning, and empty text must NOT commit (restart
    // stays armed so a stalled stream can recover without wedging the turn).
    let block_stop = StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 0 });
    assert!(!gemini_stream_commit_boundary(&block_stop));
    let thinking = StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
        index: 0,
        delta: ContentBlockDelta::ThinkingDelta {
            thinking: "hmm".to_string(),
        },
    });
    assert!(!gemini_stream_commit_boundary(&thinking));
    let empty_text = StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
        index: 0,
        delta: ContentBlockDelta::TextDelta { text: String::new() },
    });
    assert!(!gemini_stream_commit_boundary(&empty_text));

    // Real surfaced text still commits (unchanged shared rule).
    let real_text = StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
        index: 0,
        delta: ContentBlockDelta::TextDelta {
            text: "hi".to_string(),
        },
    });
    assert!(gemini_stream_commit_boundary(&real_text));
}

#[test]
fn restart_body_gets_a_fresh_request_id_and_keeps_everything_else() {
    let original = serde_json::to_vec(&serde_json::json!({
        "model": "gemini-3-flash",
        "userAgent": "antigravity",
        "requestId": "zo-1111",
        "request": {"contents": [{"role": "user", "parts": [{"text": "hi"}]}]},
    }))
    .unwrap();

    let replayed = body_with_fresh_request_id(&original);
    let before: Value = serde_json::from_slice(&original).unwrap();
    let after: Value = serde_json::from_slice(&replayed).unwrap();

    let fresh = after["requestId"].as_str().expect("requestId present");
    assert_ne!(
        fresh, "zo-1111",
        "the replayed attempt must carry its own requestId"
    );
    assert!(
        fresh.starts_with("zo-"),
        "fresh id must keep the zo- trace prefix: {fresh}"
    );
    for key in ["model", "userAgent", "request"] {
        assert_eq!(
            before[key], after[key],
            "field {key:?} must be semantically unchanged on replay"
        );
    }

    // Defensive fallback: bytes that are not a JSON object pass through untouched.
    assert_eq!(body_with_fresh_request_id(b"not json"), b"not json");
    assert_eq!(body_with_fresh_request_id(b"[1,2]"), b"[1,2]");
}

/// Anthropic reasoning is provider-opaque and must never reach a Gemini request:
/// the encoder drops both `thinking` and `redacted_thinking` while keeping the
/// assistant's visible text.
#[test]
fn thinking_blocks_are_dropped_from_gemini_request() {
    let request = MessageRequest {
        model: "gemini-3-flash-preview".to_string(),
        max_tokens: 128,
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
    };
    let body = build_generate_content_request(&request, None);
    let serialized = serde_json::to_string(&body).expect("serialize");
    assert!(
        !serialized.contains("SECRETREASONING_XYZ"),
        "reasoning text leaked to Gemini: {serialized}"
    );
    assert!(
        !serialized.contains("THINKSIG_XYZ"),
        "thinking signature leaked to Gemini: {serialized}"
    );
    assert!(
        !serialized.contains("REDACTEDBLOB_XYZ"),
        "redacted thinking leaked to Gemini: {serialized}"
    );
    assert!(serialized.contains("the answer"), "{serialized}");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_committed_tool_use_stream_propagates_instead_of_restarting() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut scratch = [0u8; 1024];
        let _ = conn.read(&mut scratch).await;
        conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        conn.write_all(
            b"data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"write_file\",\"args\":{\"path\":\"x\",\"content\":\"y\"}}}]}}]}}\n\n"
        )
        .await
        .unwrap();
        conn.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    });

    let _idle = EnvVarGuard::set(crate::providers::STREAM_IDLE_TIMEOUT_ENV, Some("300"));
    let client = GeminiCodeAssistClient::new("token").with_retry_policy(
        3,
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(50),
    );
    let body = serde_json::to_vec(&build_generate_content_request(&streaming_request(), None)).unwrap();
    let url = format!("http://{addr}/v1internal:streamGenerateContent?alt=sse");
    let mut stream = open_test_stream(&client, &url, body).await;

    let mut saw_tool_start = false;
    let mut saw_tool_stop = false;
    while let Some(event) = stream.next_event().await.expect("events before stall ok") {
        match event {
            StreamEvent::ContentBlockStart(start) => {
                if let OutputContentBlock::ToolUse { name, .. } = start.content_block {
                    assert_eq!(name, "write_file");
                    saw_tool_start = true;
                }
            }
            StreamEvent::ContentBlockStop(_) => {
                saw_tool_stop = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_tool_start, "stream must surface the committing tool use start");
    assert!(saw_tool_stop, "stream must surface the committing tool use stop");
    let error = stream.next_event().await.expect_err("post-commit error");
    assert!(
        matches!(
            error,
            ApiError::StreamApi { error_type, .. }
                if error_type.as_deref() == Some("stream_idle_timeout")
        ),
        "post-commit idle must propagate"
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.abort();
}

#[test]
fn usage_clamping_and_missing_thoughts_handling() {
    let request = MessageRequest {
        model: "gemini-3-pro-preview".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hello")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };

    // Case 1: cache_read (40) > prompt (30) -> Clamp cache_read to prompt (30) so input_tokens = 0
    let payload_clamp = json!({
        "traceId": "trace-clamp",
        "response": {
            "modelVersion": "gemini-3-pro-preview",
            "usageMetadata": {
                "promptTokenCount": 30,
                "cachedContentTokenCount": 40,
                "candidatesTokenCount": 20
            },
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": "answer" }] }
            }]
        }
    });
    let usage_clamp = normalize_generate_content_response(&request, &payload_clamp)
        .unwrap()
        .usage;
    assert_eq!(usage_clamp.input_tokens, 0);
    assert_eq!(usage_clamp.cache_read_input_tokens, 30); // clamped to prompt (30)
    assert_eq!(usage_clamp.output_tokens, 20);
    assert_eq!(usage_clamp.total_tokens(), 50);

    // Case 2: thoughtsTokenCount is missing, usage metadata should not panic and should fold 0 for thoughts.
    let payload_no_thoughts = json!({
        "traceId": "trace-no-thoughts",
        "response": {
            "modelVersion": "gemini-3-pro-preview",
            "usageMetadata": {
                "promptTokenCount": 50,
                "cachedContentTokenCount": 10,
                "candidatesTokenCount": 20
            },
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": "answer" }] }
            }]
        }
    });
    let usage_no_thoughts = normalize_generate_content_response(&request, &payload_no_thoughts)
        .unwrap()
        .usage;
    assert_eq!(usage_no_thoughts.input_tokens, 40);
    assert_eq!(usage_no_thoughts.cache_read_input_tokens, 10);
    assert_eq!(usage_no_thoughts.output_tokens, 20);
    assert_eq!(usage_no_thoughts.total_tokens(), 70);

    // Case 3: usageMetadata is missing entirely.
    let payload_missing_metadata = json!({
        "traceId": "trace-missing-metadata",
        "response": {
            "modelVersion": "gemini-3-pro-preview",
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": "answer" }] }
            }]
        }
    });
    let usage_missing = normalize_generate_content_response(&request, &payload_missing_metadata)
        .unwrap()
        .usage;
    assert_eq!(usage_missing.input_tokens, 0);
    assert_eq!(usage_missing.cache_read_input_tokens, 0);
    assert_eq!(usage_missing.output_tokens, 0);
    assert_eq!(usage_missing.total_tokens(), 0);
}

/// A capacity answer says what ran out: the account's quota, its request rate,
/// Google's own capacity — or no reason at all, the gateway's answer on
/// 2026-11-15 — and carries the wait Google named as the reset hint the retry
/// reads.
#[test]
fn a_google_capacity_answer_says_what_ran_out_and_when_it_lifts() {
    let error = |status: u16, body: &str| {
        api_error_from_body(
            reqwest::StatusCode::from_u16(status).expect("status"),
            body.to_string(),
        )
    };
    let reset = |error: &ApiError| core_types::retry_signal::reset_hint_in_text(&error.to_string());

    let opaque = error(
        429,
        r#"{"error":{"code":429,"message":"Resource has been exhausted (e.g. check quota).","status":"RESOURCE_EXHAUSTED"}}"#,
    );
    assert_eq!(
        opaque.to_string(),
        "api returned 429 Too Many Requests (RESOURCE_EXHAUSTED): Google gave no quota, rate or \
         capacity reason — Resource has been exhausted (e.g. check quota)."
    );
    assert_eq!(reset(&opaque), None);

    let quota = error(
        429,
        r#"{"error":{"code":429,"message":"You have exhausted your capacity on this model. Your quota will reset after 2h3m4s.","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"QUOTA_EXHAUSTED","domain":"cloudcode-pa.googleapis.com"}]}}"#,
    );
    assert!(
        quota.to_string().contains("Google's quota for this model is used up — You have exhausted"),
        "{quota}"
    );
    assert_eq!(reset(&quota), Some(Duration::from_secs(7384)));

    let rate = error(
        429,
        r#"{"error":{"code":429,"message":"Rate limited.","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"RATE_LIMIT_EXCEEDED","domain":"cloudcode-pa.googleapis.com"},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"36.2s"}]}}"#,
    );
    assert!(
        rate.to_string().contains("Google is limiting this account's request rate"),
        "{rate}"
    );
    assert_eq!(reset(&rate), Some(Duration::from_secs(37)));

    let per_minute = error(
        429,
        r#"{"error":{"code":429,"message":"Quota exceeded.","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"GenerateRequestsPerMinutePerProject"}]}]}}"#,
    );
    assert!(per_minute.to_string().contains("request rate"), "{per_minute}");
    assert_eq!(reset(&per_minute), Some(Duration::from_secs(60)));

    let busy = error(
        503,
        r#"{"error":{"code":503,"message":"No capacity available for model gemini-4-argon on the server","status":"UNAVAILABLE","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"MODEL_CAPACITY_EXHAUSTED","domain":"cloudcode-pa.googleapis.com"}]}}"#,
    );
    assert!(
        busy.to_string().contains("Google has no free capacity for this model right now; this is not your quota"),
        "{busy}"
    );

    let invalid = error(
        400,
        r#"{"error":{"code":400,"message":"Request contains an invalid argument.","status":"INVALID_ARGUMENT"}}"#,
    );
    assert_eq!(
        invalid.to_string(),
        "api returned 400 Bad Request (INVALID_ARGUMENT): Request contains an invalid argument."
    );
}

#[test]
fn a_google_duration_reads_in_whole_seconds() {
    assert_eq!(google_duration("36s"), Some(Duration::from_secs(36)));
    assert_eq!(google_duration("36.2s."), Some(Duration::from_secs(37)));
    assert_eq!(google_duration("500ms"), Some(Duration::from_secs(1)));
    assert_eq!(google_duration("2h3m4s"), Some(Duration::from_secs(7384)));
    assert_eq!(google_duration("4m"), Some(Duration::from_secs(240)));
    assert_eq!(google_duration("0s"), None);
    assert_eq!(google_duration("soon"), None);
    assert_eq!(google_duration("36"), None);
}

/// A Google error's `details[]` — field violations, reason and domain — ride on
/// the message, so a 400 says which argument was invalid; a body without them
/// keeps the bare message.
#[test]
fn a_google_error_message_carries_its_details() {
    let detailed = r#"{"error":{"code":400,"message":"Request contains an invalid argument.","status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.BadRequest","fieldViolations":[{"field":"contents[3].parts[0].text","description":"empty text parameter"}]},{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"INVALID_ARGUMENT","domain":"googleapis.com"}]}}"#;
    assert_eq!(
        google_error_message(detailed).as_deref(),
        Some(
            "Request contains an invalid argument. — contents[3].parts[0].text: empty text parameter; INVALID_ARGUMENT (googleapis.com)"
        )
    );
    let bare = r#"{"error":{"code":400,"message":"Request contains an invalid argument.","status":"INVALID_ARGUMENT"}}"#;
    assert_eq!(
        google_error_message(bare).as_deref(),
        Some("Request contains an invalid argument.")
    );
}

/// Schemas the way MCP servers write them — `format: uri`, an integer `enum`,
/// `uniqueItems`, tuple `items`, a nested object with no properties — are cut
/// to what Gemini's `Schema` accepts, and a tool with no arguments declares no
/// `parameters` at all: every one of these is a 400 `INVALID_ARGUMENT` that
/// took every later turn of a session down once such a tool joined the list
/// ("Request contains an invalid argument.", 2026-09-06).
#[test]
fn foreign_tool_schemas_are_cut_to_what_gemini_accepts() {
    let schema = json!({
        "type": "object",
        "properties": {
            "url": { "type": "string", "format": "uri", "description": "where" },
            "when": { "type": "string", "format": "date-time" },
            "level": { "type": "integer", "enum": [1, 2, 3] },
            "mode": { "type": "string", "enum": ["fast", "slow"] },
            "tags": { "type": "array", "items": { "type": "string" }, "uniqueItems": true },
            "pair": { "type": "array", "items": [{ "type": "string" }, { "type": "number" }] },
            "options": { "type": "object", "properties": {} },
            "size": { "type": "number", "format": "double" }
        },
        "required": ["url"]
    });
    let out = gemini_parameter_schema(&schema);
    let props = &out["properties"];
    assert!(props["url"].get("format").is_none(), "uri is not a Gemini format: {out}");
    assert_eq!(props["url"]["description"], "where");
    assert_eq!(props["when"]["format"], "date-time");
    assert!(props["level"].get("enum").is_none(), "an integer enum is dropped: {out}");
    assert_eq!(props["level"]["type"], "integer");
    assert_eq!(props["mode"]["enum"], json!(["fast", "slow"]));
    assert!(props["tags"].get("uniqueItems").is_none(), "{out}");
    assert_eq!(props["pair"]["items"], json!({ "type": "string" }), "tuple items keep the first");
    assert_eq!(props["options"], json!({ "type": "object" }), "an empty properties map goes");
    assert_eq!(props["size"]["format"], "double");
    assert_eq!(out["required"], json!(["url"]));

    let nullary = ToolDefinition {
        name: "browser_snapshot".to_string(),
        description: Some("Take a snapshot".to_string()),
        input_schema: json!({ "type": "object", "properties": {} }),
    };
    let declaration = function_declaration(&nullary);
    assert!(declaration.get("parameters").is_none(), "no arguments, no parameters: {declaration}");
    assert_eq!(declaration["name"], "browser_snapshot");
    let with_arguments = ToolDefinition {
        name: "read".to_string(),
        description: Some("Read".to_string()),
        input_schema: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
    };
    assert!(function_declaration(&with_arguments).get("parameters").is_some());
}

// ---------------------------------------------------------------------------
// The Code Assist project: whose it is, what the configuration names, and what
// the backend refuses.
// ---------------------------------------------------------------------------

/// One request the fake backend saw.
#[derive(Debug, Clone)]
struct SeenRequest {
    /// The Code Assist method (`loadCodeAssist`, `generateContent`, …).
    method: String,
    /// The bearer the request carried.
    bearer: String,
    body: Value,
}

type FakeAnswer = dyn Fn(&SeenRequest) -> (u16, Value) + Send + Sync;

/// A Code Assist backend on a loopback port: it records every request and
/// answers each with `answer`. `CODE_ASSIST_ENDPOINT` must point at
/// its `endpoint` while a client talks to it.
struct FakeCodeAssist {
    endpoint: String,
    seen: std::sync::Arc<std::sync::Mutex<Vec<SeenRequest>>>,
    server: tokio::task::JoinHandle<()>,
}

impl FakeCodeAssist {
    async fn start(answer: impl Fn(&SeenRequest) -> (u16, Value) + Send + Sync + 'static) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let answer: std::sync::Arc<FakeAnswer> = std::sync::Arc::new(answer);
        let log = seen.clone();
        let server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve_one(socket, log.clone(), answer.clone()));
            }
        });
        Self {
            endpoint,
            seen,
            server,
        }
    }

    fn seen(&self, method: &str) -> Vec<SeenRequest> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.method == method)
            .cloned()
            .collect()
    }
}

impl Drop for FakeCodeAssist {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Read one HTTP/1.1 request off `socket`, record it, answer it, close.
async fn serve_one(
    mut socket: tokio::net::TcpStream,
    log: std::sync::Arc<std::sync::Mutex<Vec<SeenRequest>>>,
    answer: std::sync::Arc<FakeAnswer>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head_end, length) = loop {
        let read = socket.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            return;
        }
        raw.extend_from_slice(&chunk[..read]);
        if let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (end + 4, length);
        }
    };
    while raw.len() < head_end + length {
        let read = socket.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..read]);
    }
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let target = head.split_whitespace().nth(1).unwrap_or_default();
    let method = target
        .rsplit(':')
        .next()
        .and_then(|method| method.split('?').next())
        .unwrap_or_default()
        .to_string();
    let bearer = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("authorization").then(|| value.trim())
        })
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_string();
    let body = serde_json::from_slice(&raw[head_end..]).unwrap_or(Value::Null);
    let request = SeenRequest {
        method,
        bearer,
        body,
    };
    let (status, reply) = answer(&request);
    log.lock().unwrap().push(request);
    // A string answer is an event stream's raw body; anything else is JSON.
    let (content_type, reply) = match reply {
        Value::String(events) => ("text/event-stream", events),
        json => ("application/json", json.to_string()),
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.flush().await;
}

/// A `generateContent` success.
fn generated_text() -> Value {
    json!({
        "response": {
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": "ok" }] }
            }],
            "usageMetadata": { "promptTokenCount": 1, "candidatesTokenCount": 1 }
        }
    })
}

/// The backend's refusal of a project the caller may not use.
fn project_refused() -> (u16, Value) {
    (
        403,
        json!({ "error": { "code": 403, "message": "Permission denied on resource project", "status": "PERMISSION_DENIED" } }),
    )
}

/// A `loadCodeAssist` answer naming `project` for an onboarded account.
fn load_answer(project: &str) -> (u16, Value) {
    (
        200,
        json!({ "currentTier": { "id": "standard-tier" }, "cloudaicompanionProject": project }),
    )
}

/// The login a test account signs in with. Dummy values only.
fn google_login(name: &str) -> OAuthTokenSet {
    OAuthTokenSet {
        access_token: format!("token-{name}"),
        refresh_token: Some(format!("refresh-{name}")),
        expires_at: Some(now_unix() + 3600),
        scopes: Vec::new(),
    }
}

/// Start the next zo process: it has asked nothing yet this run.
fn a_fresh_process() {
    *RESOLVED_PROJECT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// The project each account's `loadCodeAssist` names, and whose each is:
/// `proj-<name>` belongs to `token-<name>`, and `proj-env` — the configured
/// one — to everybody. A configured project in the request is echoed back, as
/// the backend does for an account allowed to use it.
fn per_account_backend(request: &SeenRequest) -> (u16, Value) {
    let owner = request.bearer.strip_prefix("token-").unwrap_or_default();
    match request.method.as_str() {
        "loadCodeAssist" => match request.body["cloudaicompanionProject"].as_str() {
            Some(configured) => load_answer(configured),
            None => load_answer(&format!("proj-{owner}")),
        },
        "generateContent" => {
            let project = request.body["project"].as_str().unwrap_or_default();
            if project == "proj-env" || project == format!("proj-{owner}") {
                (200, generated_text())
            } else {
                project_refused()
            }
        }
        _ => (404, json!({ "error": { "message": "no such method" } })),
    }
}

/// The env a project test runs under: an isolated credential store, the fake
/// backend as the endpoint, no configured project unless the test sets one,
/// and a process that has asked nothing yet.
struct ProjectTestEnv {
    _credentials: crate::test_env::CredentialEnvIsolation,
    _endpoint: EnvVarGuard,
    _version: EnvVarGuard,
    _project: EnvVarGuard,
    _project_id: EnvVarGuard,
}

impl ProjectTestEnv {
    fn at(fake: &FakeCodeAssist) -> Self {
        let env = Self {
            _credentials: crate::test_env::CredentialEnvIsolation::empty(),
            _endpoint: EnvVarGuard::set(CODE_ASSIST_ENDPOINT_ENV, Some(&fake.endpoint)),
            _version: EnvVarGuard::set(CODE_ASSIST_API_VERSION_ENV, None),
            _project: EnvVarGuard::set("GOOGLE_CLOUD_PROJECT", None),
            _project_id: EnvVarGuard::set("GOOGLE_CLOUD_PROJECT_ID", None),
        };
        a_fresh_process();
        env
    }
}

impl Drop for ProjectTestEnv {
    fn drop(&mut self) {
        a_fresh_process();
    }
}

/// The projects `generateContent` carried for `bearer`, in order.
fn projects_sent(fake: &FakeCodeAssist, bearer: &str) -> Vec<String> {
    fake.seen("generateContent")
        .into_iter()
        .filter(|request| request.bearer == bearer)
        .map(|request| request.body["project"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// A settings-pane sign-in to another Google account rebuilds the pane's
/// client with the new bearer (`auth.reload`). The project the process
/// resolved for the account it left belongs to that account: the new one
/// must never be sent it — before this, the process-wide cache handed it over,
/// and a freshly resolved project's refusal was not retried, so every Gemini
/// turn in the pane failed until zo restarted.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_switched_google_account_never_sends_the_previous_accounts_project() {
    let _lock = crate::test_env_lock();
    let fake = FakeCodeAssist::start(per_account_backend).await;
    let _env = ProjectTestEnv::at(&fake);

    let first = google_login("a");
    crate::oauth_store::save_google_code_assist_oauth(&first).unwrap();
    GeminiCodeAssistClient::from_oauth(&first)
        .send_message(&streaming_request())
        .await
        .expect("account a's turn");

    let second = google_login("b");
    crate::oauth_store::save_google_code_assist_oauth(&second).unwrap();
    let answer = GeminiCodeAssistClient::from_oauth(&second)
        .send_message(&streaming_request())
        .await;

    assert_eq!(
        projects_sent(&fake, "token-b"),
        vec!["proj-b".to_string()],
        "account b's first request must name its own project"
    );
    answer.expect("account b's turn");
}

/// A pane whose client still holds the old bearer when the store already
/// names the new login resolves the OLD account's project — and must file it
/// under the old account, never the new one, or a fresh process of the new
/// account starts from a project it cannot use.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_pane_still_on_the_old_bearer_files_its_project_under_its_own_account() {
    let _lock = crate::test_env_lock();
    let fake = FakeCodeAssist::start(per_account_backend).await;
    let _env = ProjectTestEnv::at(&fake);

    let first = google_login("a");
    crate::oauth_store::save_google_code_assist_oauth(&first).unwrap();
    let stale_pane = GeminiCodeAssistClient::from_oauth(&first);
    let second = google_login("b");
    crate::oauth_store::save_google_code_assist_oauth(&second).unwrap();
    stale_pane
        .send_message(&streaming_request())
        .await
        .expect("the stale pane's turn, on account a");

    a_fresh_process();
    let answer = GeminiCodeAssistClient::from_oauth(&second)
        .send_message(&streaming_request())
        .await;
    assert_eq!(
        projects_sent(&fake, "token-b"),
        vec!["proj-b".to_string()],
        "a fresh process of account b was handed account a's project"
    );
    answer.expect("account b's turn");
}

/// The remembered project's whole point — a fresh process of the same account
/// does not pay `loadCodeAssist` again (6.07 s vs 1.83 s first byte on
/// 2026-09-10) — survives keying it by the account.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn the_same_account_in_a_fresh_process_does_not_ask_for_its_project_again() {
    let _lock = crate::test_env_lock();
    let fake = FakeCodeAssist::start(per_account_backend).await;
    let _env = ProjectTestEnv::at(&fake);

    let login = google_login("a");
    crate::oauth_store::save_google_code_assist_oauth(&login).unwrap();
    for _process in 0..3 {
        a_fresh_process();
        GeminiCodeAssistClient::from_oauth(&login)
            .send_message(&streaming_request())
            .await
            .expect("account a's turn");
    }
    assert_eq!(fake.seen("loadCodeAssist").len(), 1, "only the first process asks");
    assert_eq!(projects_sent(&fake, "token-a"), vec!["proj-a".to_string(); 3]);
}

/// `GOOGLE_CLOUD_PROJECT` / `GOOGLE_CLOUD_PROJECT_ID` is configuration — the
/// variable zo's own error tells standard-tier users to set — and wins over
/// whatever an earlier process remembered. A resolution under one configured
/// project is remembered for that configuration only, so the perf win holds
/// for a configured process too; and the configured value is still checked.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn an_explicit_google_cloud_project_wins_over_the_remembered_one() {
    let _lock = crate::test_env_lock();
    let fake = FakeCodeAssist::start(per_account_backend).await;
    let _env = ProjectTestEnv::at(&fake);
    let login = google_login("a");
    crate::oauth_store::save_google_code_assist_oauth(&login).unwrap();
    let turn = || async {
        GeminiCodeAssistClient::from_oauth(&login)
            .send_message(&streaming_request())
            .await
    };

    turn().await.expect("unconfigured turn");
    {
        let _configured = EnvVarGuard::set("GOOGLE_CLOUD_PROJECT", Some("proj-env"));
        a_fresh_process();
        turn().await.expect("configured turn");
        a_fresh_process();
        turn().await.expect("second configured process");
    }
    {
        let _configured = EnvVarGuard::set("GOOGLE_CLOUD_PROJECT_ID", Some("proj-env"));
        a_fresh_process();
        turn().await.expect("configured by the _ID spelling");
    }
    a_fresh_process();
    turn().await.expect("unconfigured again");

    assert_eq!(
        projects_sent(&fake, "token-a"),
        ["proj-a", "proj-env", "proj-env", "proj-env", "proj-a"].map(String::from).to_vec(),
        "the configured project must win over the remembered one, both ways"
    );
    assert_eq!(
        fake.seen("loadCodeAssist").len(),
        3,
        "one resolution per (account, configured project) that is not the one remembered"
    );

    let _numeric = EnvVarGuard::set("GOOGLE_CLOUD_PROJECT", Some("123456"));
    a_fresh_process();
    let error = turn().await.expect_err("a numeric project number is refused");
    assert!(error.to_string().contains("Invalid Google Cloud Project ID"), "{error}");
}

/// The backend revoked or moved a remembered project. Every Gemini call —
/// not only the streaming turn — forgets it and asks again once: a process
/// whose Gemini traffic is non-streaming only (smart-router probes, tool
/// digests on a Gemini fast model) otherwise failed every call and never
/// healed the record for the next process.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_refused_remembered_project_is_re_resolved_on_the_non_streaming_path_too() {
    let _lock = crate::test_env_lock();
    let revoked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let backend_revoked = revoked.clone();
    let fake = FakeCodeAssist::start(move |request| {
        let revoked = backend_revoked.load(std::sync::atomic::Ordering::SeqCst);
        match request.method.as_str() {
            "loadCodeAssist" if revoked => load_answer("proj-moved"),
            "loadCodeAssist" => load_answer("proj-gone"),
            "generateContent" if revoked && request.body["project"] == "proj-gone" => {
                project_refused()
            }
            "generateContent" => (200, generated_text()),
            _ => (404, json!({})),
        }
    })
    .await;
    let _env = ProjectTestEnv::at(&fake);
    let login = google_login("a");
    crate::oauth_store::save_google_code_assist_oauth(&login).unwrap();
    GeminiCodeAssistClient::from_oauth(&login)
        .send_message(&streaming_request())
        .await
        .expect("the project is remembered");

    revoked.store(true, std::sync::atomic::Ordering::SeqCst);
    a_fresh_process();
    GeminiCodeAssistClient::from_oauth(&login)
        .send_message(&streaming_request())
        .await
        .expect("a refused remembered project is re-resolved and the call retried");
    a_fresh_process();
    GeminiCodeAssistClient::from_oauth(&login)
        .send_message(&streaming_request())
        .await
        .expect("the next process starts from the healed record");

    assert_eq!(
        projects_sent(&fake, "token-a"),
        ["proj-gone", "proj-gone", "proj-moved", "proj-moved"].map(String::from).to_vec()
    );
    assert_eq!(fake.seen("loadCodeAssist").len(), 2);
}

/// The streaming turn shares that recovery (one helper, both paths).
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_refused_remembered_project_is_re_resolved_on_the_streaming_path() {
    let _lock = crate::test_env_lock();
    let fake = FakeCodeAssist::start(|request| match request.method.as_str() {
        "loadCodeAssist" => load_answer("proj-moved"),
        "streamGenerateContent" if request.body["project"] == "proj-moved" => (
            200,
            Value::String(format!("data: {}\n\n", generated_text())),
        ),
        "streamGenerateContent" => project_refused(),
        _ => (404, json!({})),
    })
    .await;
    let _env = ProjectTestEnv::at(&fake);
    let login = google_login("a");
    crate::oauth_store::save_google_code_assist_oauth(&login).unwrap();
    // An earlier process remembered a project the backend has since moved.
    crate::oauth_store::save_google_code_assist_project(
        &crate::oauth_store::grant_fingerprint("refresh-a"),
        None,
        Some("proj-gone"),
    )
    .unwrap();

    let mut stream = GeminiCodeAssistClient::from_oauth(&login)
        .stream_message(&streaming_request())
        .await
        .expect("a refused remembered project is re-resolved and the stream reopened");
    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("the stream reads") {
        if let StreamEvent::ContentBlockDelta(delta) = &event {
            if let ContentBlockDelta::TextDelta { text: chunk } = &delta.delta {
                text.push_str(chunk);
            }
        }
    }

    assert_eq!(text, "ok");
    let projects: Vec<Value> = fake
        .seen("streamGenerateContent")
        .into_iter()
        .map(|request| request.body["project"].clone())
        .collect();
    assert_eq!(projects, vec![json!("proj-gone"), json!("proj-moved")]);
    assert_eq!(fake.seen("loadCodeAssist").len(), 1);
}

/// `fetchAvailableModels` resolves and sends the account's Code Assist project
/// (healing a stale remembered project when refused) instead of sending `{}`.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn fetch_available_models_resolves_and_heals_the_account_project() {
    let _lock = crate::test_env_lock();
    let fake = FakeCodeAssist::start(|request| match request.method.as_str() {
        "loadCodeAssist" => load_answer("proj-fresh"),
        "fetchAvailableModels" if request.body["project"] == "proj-fresh" => (
            200,
            json!({
                "models": {
                    "gemini-4-argon-low": {
                        "displayName": "Gemini 4 Argon (Low)",
                        "maxTokens": 1_048_576,
                        "maxOutputTokens": 65_536,
                        "modelProvider": "MODEL_PROVIDER_GOOGLE"
                    }
                }
            }),
        ),
        "fetchAvailableModels" => project_refused(),
        _ => (404, json!({})),
    })
    .await;
    let _env = ProjectTestEnv::at(&fake);
    let login = google_login("a");
    crate::oauth_store::save_google_code_assist_oauth(&login).unwrap();
    crate::oauth_store::save_google_code_assist_project(
        &crate::oauth_store::grant_fingerprint("refresh-a"),
        None,
        Some("proj-stale"),
    )
    .unwrap();

    let document = GeminiCodeAssistClient::from_oauth(&login)
        .fetch_available_models()
        .await
        .expect("fetchAvailableModels resolves project after healing stale grant project");
    assert!(document["models"]["gemini-4-argon-low"].is_object());
    let projects: Vec<Value> = fake
        .seen("fetchAvailableModels")
        .into_iter()
        .map(|request| request.body["project"].clone())
        .collect();
    assert_eq!(projects, vec![json!("proj-stale"), json!("proj-fresh")]);
    assert_eq!(fake.seen("loadCodeAssist").len(), 1);
}

/// 12-04, zo 1.1.190: `gemini-4-neon` answered zo's first turn `400 Invalid
/// parameter 'tools[0].functionDeclarations[11].parameters.properties.questions
/// .items.properties.options.maxItems': invalid value` — the question tool's
/// options, an array inside the questions array. The same declaration had
/// passed that model on 11-26: whether a Gemini model takes an array's length
/// bounds is its own rule, and it moves. So no bound reaches Gemini as a
/// keyword; each reaches it as words in the array's description (t-148314).
#[test]
fn the_question_tools_array_bounds_reach_gemini_as_words_not_keywords() {
    let request = MessageRequest {
        model: "gemini-4-neon".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hello")],
        system: None,
        tools: Some(vec![ToolDefinition {
            name: "AskUserQuestion".to_string(),
            description: Some("Ask the person 1-4 questions.".to_string()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "description": "Asked in this order.",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": { "type": "string" },
                                "options": {
                                    "type": "array",
                                    "description": "In display order.",
                                    "minItems": 2,
                                    "maxItems": 4,
                                    "items": {
                                        "type": "object",
                                        "properties": { "label": { "type": "string" } },
                                        "required": ["label"],
                                        "additionalProperties": false
                                    }
                                }
                            },
                            "required": ["question", "options"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["questions"],
                "additionalProperties": false
            }),
        }]),
        tool_choice: None,
        stream: true,
        thinking: None,
        output_config: None,
        effort: None,
        effort_band_ceiling: None,
    };
    let body = build_generate_content_request(&request, None);
    let parameters = &body["request"]["tools"][0]["functionDeclarations"][0]["parameters"];
    let questions = &parameters["properties"]["questions"];
    let options = &questions["items"]["properties"]["options"];
    for array in [questions, options] {
        assert!(
            array.get("minItems").is_none() && array.get("maxItems").is_none(),
            "an array bound reached Gemini as a keyword: {parameters}"
        );
    }
    assert_eq!(questions["description"], "Asked in this order. (minItems 1, maxItems 4)");
    assert_eq!(options["description"], "In display order. (minItems 2, maxItems 4)");
    assert_eq!(options["items"]["required"], json!(["label"]), "the rest is as written");
}

/// zo's one tool list reaches Gemini with nothing its protobuf `Schema` would
/// refuse and nothing lost: every portable keyword passes the rewrite as
/// written (t-96186), save an array's length bounds, which reach it as words in
/// the array's description (t-148314).
#[test]
fn a_tool_reaches_gemini_with_every_portable_keyword_kept() {
    let tool = ToolDefinition {
        name: "Read".to_string(),
        description: Some("Read a file.".to_string()),
        input_schema: crate::tool_schema::every_portable_keyword(),
    };
    let declaration = function_declaration(&tool);
    let mut kept = crate::tool_schema::every_portable_keyword();
    let edits = kept["properties"]["edits"].as_object_mut().expect("the fixture's array");
    edits.remove("minItems");
    edits.remove("maxItems");
    edits.insert("description".to_string(), json!("minItems 1, maxItems 4"));
    assert_eq!(declaration["name"], "Read");
    assert_eq!(declaration["parameters"], kept);
}

/// A `{client:?}` in a panic or a log names no Google login.
#[test]
fn a_code_assist_clients_debug_line_carries_no_token() {
    let client = GeminiCodeAssistClient::new("fixture-google-access-token");
    let line = format!("{client:?}");
    assert!(!line.contains("fixture-google-access-token"), "the token never prints: {line}");
    assert!(client.speaks_with_bearer("fixture-google-access-token"));
    assert!(!client.speaks_with_bearer("another-token"));
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn eof_flushes_trailing_function_call_frame_without_blank_line() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let frame = b"data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"a.rs\"}}}]}}]}}";
    let mut parser = crate::providers::chatgpt_backend::ResponsesSseParser::new();
    assert!(
        parser.push(frame).expect("push partial frame").is_empty(),
        "frame without blank-line terminator stays buffered until EOF"
    );
    let flushed = parser.flush().expect("flush recovers trailing frame at EOF");
    assert_eq!(
        flushed["response"]["candidates"][0]["content"]["parts"][0]["functionCall"]["name"],
        "read_file"
    );
    assert!(parser.flush().is_none(), "second flush on empty buffer returns None");

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        let mut scratch = [0u8; 1024];
        let _ = conn.read(&mut scratch).await;
        conn.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        conn.write_all(frame).await.unwrap();
        conn.flush().await.unwrap();
        let _ = conn.shutdown().await;
    });

    let client = GeminiCodeAssistClient::new("token").with_retry_policy(
        1,
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(50),
    );
    let body =
        serde_json::to_vec(&build_generate_content_request(&streaming_request(), None)).unwrap();
    let url = format!("http://{addr}/v1internal:streamGenerateContent?alt=sse");
    let mut stream = open_test_stream(&client, &url, body).await;

    let mut events = Vec::new();
    while let Some(event) = stream.next_event().await.expect("eof stream ok") {
        events.push(event);
    }

    assert!(
        events.iter().any(|event| matches!(
            event,
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                content_block: OutputContentBlock::ToolUse { name, .. },
                ..
            }) if name == "read_file"
        )),
        "EOF flush must deliver trailing functionCall ContentBlockStart: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::ContentBlockStop(_))),
        "EOF flush must close the tool block: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::MessageStop(_))),
        "EOF must still emit MessageStop: {events:?}"
    );
    server.await.unwrap();
}

#[test]
fn finish_without_finish_reason_reports_none_and_malformed_passes_through() {
    let mut premature = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let premature_events = premature.finish();
    let premature_stop_reason = premature_events.iter().find_map(|event| match event {
        StreamEvent::MessageDelta(delta) => Some(delta.delta.stop_reason.clone()),
        _ => None,
    });
    assert_eq!(
        premature_stop_reason,
        Some(None),
        "finish without finishReason must report stop_reason: None"
    );

    let mut malformed = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let _ = malformed.ingest(&json!({
        "response": {
            "candidates": [{
                "finishReason": "MALFORMED_FUNCTION_CALL",
                "content": { "parts": [] }
            }]
        }
    }));
    let malformed_events = malformed.finish();
    let malformed_stop_reason = malformed_events.iter().find_map(|event| match event {
        StreamEvent::MessageDelta(delta) => delta.delta.stop_reason.clone(),
        _ => None,
    });
    assert_eq!(
        malformed_stop_reason.as_deref(),
        Some("MALFORMED_FUNCTION_CALL"),
        "MALFORMED_FUNCTION_CALL finishReason must pass through unchanged"
    );
}

/// A malformed answer comes back with a reason and nothing else, and what the
/// server says beside it was read by nothing. The log line keeps the server's
/// words, clipped and on one line, and says `none` when it sent none; an
/// answer that ended the ordinary way leaves no line.
#[test]
fn an_answer_the_server_ended_early_is_logged_with_the_servers_words_for_it() {
    assert_eq!(early_finish_log_line("STOP", Some("done")), None);
    assert_eq!(early_finish_log_line("MAX_TOKENS", None), None);
    assert_eq!(
        early_finish_log_line("MALFORMED_RESPONSE", None).as_deref(),
        Some("[zo:gemini] finish_reason=MALFORMED_RESPONSE finish_message=none")
    );
    assert_eq!(
        early_finish_log_line("MALFORMED_RESPONSE", Some("  ")).as_deref(),
        Some("[zo:gemini] finish_reason=MALFORMED_RESPONSE finish_message=none")
    );
    let long = format!("Malformed function call:\n{}", "x".repeat(400));
    let line = early_finish_log_line("MALFORMED_FUNCTION_CALL", Some(&long)).expect("a line");
    assert!(
        line.starts_with(
            "[zo:gemini] finish_reason=MALFORMED_FUNCTION_CALL finish_message=\"Malformed function call:\\n"
        ),
        "{line}"
    );
    assert!(!line.contains('\n'), "one line: {line}");
    assert!(line.chars().count() < 400, "clipped: {}", line.chars().count());
}

#[test]
fn usage_metadata_only_final_chunk_without_candidates_is_recorded() {
    let mut state = GeminiStreamState::new("gemini-3.5-flash".to_string());
    let _ = state.ingest(&json!({
        "response": {
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": "hello" }] }
            }]
        }
    }));
    let _ = state.ingest(&json!({
        "response": {
            "usageMetadata": {
                "promptTokenCount": 120,
                "cachedContentTokenCount": 40,
                "candidatesTokenCount": 15,
                "thoughtsTokenCount": 10
            }
        }
    }));
    let finish_events = state.finish();
    let usage = finish_events
        .iter()
        .find_map(|event| match event {
            StreamEvent::MessageDelta(delta) => Some(delta.usage),
            _ => None,
        })
        .expect("finish must emit MessageDelta");
    assert_eq!(usage.input_tokens, 80);
    assert_eq!(usage.cache_read_input_tokens, 40);
    assert_eq!(usage.output_tokens, 25);
}
