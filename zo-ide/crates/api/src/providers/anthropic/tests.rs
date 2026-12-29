use crate::types::{BlockBinding, InputContentBlock, ToolChoice};
use super::{bind_thinking_for_wire, normalize_tool_choice_for_wire, with_beta, THINKING_BINDING_BETA};
use super::{ALT_REQUEST_ID_HEADER, REQUEST_ID_HEADER};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::oauth_store::{clear_oauth_credentials, save_oauth_credentials};
use core_types::OAuthConfig;

use super::{
    AnthropicClient, AuthSource, OAuthTokenSet, now_unix_timestamp, oauth_token_is_expired,
    resolve_saved_oauth_token_set_with, resolve_startup_auth_source,
};
use crate::types::{ContentBlockDelta, InputMessage, MessageRequest, StreamEvent};
use crate::ApiError;

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::test_env_lock()
}

fn temp_config_home() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "api-oauth-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ))
}

fn cleanup_temp_config_home(config_home: &std::path::Path) {
    match std::fs::remove_dir_all(config_home) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("cleanup temp dir: {error}"),
    }
}

fn sample_oauth_config(token_url: String) -> OAuthConfig {
    OAuthConfig {
        client_id: "runtime-client".to_string(),
        authorize_url: "https://console.test/oauth/authorize".to_string(),
        token_url,
        callback_port: Some(4545),
        manual_redirect_url: Some("https://console.test/oauth/callback".to_string()),
        scopes: vec!["org:read".to_string(), "user:write".to_string()],
        client_secret: None,
    }
}

#[test]
fn read_api_key_requires_presence() {
    let _guard = env_lock();
    // Full credential-store isolation (HOME/ZO_HOME/ZO_CONFIG_HOME + env
    // fallbacks) so the developer machine's real saved OAuth token, which the
    // lower-root merge would otherwise pull in, cannot satisfy the lookup.
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let error = super::read_api_key().expect_err("missing key should error");
    assert!(matches!(
        error,
        crate::error::ApiError::MissingCredentials { .. }
    ));
}

#[test]
fn read_api_key_requires_non_empty_value() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    std::env::set_var("ANTHROPIC_AUTH_TOKEN", "");
    let error = super::read_api_key().expect_err("empty key should error");
    assert!(matches!(
        error,
        crate::error::ApiError::MissingCredentials { .. }
    ));
}

#[test]
fn read_api_key_prefers_api_key_env() {
    let _guard = env_lock();
    std::env::set_var("ANTHROPIC_AUTH_TOKEN", "auth-token");
    std::env::set_var("ANTHROPIC_API_KEY", "legacy-key");
    assert_eq!(
        super::read_api_key().expect("api key should load"),
        "legacy-key"
    );
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    std::env::remove_var("ANTHROPIC_API_KEY");
}

#[test]
fn read_auth_token_reads_auth_token_env() {
    let _guard = env_lock();
    std::env::set_var("ANTHROPIC_AUTH_TOKEN", "auth-token");
    assert_eq!(super::read_auth_token().as_deref(), Some("auth-token"));
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
}

#[test]
fn oauth_token_maps_to_bearer_auth_source() {
    let auth = AuthSource::from(OAuthTokenSet {
        access_token: "access-token".to_string(),
        refresh_token: Some("refresh".to_string()),
        expires_at: Some(123),
        scopes: vec!["scope:a".to_string()],
    });
    assert_eq!(auth.bearer_token(), Some("access-token"));
    assert_eq!(auth.api_key(), None);
}

#[test]
fn auth_source_from_env_combines_api_key_and_bearer_token() {
    let _guard = env_lock();
    std::env::set_var("ANTHROPIC_AUTH_TOKEN", "auth-token");
    std::env::set_var("ANTHROPIC_API_KEY", "legacy-key");
    let auth = AuthSource::from_env().expect("env auth");
    assert_eq!(auth.api_key(), Some("legacy-key"));
    assert_eq!(auth.bearer_token(), Some("auth-token"));
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    std::env::remove_var("ANTHROPIC_API_KEY");
}

#[test]
fn auth_source_from_saved_oauth_when_env_absent() {
    let _guard = env_lock();
    let config_home = temp_config_home();
    std::env::set_var("ZO_CONFIG_HOME", &config_home);
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    std::env::remove_var("ANTHROPIC_API_KEY");
    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "saved-access-token".to_string(),
        refresh_token: Some("refresh".to_string()),
        expires_at: Some(now_unix_timestamp() + 300),
        scopes: vec!["scope:a".to_string()],
    })
    .expect("save oauth credentials");

    let auth = AuthSource::from_env_or_saved().expect("saved auth");
    assert_eq!(auth.bearer_token(), Some("saved-access-token"));

    clear_oauth_credentials().expect("clear credentials");
    std::env::remove_var("ZO_CONFIG_HOME");
    cleanup_temp_config_home(&config_home);
}

#[test]
fn oauth_token_expiry_uses_expires_at_timestamp() {
    // Already past → expired.
    assert!(oauth_token_is_expired(&OAuthTokenSet {
        access_token: "access-token".to_string(),
        refresh_token: None,
        expires_at: Some(1),
        scopes: Vec::new(),
    }));
    // Comfortably beyond the refresh buffer → still valid.
    assert!(!oauth_token_is_expired(&OAuthTokenSet {
        access_token: "access-token".to_string(),
        refresh_token: None,
        expires_at: Some(now_unix_timestamp() + 300),
        scopes: Vec::new(),
    }));
    // Inside the refresh buffer → treated as expired so we refresh early
    // rather than send a token that lapses in flight (clock skew / 401).
    assert!(oauth_token_is_expired(&OAuthTokenSet {
        access_token: "access-token".to_string(),
        refresh_token: None,
        expires_at: Some(now_unix_timestamp() + 30),
        scopes: Vec::new(),
    }));
}

#[test]
fn resolve_saved_oauth_token_refreshes_expired_credentials() {
    let _guard = env_lock();
    let config_home = temp_config_home();
    std::env::set_var("ZO_CONFIG_HOME", &config_home);
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    std::env::remove_var("ANTHROPIC_API_KEY");
    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "expired-access-token".to_string(),
        refresh_token: Some("refresh-token".to_string()),
        expires_at: Some(1),
        scopes: vec!["scope:a".to_string()],
    })
    .expect("save expired oauth credentials");

    let resolved = resolve_saved_oauth_token_set_with(
        &sample_oauth_config("https://console.test/oauth/token".to_string()),
        OAuthTokenSet {
            access_token: "expired-access-token".to_string(),
            refresh_token: Some("refresh-token".to_string()),
            expires_at: Some(1),
            scopes: vec!["scope:a".to_string()],
        },
        true,
        |_config, request| {
            assert_eq!(request.refresh_token, "refresh-token");
            Ok(OAuthTokenSet {
                access_token: "refreshed-token".to_string(),
                refresh_token: Some("fresh-refresh".to_string()),
                expires_at: Some(9_999_999_999),
                scopes: request.scopes,
            })
        },
    )
    .expect("resolve refreshed token");
    assert_eq!(resolved.access_token, "refreshed-token");
    let stored = crate::oauth_store::load_oauth_credentials()
        .expect("load stored credentials")
        .expect("stored token set");
    assert_eq!(stored.access_token, "refreshed-token");

    clear_oauth_credentials().expect("clear credentials");
    std::env::remove_var("ZO_CONFIG_HOME");
    cleanup_temp_config_home(&config_home);
}

/// A refresh token the endpoint has already rejected can never mint another
/// access token — the rotating family moved on. Retrying it spent a doomed
/// round-trip on every credential resolution, i.e. once per turn for the whole
/// session, and each one printed the same unactionable 400.
#[test]
fn a_rejected_refresh_branch_is_not_spent_again() {
    let _guard = env_lock();
    // Whole-store isolation: a refused refresh reads the saved file again
    // (t-11045), and that read must never reach the machine's own `~/.zo`.
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let config = sample_oauth_config("https://console.test/oauth/token".to_string());
    let expired = || OAuthTokenSet {
        access_token: "expired-access-token".to_string(),
        refresh_token: Some("superseded-branch".to_string()),
        expires_at: Some(1),
        scopes: vec!["scope:a".to_string()],
    };
    let invalid_grant = || ApiError::Api {
        status: reqwest::StatusCode::BAD_REQUEST,
        error_type: None,
        message: None,
        body: r#"{"error": "invalid_grant", "error_description": "Refresh token not found or invalid"}"#
            .to_string(),
        retryable: false,
        retry_after: None,
    };

    let first =
        resolve_saved_oauth_token_set_with(&config, expired(), true, |_config, _request| {
            Err(invalid_grant())
        })
        .expect_err("a rejected grant fails the resolution");
    assert!(
        matches!(first, ApiError::Api { status, .. } if status.as_u16() == 400),
        "the first attempt surfaces the endpoint's own answer: {first}"
    );

    // Second attempt: the closure must never run.
    let second = resolve_saved_oauth_token_set_with(&config, expired(), true, |_config, _request| {
        panic!("a retired branch must not reach the token endpoint again")
    })
    .expect_err("a retired branch still fails, just without the round-trip");
    match &second {
        ApiError::Auth(message) => assert_names_a_real_way_back(message),
        other => panic!("the failure has to name the way out: {other}"),
    }

    // A different token is a different branch: a fresh sign-in is never blocked
    // by the death of the one it replaced.
    let fresh = OAuthTokenSet {
        refresh_token: Some("freshly-signed-in".to_string()),
        ..expired()
    };
    let resolved = resolve_saved_oauth_token_set_with(&config, fresh, true, |_config, request| {
        assert_eq!(request.refresh_token, "freshly-signed-in");
        Ok(OAuthTokenSet {
            access_token: "new-access-token".to_string(),
            refresh_token: Some("rotated".to_string()),
            expires_at: Some(9_999_999_999),
            scopes: request.scopes,
        })
    })
    .expect("an unrelated branch refreshes normally");
    assert_eq!(resolved.access_token, "new-access-token");
}

/// An entry zo did not mint — the copy of a Claude Code login zo filed under
/// its own key until t-11045 — is read while its access token lasts, and its
/// refresh token, which belongs to the tool it was copied from, is never spent.
#[test]
fn a_saved_copy_is_read_while_it_lasts_and_never_refreshed() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let config = sample_oauth_config("https://console.test/oauth/token".to_string());
    let copy = |expires_at| OAuthTokenSet {
        access_token: "copied-access".to_string(),
        refresh_token: Some("copied-tools-branch".to_string()),
        expires_at: Some(expires_at),
        scopes: vec!["user:inference".to_string()],
    };

    let lasting = resolve_saved_oauth_token_set_with(
        &config,
        copy(now_unix_timestamp() + 3_600),
        false,
        |_config, _request| panic!("a copy that still lasts needs no refresh"),
    )
    .expect("a copy is read while it lasts");
    assert_eq!(lasting.access_token, "copied-access");

    let error = resolve_saved_oauth_token_set_with(&config, copy(1), false, |_config, _request| {
        panic!("zo spent the refresh token of a login it copied")
    })
    .expect_err("an expired copy is not renewed by zo");
    match error {
        ApiError::Auth(message) => {
            assert!(message.contains("copy"), "{message}");
            assert_names_a_real_way_back(&message);
        }
        other => panic!("expected the copy's refusal, got {other:?}"),
    }
}

/// The mark rides with zo's own login through zo's refresh of it, so the next
/// lapse is zo's to refresh too; an entry saved without it reads as a copy.
#[test]
fn zo_keeps_the_mark_on_the_login_it_minted() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let config = sample_oauth_config("https://console.test/oauth/token".to_string());
    crate::oauth_store::save_zo_minted_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "zo-access".to_string(),
        refresh_token: Some("zo-branch".to_string()),
        expires_at: Some(1),
        scopes: vec!["user:inference".to_string()],
    })
    .expect("zo's own sign-in");
    let (saved, minted) = crate::oauth_store::load_oauth_login()
        .expect("read the saved login")
        .expect("a saved login");
    assert!(minted, "zo's own sign-in carries the mark");

    resolve_saved_oauth_token_set_with(
        &config,
        OAuthTokenSet {
            access_token: saved.access_token,
            refresh_token: saved.refresh_token,
            expires_at: saved.expires_at,
            scopes: saved.scopes,
        },
        minted,
        |_config, _request| {
            Ok(OAuthTokenSet {
                access_token: "zo-access-next".to_string(),
                refresh_token: Some("zo-branch-next".to_string()),
                expires_at: Some(now_unix_timestamp() + 3_600),
                scopes: vec!["user:inference".to_string()],
            })
        },
    )
    .expect("zo refreshes its own login");
    let (_, minted) = crate::oauth_store::load_oauth_login()
        .expect("read the saved login")
        .expect("a saved login");
    assert!(minted, "zo's refresh dropped the mark from its own login");

    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "copied".to_string(),
        refresh_token: Some("copied-branch".to_string()),
        expires_at: Some(1),
        scopes: Vec::new(),
    })
    .expect("an unmarked entry");
    let (_, minted) = crate::oauth_store::load_oauth_login()
        .expect("read the saved login")
        .expect("a saved login");
    assert!(!minted, "an entry saved without the mark read as zo's own");
}

/// The endpoint takes the refresh token with its answer, so a renewal is not over,
/// and zo does not end, before the next one is in its file.
#[test]
fn a_claude_login_of_zo_is_being_renewed_until_it_is_in_its_file() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let config = sample_oauth_config("https://console.test/oauth/token".to_string());
    let login = |access: &str, refresh: &str, expires_at| OAuthTokenSet {
        access_token: access.to_string(),
        refresh_token: Some(refresh.to_string()),
        expires_at: Some(expires_at),
        scopes: vec!["user:inference".to_string()],
    };
    let expired = login("old", "works-once", 1);
    let renewed = login("new", "the-next", now_unix_timestamp() + 3_600);

    let left = crate::oauth_store::file_after_a_renewal(move |answered| {
        resolve_saved_oauth_token_set_with(&config, expired, true, |_config, _request| {
            answered();
            Ok(renewed)
        })
        .is_ok()
    });

    assert!(left.contains("the-next"), "{left}");
}

/// Every zo process shares the saved-login file, so a refused refresh can be a
/// race another zo process won a moment ago, saving the next branch. The
/// loser reads the file again and takes that copy once instead of dropping the
/// login (t-11045) — nothing written, nothing refreshed a second time.
#[test]
fn a_refresh_lost_to_another_zo_process_takes_its_newer_copy() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let config = sample_oauth_config("https://console.test/oauth/token".to_string());
    let spent = OAuthTokenSet {
        access_token: "lapsed-access".to_string(),
        refresh_token: Some("branch-both-spent".to_string()),
        expires_at: Some(1),
        scopes: vec!["user:inference".to_string()],
    };
    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: spent.access_token.clone(),
        refresh_token: spent.refresh_token.clone(),
        expires_at: spent.expires_at,
        scopes: spent.scopes.clone(),
    })
    .expect("seed the shared saved login");

    let mut refreshes = 0;
    let resolved = resolve_saved_oauth_token_set_with(&config, spent, true, |_config, _request| {
        refreshes += 1;
        // The other zo process got there first: it spent the branch and
        // saved the next one, so this one's attempt is refused.
        save_oauth_credentials(&core_types::OAuthTokenSet {
            access_token: "winner-access".to_string(),
            refresh_token: Some("winner-branch".to_string()),
            expires_at: Some(now_unix_timestamp() + 3_600),
            scopes: vec!["user:inference".to_string()],
        })
        .expect("the winner saves its branch");
        Err(ApiError::Api {
            status: reqwest::StatusCode::BAD_REQUEST,
            error_type: None,
            message: None,
            body: r#"{"error": "invalid_grant", "error_description": "Refresh token not found or invalid"}"#
                .to_string(),
            retryable: false,
            retry_after: None,
        })
    })
    .expect("a race lost is not a login lost");
    assert_eq!(resolved.access_token, "winner-access");
    assert_eq!(resolved.refresh_token.as_deref(), Some("winner-branch"));
    assert_eq!(refreshes, 1, "the endpoint is asked once, never again for the winner's copy");
}

#[test]
fn resolve_startup_auth_source_uses_saved_oauth_without_loading_config() {
    let _guard = env_lock();
    let config_home = temp_config_home();
    std::env::set_var("ZO_CONFIG_HOME", &config_home);
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    std::env::remove_var("ANTHROPIC_API_KEY");
    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "saved-access-token".to_string(),
        refresh_token: Some("refresh".to_string()),
        expires_at: Some(now_unix_timestamp() + 300),
        scopes: vec!["scope:a".to_string()],
    })
    .expect("save oauth credentials");

    let auth = resolve_startup_auth_source(|| panic!("config should not be loaded"))
        .expect("startup auth");
    assert_eq!(auth.bearer_token(), Some("saved-access-token"));

    clear_oauth_credentials().expect("clear credentials");
    std::env::remove_var("ZO_CONFIG_HOME");
    cleanup_temp_config_home(&config_home);
}

#[test]
fn resolve_startup_auth_source_errors_when_refreshable_token_lacks_config() {
    let _guard = env_lock();
    let config_home = temp_config_home();
    std::env::set_var("ZO_CONFIG_HOME", &config_home);
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    std::env::remove_var("ANTHROPIC_API_KEY");
    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "expired-access-token".to_string(),
        refresh_token: Some("refresh-token".to_string()),
        expires_at: Some(1),
        scopes: vec!["scope:a".to_string()],
    })
    .expect("save expired oauth credentials");

    let error = resolve_startup_auth_source(|| Ok(None)).expect_err("missing config should error");
    assert!(
        matches!(error, crate::error::ApiError::Auth(message) if message.contains("runtime OAuth config is missing"))
    );

    let stored = crate::oauth_store::load_oauth_credentials()
        .expect("load stored credentials")
        .expect("stored token set");
    assert_eq!(stored.access_token, "expired-access-token");
    assert_eq!(stored.refresh_token.as_deref(), Some("refresh-token"));

    clear_oauth_credentials().expect("clear credentials");
    std::env::remove_var("ZO_CONFIG_HOME");
    cleanup_temp_config_home(&config_home);
}

#[test]
fn resolve_saved_oauth_token_preserves_refresh_token_when_refresh_response_omits_it() {
    let _guard = env_lock();
    let config_home = temp_config_home();
    std::env::set_var("ZO_CONFIG_HOME", &config_home);
    std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    std::env::remove_var("ANTHROPIC_API_KEY");
    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "expired-access-token".to_string(),
        refresh_token: Some("refresh-token".to_string()),
        expires_at: Some(1),
        scopes: vec!["scope:a".to_string()],
    })
    .expect("save expired oauth credentials");

    let resolved = resolve_saved_oauth_token_set_with(
        &sample_oauth_config("https://console.test/oauth/token".to_string()),
        OAuthTokenSet {
            access_token: "expired-access-token".to_string(),
            refresh_token: Some("refresh-token".to_string()),
            expires_at: Some(1),
            scopes: vec!["scope:a".to_string()],
        },
        true,
        |_config, request| {
            assert_eq!(request.refresh_token, "refresh-token");
            Ok(OAuthTokenSet {
                access_token: "refreshed-token".to_string(),
                refresh_token: None,
                expires_at: Some(9_999_999_999),
                scopes: request.scopes,
            })
        },
    )
    .expect("resolve refreshed token");
    assert_eq!(resolved.access_token, "refreshed-token");
    assert_eq!(resolved.refresh_token.as_deref(), Some("refresh-token"));
    let stored = crate::oauth_store::load_oauth_credentials()
        .expect("load stored credentials")
        .expect("stored token set");
    assert_eq!(stored.refresh_token.as_deref(), Some("refresh-token"));

    clear_oauth_credentials().expect("clear credentials");
    std::env::remove_var("ZO_CONFIG_HOME");
    cleanup_temp_config_home(&config_home);
}

#[test]
fn message_request_stream_helper_sets_stream_true() {
    let request = MessageRequest {
        model: "claude-opus-4-6".to_string(),
        max_tokens: 64,
        messages: vec![],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
    };

    assert!(request.with_streaming().stream);
}

#[test]
fn backoff_doubles_until_maximum() {
    let client = AnthropicClient::new("test-key").with_retry_policy(
        3,
        Duration::from_millis(100),
        Duration::from_millis(250),
    );
    // Jitter band is [0.5x, 1.5x), so a 100ms base falls in [50ms, 150ms),
    // 200ms in [100ms, 300ms), and 250ms (max-capped) in [125ms, 375ms).
    // Sample many times — a single draw can land anywhere in the band.
    for _ in 0..32 {
        let a1 = client.backoff_for_attempt(1).expect("attempt 1");
        assert!(
            a1 >= Duration::from_millis(50) && a1 < Duration::from_millis(150),
            "attempt 1 out of band: {a1:?}"
        );
        let a2 = client.backoff_for_attempt(2).expect("attempt 2");
        assert!(
            a2 >= Duration::from_millis(100) && a2 < Duration::from_millis(300),
            "attempt 2 out of band: {a2:?}"
        );
        let a3 = client.backoff_for_attempt(3).expect("attempt 3");
        assert!(
            a3 >= Duration::from_millis(125) && a3 < Duration::from_millis(375),
            "attempt 3 out of band: {a3:?}"
        );
    }
}

#[test]
fn retryable_statuses_are_detected() {
    assert!(super::is_retryable_status(
        reqwest::StatusCode::TOO_MANY_REQUESTS
    ));
    assert!(super::is_retryable_status(
        reqwest::StatusCode::INTERNAL_SERVER_ERROR
    ));
    // 529 `overloaded_error` is Anthropic's transient overload signal and MUST
    // be retried like the official SDK does — the old fixed 5xx whitelist
    // dropped it, surfacing the overload to the user.
    assert!(super::is_retryable_status(
        reqwest::StatusCode::from_u16(529).unwrap()
    ));
    // Other 5xx the old whitelist omitted are now retryable too.
    assert!(super::is_retryable_status(
        reqwest::StatusCode::NOT_IMPLEMENTED // 501
    ));
    assert!(super::is_retryable_status(
        reqwest::StatusCode::REQUEST_TIMEOUT // 408
    ));
    assert!(super::is_retryable_status(reqwest::StatusCode::CONFLICT)); // 409
    // Client errors other than 408/409/429 must still fail fast.
    assert!(!super::is_retryable_status(
        reqwest::StatusCode::UNAUTHORIZED
    ));
    assert!(!super::is_retryable_status(
        reqwest::StatusCode::BAD_REQUEST
    ));
}

#[test]
fn tool_delta_variant_round_trips() {
    let delta = ContentBlockDelta::InputJsonDelta {
        partial_json: "{\"city\":\"Paris\"}".to_string(),
    };
    let encoded = serde_json::to_string(&delta).expect("delta should serialize");
    let decoded: ContentBlockDelta =
        serde_json::from_str(&encoded).expect("delta should deserialize");
    assert_eq!(decoded, delta);
}

#[test]
fn request_id_uses_primary_or_fallback_header() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(REQUEST_ID_HEADER, "req_primary".parse().expect("header"));
    assert_eq!(
        super::request_id_from_headers(&headers).as_deref(),
        Some("req_primary")
    );

    headers.clear();
    headers.insert(
        ALT_REQUEST_ID_HEADER,
        "req_fallback".parse().expect("header"),
    );
    assert_eq!(
        super::request_id_from_headers(&headers).as_deref(),
        Some("req_fallback")
    );
}

#[test]
fn auth_source_applies_headers() {
    let auth = AuthSource::ApiKeyAndBearer {
        api_key: "test-key".to_string(),
        bearer_token: "proxy-token".to_string(),
    };
    let request = auth
        .apply(reqwest::Client::new().post("https://example.test"))
        .build()
        .expect("request build");
    let headers = request.headers();
    assert_eq!(
        headers.get("x-api-key").and_then(|v| v.to_str().ok()),
        Some("test-key")
    );
    assert_eq!(
        headers.get("authorization").and_then(|v| v.to_str().ok()),
        Some("Bearer proxy-token")
    );
}

#[test]
fn parse_rfc3339_to_unix_known_values() {
    use super::parse_rfc3339_to_unix;
    assert_eq!(parse_rfc3339_to_unix("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_rfc3339_to_unix("2000-01-01T00:00:00Z"),
        Some(946_684_800)
    );
    assert_eq!(parse_rfc3339_to_unix("nonsense"), None);
}

#[test]
fn parse_reset_accepts_unix_and_rfc3339() {
    use super::parse_reset_to_unix;
    assert_eq!(parse_reset_to_unix("1769904000"), Some(1_769_904_000));
    assert_eq!(
        parse_reset_to_unix("2000-01-01T00:00:00Z"),
        Some(946_684_800)
    );
}

#[test]
fn ratelimit_from_headers_parses_unified_windows() {
    use super::ratelimit_from_headers;
    use core_types::RateLimitWindowKind;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "anthropic-ratelimit-unified-5h-utilization",
        "0.68".parse().unwrap(),
    );
    headers.insert(
        "anthropic-ratelimit-unified-7d-utilization",
        "0.41".parse().unwrap(),
    );
    headers.insert(
        "anthropic-ratelimit-unified-representative-claim",
        "five_hour".parse().unwrap(),
    );
    let snap = ratelimit_from_headers(&headers).expect("unified headers present");
    assert_eq!(snap.five_hour.unwrap().used_percent(), 68);
    assert_eq!(snap.seven_day.unwrap().used_percent(), 41);
    assert_eq!(snap.representative, Some(RateLimitWindowKind::FiveHour));
}

#[test]
fn ratelimit_from_headers_none_for_api_key() {
    use super::ratelimit_from_headers;
    // API-key responses carry no unified headers → no gauge.
    let headers = reqwest::header::HeaderMap::new();
    assert!(ratelimit_from_headers(&headers).is_none());
}

#[test]
fn set_auth_swaps_bearer_in_place() {
    // Mid-session OAuth refresh path: a long-lived client must adopt a fresh
    // bearer without being rebuilt. set_auth mutates only the auth field.
    let mut client = AnthropicClient::from_auth(AuthSource::BearerToken("stale-token".into()));
    assert_eq!(client.auth_source().bearer_token(), Some("stale-token"));

    client.set_auth(AuthSource::BearerToken("refreshed-token".into()));
    assert_eq!(client.auth_source().bearer_token(), Some("refreshed-token"));
}

#[test]
fn oauth_token_response_translates_scope_string_and_expires_in() {
    // The real Anthropic token endpoint returns `scope` (space-separated) and
    // `expires_in` (relative seconds). Before the shim these were dropped and
    // the saved token had empty scopes / null expiry — the root cause of the
    // 403 `does not meet scope requirement` after `zo login`.
    let raw: super::OAuthTokenResponse = serde_json::from_str(
        r#"{"access_token":"at","refresh_token":"rt","expires_in":3600,"scope":"user:profile user:inference"}"#,
    )
    .expect("token response should parse");
    let token = raw.into_token_set(1000);
    assert_eq!(token.access_token, "at");
    assert_eq!(token.refresh_token.as_deref(), Some("rt"));
    assert_eq!(token.expires_at, Some(4600));
    assert_eq!(
        token.scopes,
        vec!["user:profile".to_string(), "user:inference".to_string()]
    );
}

#[test]
fn oauth_token_response_prefers_absolute_expiry_and_array_scopes() {
    // Defensive: if the server ever sends an absolute `expires_at` or an array
    // `scopes`, honor those over the relative/string forms.
    let raw: super::OAuthTokenResponse = serde_json::from_str(
        r#"{"access_token":"at","expires_at":9999,"expires_in":10,"scopes":["a","b"],"scope":"ignored"}"#,
    )
    .expect("token response should parse");
    let token = raw.into_token_set(1000);
    assert_eq!(token.expires_at, Some(9999));
    assert_eq!(token.scopes, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn oauth_token_response_handles_missing_optional_fields() {
    let raw: super::OAuthTokenResponse =
        serde_json::from_str(r#"{"access_token":"only"}"#).expect("token response should parse");
    let token = raw.into_token_set(1000);
    assert_eq!(token.access_token, "only");
    assert_eq!(token.refresh_token, None);
    assert_eq!(token.expires_at, None);
    assert!(token.scopes.is_empty());
}

// ---------------------------------------------------------------------------
// Mid-stream restart (L1): a pre-commit stall transparently re-opens the
// request; a post-commit stall must propagate (no duplicate output).
// ---------------------------------------------------------------------------

/// Env override key for the per-chunk idle budget (shared across providers).
const IDLE_ENV: &str = super::super::STREAM_IDLE_TIMEOUT_ENV;

fn streaming_request() -> MessageRequest {
    MessageRequest {
        model: "claude-opus-4-6".to_string(),
        max_tokens: 64,
        messages: vec![InputMessage::user_text("hi")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: None,
    }
}

/// A refresh that will never send must not keep its request alive for the
/// rest of the TTL. This runtime runs only this test and its refresh timers.
#[tokio::test]
async fn only_the_latest_prefix_waits_for_idle_refresh() {
    let client = AnthropicClient::from_auth(AuthSource::None)
        .with_idle_refresh_every(Duration::from_secs(270), 1);
    let mut request = streaming_request();
    request.messages[0].content = vec![InputContentBlock::Text {
        text: "cached".to_string(),
        cache_control: Some(crate::CacheControl::ephemeral()),
    }];
    let marked = std::sync::Arc::new(request);
    let metrics = tokio::runtime::Handle::current().metrics();
    let before = metrics.num_alive_tasks();
    for _ in 0..32 {
        client.clone().schedule_idle_refresh(&marked, tokio::time::Instant::now(), SystemTime::now());
        tokio::task::yield_now().await;
    }
    assert_eq!(metrics.num_alive_tasks(), before + 1, "superseded timers still own old requests");

    let unmarked = std::sync::Arc::new(streaming_request());
    client.schedule_idle_refresh(&unmarked, tokio::time::Instant::now(), SystemTime::now());
    tokio::task::yield_now().await;
    assert_eq!(metrics.num_alive_tasks(), before, "a request with no marker retires the last timer too");

    client.schedule_idle_refresh(&marked, tokio::time::Instant::now(), SystemTime::now());
    drop(client);
    tokio::task::yield_now().await;
    assert_eq!(metrics.num_alive_tasks(), before, "a retired client must not keep refreshing itself");
}

#[tokio::test]
async fn unauthenticated_client_warmup_does_not_touch_network() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local listener");
    let addr = listener.local_addr().expect("listener addr");
    let client = AnthropicClient::from_auth(AuthSource::None).with_base_url(format!("http://{addr}"));

    client.warm_connection().await;

    let accepted = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
    assert!(accepted.is_err(), "unauthenticated warmup opened a connection");
}



/// The words a missing Claude login is met with name a way back this build
/// has: the window's account row or the account's own CLI — never a
/// `/login` or a `zo login`, which this build does not have (t-11045).
fn assert_names_a_real_way_back(message: &str) {
    assert!(
        message.contains("Settings › Claude accounts") && message.contains("`claude`"),
        "{message}"
    );
    assert!(
        !message.contains("/login") && !message.contains("zo login"),
        "a command this build does not have: {message}"
    );
}

#[tokio::test]
async fn unauthenticated_client_blocks_send_locally_before_external_network() {
    let request = streaming_request();
    let client = AnthropicClient::from_auth(AuthSource::None)
        .with_base_url("https://api.anthropic.com");

    let error = client
        .send_message(&request)
        .await
        .expect_err("missing auth should fail locally");

    match error {
        ApiError::Auth(message) => assert_names_a_real_way_back(&message),
        other => panic!("expected local auth error, got {other:?}"),
    }
}

/// A turn that waits for a Claude login (t-11045) knows the refusal by value:
/// the local "no login" refusal is one, a server 401 or another auth error is
/// not.
#[tokio::test]
async fn a_missing_claude_login_is_known_by_its_refusal() {
    let client = AnthropicClient::from_auth(AuthSource::None)
        .with_base_url("https://api.anthropic.com");
    let refused = client
        .send_message(&streaming_request())
        .await
        .expect_err("no login");
    assert!(super::is_missing_claude_login(&refused), "{refused}");
    assert!(!super::is_missing_claude_login(&ApiError::Auth(
        "a different auth failure".to_string()
    )));
    assert!(!super::is_missing_claude_login(&ApiError::Api {
        status: reqwest::StatusCode::UNAUTHORIZED,
        error_type: None,
        message: None,
        body: String::new(),
        retryable: false,
        retry_after: None,
    }));
}

#[tokio::test]
async fn unauthenticated_client_blocks_stream_locally_before_external_network() {
    let request = streaming_request();
    let client = AnthropicClient::from_auth(AuthSource::None)
        .with_base_url("https://api.anthropic.com");

    let error = client
        .stream_message(&request)
        .await
        .expect_err("missing auth should fail locally");

    match error {
        ApiError::Auth(message) => assert_names_a_real_way_back(&message),
        other => panic!("expected local auth error, got {other:?}"),
    }
}

/// Foreground visibility regression: rate-limit retries can happen while
/// establishing the stream, before a `MessageStream` exists. The retry notice
/// callback fires immediately before the sleep so the TUI can render
/// "rate limited; retrying..." instead of looking frozen.
#[tokio::test]
async fn retry_notice_fires_before_stream_establish_sleep() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        // First request: 429 with a tiny Retry-After so the test is fast.
        let (mut first, _) = listener.accept().await.unwrap();
        let mut scratch = [0u8; 2048];
        let _ = first.read(&mut scratch).await;
        let first_body = b"{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"slow down\"},\"type\":\"error\"}";
        let first_head = format!(
            "HTTP/1.1 429 Too Many Requests\r\nconnection: close\r\nretry-after: 0\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
            first_body.len()
        );
        first.write_all(first_head.as_bytes()).await.unwrap();
        first.write_all(first_body).await.unwrap();
        first.flush().await.unwrap();
        first.shutdown().await.unwrap();

        // Second request: open a minimal successful stream.
        let (mut second, _) = listener.accept().await.unwrap();
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-opus-4-6\"}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        second.write_all(head.as_bytes()).await.unwrap();
        second.write_all(body.as_bytes()).await.unwrap();
        second.flush().await.unwrap();
        second.shutdown().await.unwrap();
    });

    let notices = Arc::new(Mutex::new(Vec::new()));
    let seen = notices.clone();
    let client = AnthropicClient::new("token")
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(1, Duration::from_millis(1), Duration::from_millis(5))
        .with_retry_notice_callback(move |notice| {
            seen.lock().unwrap().push((
                notice.attempt,
                notice.max_attempts,
                core_types::retry_signal::retry_notice_label(&notice.error),
                notice.delay,
            ));
        });

    let stream = client
        .stream_message(&streaming_request())
        .await
        .expect("second request succeeds");
    drop(stream);
    server.await.unwrap();

    let notices = notices.lock().unwrap();
    assert_eq!(notices.len(), 1, "one 429 retry notice");
    assert_eq!(notices[0].0, 1);
    assert_eq!(notices[0].1, 2);
    // The notice carries the flattened error and the renderer labels it through
    // the shared classifier, so the row can name the exact wall — a 429 here, a
    // "provider overloaded" for a 529 — instead of the old boolean's two buckets.
    assert_eq!(notices[0].2, "rate limited");
}

#[tokio::test]
async fn fallback_ready_client_returns_first_rate_limit_without_inner_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let server_hits = hits.clone();
    let server = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, Ordering::SeqCst);
        let mut scratch = [0u8; 2048];
        let _ = first.read(&mut scratch).await;
        let body = b"{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"slow down\"},\"type\":\"error\"}";
        let head = format!(
            "HTTP/1.1 429 Too Many Requests\r\nconnection: close\r\nretry-after: 0\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        first.write_all(head.as_bytes()).await.unwrap();
        first.write_all(body).await.unwrap();
        first.flush().await.unwrap();
        first.shutdown().await.unwrap();

        // A broken fail-fast policy reaches this second request and succeeds,
        // making the test fail sharply instead of hanging on an empty listener.
        if let Ok(Ok((mut second, _))) = tokio::time::timeout(
            Duration::from_millis(200),
            listener.accept(),
        )
        .await
        {
            server_hits.fetch_add(1, Ordering::SeqCst);
            let _ = second.read(&mut scratch).await;
            let stream_body = concat!(
                "event: message_start\n",
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-opus-4-6\"}}\n\n",
                "event: message_stop\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            );
            let stream_head = format!(
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
                stream_body.len()
            );
            second.write_all(stream_head.as_bytes()).await.unwrap();
            second.write_all(stream_body.as_bytes()).await.unwrap();
            second.flush().await.unwrap();
        }
    });

    let client = AnthropicClient::new("token")
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(1, Duration::from_millis(1), Duration::from_millis(5))
        .with_rate_limit_fail_fast();
    let error = client
        .stream_message(&streaming_request())
        .await
        .expect_err("fallback-ready client must expose the first 429");
    server.await.unwrap();

    assert!(error.is_rate_limit());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

/// RAII env-var guard: restores the prior value on drop, even on a panicking
/// `.await`/assertion, so a failing test can never leak `IDLE_ENV` into the
/// next env test (`stream_idle_timeout_defaults_and_env_override`, which reads
/// the same var). Mirrors the per-test-module guards in `mod.rs`/`client.rs`.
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

#[test]
fn claude_config_credentials_are_reported_as_a_managed_file() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let managed = tempfile::tempdir().expect("managed Claude home");
    std::fs::write(
        managed.path().join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"managed-token","scopes":["user:inference"]}}"#,
    )
    .expect("managed credentials");
    let _claude_home = EnvVarGuard::set(
        "CLAUDE_CONFIG_DIR",
        Some(managed.path().to_str().expect("utf8 managed home")),
    );
    let _disable_keychain = EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1"));
    super::keychain::invalidate_claude_code_keychain_cache();

    let resolved = super::resolve_claude_auth_fresh_detailed().expect("managed auth");

    assert_eq!(resolved.origin, super::ClaudeAuthOrigin::ManagedFile);
    assert_eq!(resolved.auth.bearer_token(), Some("managed-token"));
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;

    let mut request = Vec::new();
    let mut scratch = [0u8; 2048];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut scratch))
            .await
            .expect("request read timed out")
            .expect("read request");
        assert!(read > 0, "connection closed before request completed");
        request.extend_from_slice(&scratch[..read]);

        let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let headers = std::str::from_utf8(&request[..header_end]).expect("request headers utf8");
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("content-length"))
            })
            .unwrap_or(0);
        if request.len() >= header_end + 4 + content_length {
            return String::from_utf8(request).expect("request utf8");
        }
    }
}

/// An EOF-terminated final SSE frame must take the same observation path as a
/// normally delimited frame so usage is not lost.
#[tokio::test]
async fn eof_buffered_message_delta_is_observed() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.expect("stream request");
        let _ = read_http_request(&mut connection).await;
        let body = concat!(
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",",
            "\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},",
            "\"usage\":{\"input_tokens\":7,\"output_tokens\":3},",
            "\"context_management\":{\"applied_edits\":[{",
            "\"type\":\"clear_tool_uses_20250919\",",
            "\"cleared_tool_uses\":2,\"cleared_input_tokens\":21000}]}}"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        connection.write_all(head.as_bytes()).await.expect("write head");
        connection.write_all(body.as_bytes()).await.expect("write body");
        connection.shutdown().await.expect("close connection");
    });

    let client = AnthropicClient::new("token").with_base_url(format!("http://{addr}"));
    let request = streaming_request();
    let mut stream = client.stream_message(&request).await.expect("open stream");

    let event = stream
        .next_event()
        .await
        .expect("read final frame")
        .expect("message delta");
    let StreamEvent::MessageDelta(delta) = event else {
        panic!("expected message delta");
    };
    let context_management = delta.context_management.expect("applied edits");
    assert_eq!(context_management.cleared_input_tokens(), 21_000);
    assert_eq!(
        stream.latest_usage,
        Some(crate::types::Usage {
            input_tokens: 7,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
            output_tokens: 3,
            output_tokens_details: None,
            cache_creation: None,
        }),
        "EOF frame must pass through observe_event"
    );
    assert!(stream.next_event().await.expect("clean EOF").is_none());
    server.await.expect("server task");
}

/// End-to-end proof that a pre-commit stall recovers over a real socket: the
/// mock server's first connection sends only headers then goes silent, and the
/// second serves a full SSE turn. With a sub-second idle budget the stream must
/// idle out, re-open the request, and yield the recovered text — once, no error.
// `#[tokio::test]` is single-threaded, so holding the env lock across `.await`
// only serialises the process-global idle-timeout var against other env tests —
// it cannot deadlock the executor.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn stalled_precommit_stream_restarts_and_recovers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        // Connection 1: headers, then stall (no body) → forces a pre-commit idle
        // timeout. Held open long enough to outlast the 300ms idle budget.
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

        // Connection 2 (the restart): a complete SSE turn with content-length so
        // the body ends cleanly.
        let (mut second, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = second.read(&mut scratch).await;
        let body = concat!(
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"recovered\"}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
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

    let _idle = EnvVarGuard::set(IDLE_ENV, Some("300"));
    let client = AnthropicClient::new("token")
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(3, Duration::from_millis(10), Duration::from_millis(50));

    let request = streaming_request();
    let mut stream = client.stream_message(&request).await.expect("open stream");

    let mut text = String::new();
    while let Some(event) = stream.next_event().await.expect("no error after restart") {
        if let StreamEvent::ContentBlockDelta(delta) = &event {
            if let ContentBlockDelta::TextDelta { text: chunk } = &delta.delta {
                text.push_str(chunk);
            }
        }
    }
    server.await.unwrap();

    assert_eq!(
        text, "recovered",
        "recovered turn must stream after restart"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "server hit exactly twice: the stalled attempt + the restart"
    );
}

/// The duplication-safety guarantee: once a non-empty text delta has been
/// surfaced (`committed`), a later idle stall must propagate as an error rather
/// than re-open the request (which would replay the already-seen text). The
/// server therefore sees exactly one connection.
// Single-threaded test; the env lock across `.await` only serialises env access.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn committed_stream_propagates_instead_of_restarting() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = hits.clone();

    let server = tokio::spawn(async move {
        // One connection only: headers + a real text delta (commits the turn),
        // then stall. A restart here would open a second connection — it must not.
        let (mut conn, _) = listener.accept().await.unwrap();
        server_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut scratch = [0u8; 1024];
        let _ = conn.read(&mut scratch).await;
        conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        conn.write_all(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
        )
        .await
        .unwrap();
        conn.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    });

    let _idle = EnvVarGuard::set(IDLE_ENV, Some("300"));
    let client = AnthropicClient::new("token")
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(3, Duration::from_millis(10), Duration::from_millis(50));

    let request = streaming_request();
    let mut stream = client.stream_message(&request).await.expect("open stream");

    // First event is the committing text delta.
    let first = stream
        .next_event()
        .await
        .expect("first event ok")
        .expect("a text delta");
    match first {
        StreamEvent::ContentBlockDelta(delta) => match delta.delta {
            ContentBlockDelta::TextDelta { text } => assert_eq!(text, "partial"),
            other => panic!("expected text delta, got {other:?}"),
        },
        other => panic!("expected content_block_delta, got {other:?}"),
    }
    // The post-commit stall must surface as the idle-timeout error itself, not a
    // silent restart and not some other fault — pinning the source guards against
    // a regression where the restart gate mis-fires and a different error leaks.
    let second = stream.next_event().await;
    assert!(
        matches!(
            &second,
            Err(crate::error::ApiError::StreamApi { error_type, .. })
                if error_type.as_deref() == Some("stream_idle_timeout")
        ),
        "post-commit idle must propagate as stream_idle_timeout, got {second:?}"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "committed turn must not re-open a second connection"
    );
    server.abort();
}

// --- Wire thinking/effort normalization (adaptive vs legacy) ---------------

use super::{normalize_thinking_for_wire, WireRequest};
use crate::types::{OutputConfig, ThinkingConfig};

fn req(model: &str, thinking: Option<ThinkingConfig>) -> MessageRequest {
    MessageRequest {
        model: model.to_string(),
        max_tokens: 1000,
        messages: vec![InputMessage::user_text("hi")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: true,
        thinking,
        output_config: None,
        effort: None,
    }
}

#[test]
fn adaptive_model_translates_budget_to_output_config_effort() {
    // An Opus 4.8 request carrying the 16k Xhigh-preset budget must go out as
    // output_config.effort + thinking:{type:"adaptive"}, with NO budget_tokens.
    // 16k is the CLI `Effort::Xhigh` budget, so it must reach the wire as
    // `xhigh` — not a tier low (the under-clocking bug this maps fixes).
    let request = req("claude-opus-4-8", Some(ThinkingConfig::enabled(16_000)));
    let normalized = normalize_thinking_for_wire(&request);

    let oc = normalized.output_config.as_ref().expect("effort set");
    assert_eq!(oc.effort.anthropic(), "xhigh"); // 16k Xhigh preset → xhigh
    let thinking = normalized.thinking.as_ref().expect("thinking kept");
    assert_eq!(thinking.kind, "adaptive");
    assert!(
        thinking.budget_tokens.is_none(),
        "no deprecated budget on wire"
    );
    // Opus opts into a *visible* summarized reasoning stream so a long thinking
    // pass shows live progress instead of the default `omitted` empty blocks.
    assert_eq!(thinking.display.as_deref(), Some("summarized"));

    // And the serialized JSON proves the wire shape.
    let body = serde_json::to_value(&normalized).unwrap();
    assert_eq!(body["output_config"]["effort"], "xhigh");
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert!(body["thinking"].get("budget_tokens").is_none());
    assert_eq!(body["thinking"]["display"], "summarized");
}

#[test]
fn max_preset_budget_reaches_wire_as_max_effort() {
    // The headline benchmark fix: a headless `ZO_EFFORT=max` threads the 24k
    // Max-preset budget into the request, and on an adaptive Opus model it must
    // reach the wire as output_config.effort="max" — not "high" (the old
    // under-clocking bug that lost the four-way benchmark).
    let request = req("claude-opus-4-8", Some(ThinkingConfig::enabled(24_000)));
    let normalized = normalize_thinking_for_wire(&request);
    let oc = normalized.output_config.as_ref().expect("effort set");
    assert_eq!(oc.effort.anthropic(), "max");
}

use super::strip_thinking_blocks_when_disabled;

fn assistant_with_thinking() -> InputMessage {
    InputMessage {
        role: "assistant".to_string(),
        content: vec![
            crate::types::InputContentBlock::Thinking {
                thinking: "reasoning".to_string(),
                signature: "sig".to_string(),
            },
            crate::types::InputContentBlock::Text {
                text: "answer".to_string(),
                cache_control: None,
            },
        ],
        thought_signature: None,
        reasoning_replay: None,
    }
}

#[test]
fn thinking_blocks_stripped_when_request_has_thinking_disabled() {
    // After `/effort off` the request carries thinking:None, but the replayed
    // history still holds a stored thinking block (convert_blocks lowered it
    // unconditionally). It must be dropped on the wire — a thinking block with no
    // thinking config on the request 400s and then wedges every following turn.
    let mut request = req("claude-opus-4-8", None);
    request.messages.push(assistant_with_thinking());

    let normalized = strip_thinking_blocks_when_disabled(WireRequest::from(&request));

    let assistant = normalized.messages.last().expect("assistant message");
    assert!(
        !assistant.content.iter().any(|block| matches!(
            block,
            crate::types::InputContentBlock::Thinking { .. }
                | crate::types::InputContentBlock::RedactedThinking { .. }
        )),
        "thinking block must be stripped when thinking is disabled"
    );
    // The real answer text survives the strip.
    assert!(assistant.content.iter().any(|block| matches!(
        block,
        crate::types::InputContentBlock::Text { text, .. } if text == "answer"
    )));
}

#[test]
fn thinking_blocks_kept_when_thinking_enabled() {
    // With thinking enabled the replayed block is valid (and required before a
    // tool_use), so it must be preserved verbatim and the request left un-cloned.
    let mut request = req("claude-opus-4-8", Some(ThinkingConfig::enabled(16_000)));
    request.messages.push(assistant_with_thinking());

    let normalized = strip_thinking_blocks_when_disabled(WireRequest::from(&request));

    let assistant = normalized.messages.last().expect("assistant message");
    assert!(
        assistant.content.iter().any(|block| matches!(
            block,
            crate::types::InputContentBlock::Thinking { signature, .. } if signature == "sig"
        )),
        "thinking block must survive when thinking is enabled"
    );
    assert!(
        matches!(normalized.messages, std::borrow::Cow::Borrowed(_)),
        "no clone when nothing is stripped"
    );
}

#[test]
fn reasoning_only_message_is_dropped_when_thinking_disabled() {
    // A reasoning-only assistant turn (thinking block, no text/tool_use — a
    // max_tokens/refusal edge) would be emptied to `content: []` by the strip.
    // An empty-content message is itself a 400, so it must be dropped entirely,
    // not merely emptied — otherwise one rejection is traded for another and the
    // session stays wedged.
    let mut request = req("claude-opus-4-8", None);
    request.messages.push(InputMessage {
        role: "assistant".to_string(),
        content: vec![crate::types::InputContentBlock::Thinking {
            thinking: "lone reasoning".to_string(),
            signature: "sig".to_string(),
        }],
        thought_signature: None,
        reasoning_replay: None,
    });
    // A redacted-only turn is the same shape (no signature gate).
    request.messages.push(InputMessage {
        role: "assistant".to_string(),
        content: vec![crate::types::InputContentBlock::RedactedThinking {
            data: "ENCRYPTED".to_string(),
        }],
        thought_signature: None,
        reasoning_replay: None,
    });
    let before = request.messages.len();

    let normalized = strip_thinking_blocks_when_disabled(WireRequest::from(&request));

    assert_eq!(
        normalized.messages.len(),
        before - 2,
        "both reasoning-only messages must be dropped, not left empty"
    );
    assert!(
        normalized
            .messages
            .iter()
            .all(|message| !message.content.is_empty()),
        "no empty-content message may reach the wire"
    );
}

/// Determinism + idempotency pin for the smart-AUTO cache-collapse
/// investigation: the same request must strip identically every call, and
/// re-running the strip on its OWN already-stripped output must be a true
/// no-op (2nd application == 1st application), which the `Cow::Borrowed`
/// early-return already guarantees once no thinking block remains.
#[test]
fn strip_thinking_blocks_when_disabled_is_deterministic_and_idempotent() {
    let mut request = req("claude-opus-4-8", None);
    request.messages.push(assistant_with_thinking());

    let once = strip_thinking_blocks_when_disabled(WireRequest::from(&request));
    let twice_same_input = strip_thinking_blocks_when_disabled(WireRequest::from(&request));
    assert_eq!(
        once.messages,
        twice_same_input.messages,
        "same input -> same output (deterministic)"
    );

    // Idempotent: feeding the ALREADY-stripped request back in must change
    // nothing further.
    let stripped_request = MessageRequest { messages: once.messages.into_owned(), ..request };
    let reapplied = strip_thinking_blocks_when_disabled(WireRequest::from(&stripped_request));
    assert_eq!(
        reapplied.messages.as_ref(),
        &stripped_request.messages,
        "re-stripping an already-stripped request is a no-op"
    );
    assert!(
        matches!(reapplied.messages, std::borrow::Cow::Borrowed(_)),
        "no clone when there is nothing left to strip"
    );
}

/// RISK PIN — see the task report. The ONLY place that drops a
/// signature=="" thinking block (exactly how GPT-produced reasoning is
/// stored in session history) is `convert_blocks` in
/// `runtime::convert_messages`, far upstream of this function and gated
/// purely on `!signature.is_empty()`, unconditional on whether the
/// downstream request has thinking enabled or disabled. `grep` over the
/// crate confirms `InputContentBlock::Thinking` is constructed in exactly
/// that one place in production code, so in the CURRENT call graph an
/// empty-signature block can never reach `MessageRequest.messages` in the
/// first place — this function never needs to guard it.
///
/// But `strip_thinking_blocks_when_disabled` itself provides no
/// defense-in-depth for that case: it is gated purely on
/// `request.thinking.is_some()` and does nothing at all when thinking is
/// enabled. This test proves that directly — an empty-signature thinking
/// block placed on an enabled-thinking request sails through completely
/// untouched — so if any FUTURE code path ever built `MessageRequest`
/// without going through `convert_messages` (bypassing its filter), this
/// function would forward the block to the Anthropic wire verbatim, which
/// 400s on a modified/unsigned thinking block. Pinning current behavior only;
/// no fix here — deciding whether to add a redundant guard is a cross-model
/// policy call.
#[test]
fn strip_thinking_blocks_when_disabled_does_not_guard_empty_signature_blocks_when_thinking_is_enabled()
 {
    let mut request = req("claude-opus-4-8", Some(ThinkingConfig::enabled(16_000)));
    request.messages.push(InputMessage {
        role: "assistant".to_string(),
        content: vec![
            crate::types::InputContentBlock::Thinking {
                thinking: "gpt reasoning replayed on anthropic".to_string(),
                signature: String::new(),
            },
            crate::types::InputContentBlock::Text {
                text: "answer".to_string(),
                cache_control: None,
            },
        ],
        thought_signature: None,
        reasoning_replay: None,
    });

    let normalized = strip_thinking_blocks_when_disabled(WireRequest::from(&request));

    assert!(
        matches!(normalized.messages, std::borrow::Cow::Borrowed(_)),
        "thinking enabled -> function is a pure no-op, no defense-in-depth here"
    );
    let assistant = normalized.messages.last().expect("assistant message");
    assert!(
        assistant.content.iter().any(|block| matches!(
            block,
            crate::types::InputContentBlock::Thinking { signature, .. } if signature.is_empty()
        )),
        "an empty-signature thinking block is NOT stripped when thinking is enabled — \
         it would reach the wire verbatim if it ever got this far"
    );
}

#[test]
fn adaptive_sonnet_clamps_xhigh_budget_to_high_on_wire() {
    // Live-repro regression: a sub-agent demoted opus→sonnet (starvation gate)
    // while carrying the 16k Xhigh preset budget sent output_config.effort=
    // "xhigh", which Sonnet 4.6 rejects (400 `This model does not support
    // effort level 'xhigh'`) — it killed a `deep-research` spawn. Sonnet 5
    // since gained the tier, so the clamp now applies to 4.6 and Haiku only.
    let sonnet = req("claude-sonnet-4-6", Some(ThinkingConfig::enabled(16_000)));
    let normalized = normalize_thinking_for_wire(&sonnet);
    let oc = normalized.output_config.as_ref().expect("effort set");
    assert_eq!(
        oc.effort.anthropic(),
        "high",
        "Sonnet 4.6 must clamp xhigh → high"
    );
    // The serialized JSON proves the wire never carries the rejected tier.
    let body = serde_json::to_value(&normalized).unwrap();
    assert_eq!(body["output_config"]["effort"], "high");
    // Gating guard: Sonnet keeps PLAIN adaptive — no `display` field — because
    // its acceptance of `display:"summarized"` is unconfirmed (avoid a 400).
    assert!(
        normalized.thinking.as_ref().unwrap().display.is_none(),
        "Sonnet must not carry display"
    );
    assert!(body["thinking"].get("display").is_none());

    // Opus accepts xhigh and must keep it (no over-clamping of capable models),
    // AND opts into the summarized display.
    let opus = req("claude-opus-4-8", Some(ThinkingConfig::enabled(16_000)));
    let opus_norm = normalize_thinking_for_wire(&opus);
    assert_eq!(
        opus_norm.output_config.as_ref().unwrap().effort.anthropic(),
        "xhigh",
        "Opus keeps xhigh"
    );
    assert_eq!(
        opus_norm.thinking.as_ref().unwrap().display.as_deref(),
        Some("summarized"),
        "Opus opts into summarized display"
    );
}

#[test]
fn adaptive_anthropic_never_serializes_ultra() {
    // Anthropic's scale stops at `max`, so the Zo-internal `Ultra` lands there
    // rather than on a lower rung — and `ultra` itself never reaches the wire.
    for (model, expected) in [("claude-opus-4-8", "max"), ("claude-sonnet-5", "max")] {
        let mut request = req(model, Some(ThinkingConfig::enabled(20_000)));
        request.effort = Some(crate::types::EffortLevel::Ultra);
        let normalized = normalize_thinking_for_wire(&request);
        let body = serde_json::to_value(&normalized).unwrap();
        assert_eq!(body["output_config"]["effort"], expected, "{model}");
        assert_ne!(body["output_config"]["effort"], "ultra", "{model}");
    }
}

#[test]
fn prepopulated_anthropic_output_config_never_serializes_ultra() {
    for (model, expected) in [
        ("claude-opus-4-8", "max"),
        ("claude-sonnet-5", "max"),
        ("claude-opus-4-5", "max"),
    ] {
        let mut request = req(model, None);
        request.output_config = Some(OutputConfig::new(crate::types::EffortLevel::Ultra));
        let normalized = normalize_thinking_for_wire(&request);
        let body = serde_json::to_value(&normalized).unwrap();
        assert_eq!(body["output_config"]["effort"], expected, "{model}");
        assert_ne!(body["output_config"]["effort"], "ultra", "{model}");
    }
}

#[test]
fn adaptive_sonnet_keeps_max_effort_on_wire() {
    // Only `xhigh` is the Sonnet gap — `max` IS in its supported set, so an
    // explicit Max effort must pass through untouched (never down-clamped).
    let mut request = req("claude-sonnet-5", Some(ThinkingConfig::enabled(1_000)));
    request.effort = Some(crate::types::EffortLevel::Max);
    let normalized = normalize_thinking_for_wire(&request);
    assert_eq!(
        normalized
            .output_config
            .as_ref()
            .unwrap()
            .effort
            .anthropic(),
        "max",
        "Sonnet accepts max; only xhigh is clamped"
    );
}

#[test]
fn haiku_keeps_legacy_thinking_and_never_carries_display() {
    // Haiku 4.5 is NOT an adaptive model, so it stays on legacy budget thinking
    // and never reaches the adaptive-rewrite (and hence never the `display`)
    // path — the request passes through untouched with no `display` key.
    let request = req("claude-haiku-4-5", Some(ThinkingConfig::enabled(8_000)));
    let normalized = normalize_thinking_for_wire(&request);
    assert!(matches!(normalized.messages, std::borrow::Cow::Borrowed(_)));
    let thinking = normalized.thinking.as_ref().expect("thinking kept");
    assert_eq!(thinking.kind, "enabled");
    assert!(thinking.display.is_none(), "Haiku must not carry display");
    let body = serde_json::to_value(&normalized).unwrap();
    assert!(body["thinking"].get("display").is_none());
}

#[test]
fn haiku_5_5_uses_adaptive_thinking_not_manual_budget() {
    let mut request = req("claude-haiku-5-5", None);
    request.effort = Some(crate::types::EffortLevel::Medium);
    let normalized = normalize_thinking_for_wire(&request);
    let thinking = normalized.thinking.as_ref().expect("adaptive thinking set");
    assert_eq!(thinking.kind, "adaptive");
    assert_eq!(thinking.display.as_deref(), Some("summarized"));
    assert!(thinking.budget_tokens.is_none(), "no manual budget on Haiku 5.5");
    assert_eq!(
        normalized.output_config.as_ref().expect("effort set").effort.anthropic(),
        "medium"
    );

    let mut legacy = req("claude-haiku-4-5-20251001", Some(ThinkingConfig::enabled(4_096)));
    legacy.effort = Some(crate::types::EffortLevel::Medium);
    let legacy_norm = normalize_thinking_for_wire(&legacy);
    assert!(matches!(legacy_norm.messages, std::borrow::Cow::Borrowed(_)));
    let legacy_thinking = legacy_norm.thinking.as_ref().expect("legacy thinking kept");
    assert_eq!(legacy_thinking.kind, "enabled");
    assert_eq!(legacy_thinking.budget_tokens, Some(4_096));
    assert!(legacy_norm.output_config.is_none());
}

#[test]
fn explicit_effort_wins_over_budget_on_adaptive_model() {
    let mut request = req("claude-opus-4-8", Some(ThinkingConfig::enabled(1_000)));
    request.effort = Some(crate::types::EffortLevel::Max);
    let normalized = normalize_thinking_for_wire(&request);
    assert_eq!(
        normalized
            .output_config
            .as_ref()
            .unwrap()
            .effort
            .anthropic(),
        "max",
        "explicit effort overrides the budget-derived level"
    );
}

#[test]
fn legacy_model_keeps_budget_thinking_untouched() {
    // Opus 4.5 still takes a real budget; the request must pass through
    // unchanged (borrowed, no clone) with budget_tokens intact.
    let request = req("claude-opus-4-5", Some(ThinkingConfig::enabled(12_000)));
    let normalized = normalize_thinking_for_wire(&request);
    assert!(matches!(normalized.messages, std::borrow::Cow::Borrowed(_)));
    assert_eq!(
        normalized.thinking.as_ref().unwrap().budget_tokens,
        Some(12_000)
    );
    assert!(normalized.output_config.is_none());

    let body = serde_json::to_value(&normalized).unwrap();
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 12_000);
    assert!(body["thinking"].get("display").is_none(), "legacy budget thinking carries no display");
    assert!(body.get("output_config").is_none());
}

#[test]
fn adaptive_model_without_thinking_is_left_untouched() {
    let request = req("claude-opus-4-8", None);
    let normalized = normalize_thinking_for_wire(&request);
    assert!(matches!(normalized.messages, std::borrow::Cow::Borrowed(_)));
    assert!(normalized.thinking.is_none());
    assert!(normalized.output_config.is_none());
}

#[test]
fn adaptive_model_drops_legacy_enabled_shape_even_without_budget() {
    let request = req(
        "claude-opus-4-8",
        Some(ThinkingConfig {
            kind: "enabled".to_string(),
            budget_tokens: None,
            display: None,
            block_binding: None,
        }),
    );
    let normalized = normalize_thinking_for_wire(&request);

    assert!(matches!(normalized.messages, std::borrow::Cow::Borrowed(_)));
    let thinking = normalized.thinking.as_ref().expect("thinking kept");
    assert_eq!(thinking.kind, "adaptive");
    assert!(thinking.budget_tokens.is_none());
    // The else-branch is gated too: Opus carries the summarized display so the
    // legacy-enabled→adaptive rewrite also streams visible reasoning.
    assert_eq!(thinking.display.as_deref(), Some("summarized"));
    assert!(normalized.output_config.is_none());
}

#[test]
fn output_config_omits_effort_field_when_absent() {
    // OutputConfig isn't emitted at all when there's no effort.
    let _ = OutputConfig::new(crate::types::EffortLevel::Low); // type is constructible
    let request = req("claude-opus-4-5", None);
    let body = serde_json::to_value(&request).unwrap();
    assert!(body.get("output_config").is_none());
}

/// The byte-size preflight rejects an oversized body BEFORE upload, and does so
/// as a real 413 so it lands in the existing `ContextOverflow` recovery instead
/// of a new bespoke error path. An undeclared ceiling must disable the check
/// entirely — "unknown" is not "unlimited", and a guessed limit would reject
/// valid requests.
#[test]
fn request_size_preflight_fires_only_against_a_declared_ceiling() {
    use crate::ProviderErrorClass;

    let declared = crate::providers::max_request_bytes_for_model("claude-opus-5")
        .expect("the catalog declares a request-byte ceiling for Anthropic models");

    let at_limit = usize::try_from(declared).expect("ceiling fits a usize on this target");

    // Under the ceiling: send it.
    assert!(super::request_too_large_preflight("claude-opus-5", at_limit - 1, None).is_none());
    // Exactly at the ceiling is still acceptable — the limit is inclusive.
    assert!(super::request_too_large_preflight("claude-opus-5", at_limit, None).is_none());

    // Over the ceiling: a 413 that classifies exactly like the provider's own,
    // so `recover_provider_context_overflow_streaming` picks it up.
    let error = super::request_too_large_preflight("claude-opus-5", at_limit + 1, None)
        .expect("an oversized body must be refused before upload");
    assert_eq!(
        error.provider_error_class(),
        ProviderErrorClass::ContextOverflow
    );
    assert!(!error.is_retryable(), "the identical body would fail again");
    // Both numbers are named: the provider's own 413 carries neither, and
    // "how far over" is what tells a user whether compaction can fix it.
    let rendered = error.to_string();
    assert!(rendered.contains(&format!("endpoint accepts {declared}")), "{rendered}");
    assert!(rendered.contains(&(declared + 1).to_string()), "{rendered}");

    // An undeclared model must never be preflighted, at any size.
    assert!(crate::providers::max_request_bytes_for_model("some-unlisted-local-model").is_none());
    assert!(
        super::request_too_large_preflight("some-unlisted-local-model", usize::MAX / 2, None)
            .is_none()
    );
}

/// Fable and Mythos think on every request and refuse to stop, so a request to
/// them with no `thinking` field is still a thinking request: the reasoning
/// blocks in its history are valid and must travel unchanged. Stripping them
/// would edit the history behind them — on Claude Fable 5.1 that invalidates
/// every later thinking block.
#[test]
fn an_always_thinking_model_keeps_its_replayed_thinking_blocks() {
    let mut request = req("claude-fable-5-1", None);
    request.messages.push(InputMessage {
        role: "assistant".to_string(),
        content: vec![
            InputContentBlock::Thinking {
                thinking: String::new(),
                signature: "sig".to_string(),
            },
            InputContentBlock::Text {
                text: "done".to_string(),
                cache_control: None,
            },
        ],
        thought_signature: None,
        reasoning_replay: None,
    });
    let kept = strip_thinking_blocks_when_disabled(WireRequest::from(&request));
    assert!(
        matches!(kept.messages, std::borrow::Cow::Borrowed(_)),
        "a Fable request was rewritten"
    );
    assert_eq!(kept.messages[1].content.len(), 2);

    // Opus 4.8 with thinking off is the case the strip exists for.
    let mut legacy = req("claude-opus-4-8", None);
    legacy.messages.clone_from(&request.messages);
    let stripped = strip_thinking_blocks_when_disabled(WireRequest::from(&legacy));
    assert_eq!(
        stripped.messages[1].content.len(),
        1,
        "Opus 4.8 without thinking kept a thinking block"
    );
}

/// Claude Fable 5.1 and Mythos 5.1 return 400 on a forced tool choice
/// (`tool_choice: type "tool" and "any" are not supported for this model`).
/// The wire never carries one to them: the request goes out as `auto`, the
/// runtime having already put the requirement in the transcript.
#[test]
fn a_forced_tool_choice_never_reaches_fable_5_1() {
    let mut request = req("claude-fable-5-1", None);
    request.tool_choice = Some(ToolChoice::Tool {
        name: "StructuredOutput".to_string(),
    });
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert_eq!(wire.tool_choice, Some(ToolChoice::Auto));

    request.tool_choice = Some(ToolChoice::Any);
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert_eq!(wire.tool_choice, Some(ToolChoice::Auto));

    // `none` is unaffected, and so is every other model.
    request.tool_choice = Some(ToolChoice::None);
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert_eq!(wire.tool_choice, Some(ToolChoice::None));
    let mut opus = req("claude-opus-5", None);
    opus.tool_choice = Some(ToolChoice::Any);
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&opus));
    assert_eq!(wire.tool_choice, Some(ToolChoice::Any));
}

/// The 5.1 generation binds each thinking block to the model and the prefix
/// that produced it. A first-party request carries `block_binding: drop_block`
/// (the beta header travels with it) so a prefix this harness changed degrades
/// to a re-plan instead of a 400; a gateway request does not, because Bedrock
/// and Vertex reject the header until they carry the control.
#[test]
fn fable_5_1_binds_its_thinking_on_first_party_requests_only() {
    let request = req("claude-fable-5-1", None);
    let bound = bind_thinking_for_wire(WireRequest::from(&request), true);
    let thinking = bound.thinking.as_ref().expect("thinking attached");
    assert_eq!(thinking.kind, "adaptive");
    assert_eq!(thinking.block_binding, Some(BlockBinding::drop_block()));
    assert!(bind_thinking_for_wire(WireRequest::from(&request), false).thinking.is_none());
    // Fable 5 has no such control.
    let fable_5 = req("claude-fable-5", None);
    assert!(bind_thinking_for_wire(WireRequest::from(&fable_5), true).thinking.is_none());
}

/// Opus 5.5 refuses a forced tool choice as Fable 5.1 does: the wire carries
/// `auto`, and the runtime's transcript reminder does the asking.
#[test]
fn a_forced_tool_choice_never_reaches_opus_5_5() {
    let mut request = req("claude-opus-5-5", None);
    request.tool_choice = Some(ToolChoice::Tool {
        name: "StructuredOutput".to_string(),
    });
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert_eq!(wire.tool_choice, Some(ToolChoice::Auto));

    request.tool_choice = Some(ToolChoice::Any);
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert_eq!(wire.tool_choice, Some(ToolChoice::Auto));
}

/// Opus 5.5 always thinks, so with no `thinking` field on the request its
/// replayed thinking blocks are still valid and must travel unchanged.
#[test]
fn opus_5_5_keeps_its_replayed_thinking_blocks() {
    let mut request = req("claude-opus-5-5", None);
    request.messages.push(InputMessage {
        role: "assistant".to_string(),
        content: vec![
            InputContentBlock::Thinking {
                thinking: String::new(),
                signature: "sig".to_string(),
            },
            InputContentBlock::Text {
                text: "done".to_string(),
                cache_control: None,
            },
        ],
        thought_signature: None,
        reasoning_replay: None,
    });
    let kept = strip_thinking_blocks_when_disabled(WireRequest::from(&request));
    assert!(
        matches!(kept.messages, std::borrow::Cow::Borrowed(_)),
        "an Opus 5.5 request was rewritten"
    );
    assert_eq!(kept.messages[1].content.len(), 2);
}

/// Opus 5.5 binds its thinking as Fable 5.1 does: a first-party request
/// carries `block_binding: drop_block`, and the beta header travels with it.
#[test]
fn opus_5_5_binds_its_thinking_on_first_party_requests_only() {
    let request = req("claude-opus-5-5", None);
    let bound = bind_thinking_for_wire(WireRequest::from(&request), true);
    let thinking = bound.thinking.as_ref().expect("thinking attached");
    assert_eq!(thinking.kind, "adaptive");
    assert_eq!(thinking.block_binding, Some(BlockBinding::drop_block()));
    assert!(bind_thinking_for_wire(WireRequest::from(&request), false).thinking.is_none());
}

#[test]
fn a_forced_tool_choice_never_reaches_sonnet_5_5() {
    let mut request = req("claude-sonnet-5-5", None);
    request.tool_choice = Some(ToolChoice::Tool {
        name: "StructuredOutput".to_string(),
    });
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert_eq!(wire.tool_choice, Some(ToolChoice::Auto));

    request.tool_choice = Some(ToolChoice::Any);
    let wire = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert_eq!(wire.tool_choice, Some(ToolChoice::Auto));
}

/// Sonnet 5.5 always thinks, so with no `thinking` field on the request its
/// replayed thinking blocks are still valid and must travel unchanged.
#[test]
fn sonnet_5_5_keeps_its_replayed_thinking_blocks() {
    let mut request = req("claude-sonnet-5-5", None);
    request.messages.push(InputMessage {
        role: "assistant".to_string(),
        content: vec![
            InputContentBlock::Thinking {
                thinking: String::new(),
                signature: "sig".to_string(),
            },
            InputContentBlock::Text {
                text: "done".to_string(),
                cache_control: None,
            },
        ],
        thought_signature: None,
        reasoning_replay: None,
    });
    let kept = strip_thinking_blocks_when_disabled(WireRequest::from(&request));
    assert!(
        matches!(kept.messages, std::borrow::Cow::Borrowed(_)),
        "a Sonnet 5.5 request was rewritten"
    );
    assert_eq!(kept.messages[1].content.len(), 2);
}

/// Sonnet 5.5 binds its thinking on first-party requests only: direct carries
/// `block_binding: drop_block` and `THINKING_BINDING_BETA`; a cloud gateway
/// carries neither.
#[test]
fn sonnet_5_5_binds_its_thinking_on_first_party_requests_only() {
    let request = req("claude-sonnet-5-5", None);
    let bound = bind_thinking_for_wire(WireRequest::from(&request), true);
    let thinking = bound.thinking.as_ref().expect("thinking attached");
    assert_eq!(thinking.kind, "adaptive");
    assert_eq!(thinking.block_binding, Some(BlockBinding::drop_block()));
    assert!(
        super::wire_beta_header("", true).contains(THINKING_BINDING_BETA),
        "direct request must carry thinking-binding beta header"
    );

    let gateway = bind_thinking_for_wire(WireRequest::from(&request), false);
    assert!(matches!(gateway.messages, std::borrow::Cow::Borrowed(_)));
    assert!(gateway.thinking.is_none(), "gateway must not attach block_binding");
    assert!(
        !super::wire_beta_header("", false).contains(THINKING_BINDING_BETA),
        "gateway must not carry thinking-binding beta header"
    );
}

#[test]
fn haiku_5_5_binds_thinking_on_first_party_requests_and_keeps_forced_tool_choice() {
    let mut request = req("claude-haiku-5-5", None);
    let bound = bind_thinking_for_wire(WireRequest::from(&request), true);
    let thinking = bound.thinking.as_ref().expect("thinking attached");
    assert_eq!(thinking.kind, "adaptive");
    assert_eq!(thinking.block_binding, Some(BlockBinding::drop_block()));
    assert!(
        super::wire_beta_header("", true).contains(THINKING_BINDING_BETA),
        "direct request must carry thinking-binding beta header"
    );

    let gateway = bind_thinking_for_wire(WireRequest::from(&request), false);
    assert!(matches!(gateway.messages, std::borrow::Cow::Borrowed(_)));
    assert!(gateway.thinking.is_none(), "gateway must not attach block_binding");
    assert!(
        !super::wire_beta_header("", false).contains(THINKING_BINDING_BETA),
        "gateway must not carry thinking-binding beta header"
    );

    request.tool_choice = Some(ToolChoice::Tool {
        name: "StructuredOutput".to_string(),
    });
    let wire_tool = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert!(matches!(wire_tool.messages, std::borrow::Cow::Borrowed(_)));
    assert_eq!(
        wire_tool.tool_choice,
        Some(ToolChoice::Tool {
            name: "StructuredOutput".to_string(),
        })
    );

    request.tool_choice = Some(ToolChoice::Any);
    let wire_any = normalize_tool_choice_for_wire(WireRequest::from(&request));
    assert!(matches!(wire_any.messages, std::borrow::Cow::Borrowed(_)));
    assert_eq!(wire_any.tool_choice, Some(ToolChoice::Any));
}

#[test]
fn haiku_5_5_keeps_its_replayed_thinking_blocks() {
    let mut request = req("claude-haiku-5-5", None);
    request.messages = vec![
        InputMessage::user_text("hi"),
        InputMessage {
            role: "assistant".to_string(),
            content: vec![
                InputContentBlock::Thinking {
                    thinking: "step".to_string(),
                    signature: "sig".to_string(),
                },
                InputContentBlock::Text {
                    text: "hello".to_string(),
                    cache_control: None,
                },
            ],
            thought_signature: None,
            reasoning_replay: None,
        },
        InputMessage::user_text("next"),
    ];
    let kept = strip_thinking_blocks_when_disabled(WireRequest::from(&request));
    assert!(matches!(kept.messages, std::borrow::Cow::Borrowed(_)));
    assert_eq!(kept.messages[1].content.len(), 2);

    let mut legacy = request.clone();
    legacy.model = "claude-haiku-4-5-20251001".to_string();
    let stripped = strip_thinking_blocks_when_disabled(WireRequest::from(&legacy));
    assert_eq!(stripped.messages[1].content.len(), 1);
}

#[test]
fn the_binding_beta_joins_the_header_once() {
    assert_eq!(
        with_beta("a-1,b-2", THINKING_BINDING_BETA),
        format!("a-1,b-2,{THINKING_BINDING_BETA}")
    );
    assert_eq!(
        with_beta(&format!("a-1,{THINKING_BINDING_BETA}"), THINKING_BINDING_BETA),
        format!("a-1,{THINKING_BINDING_BETA}")
    );
    assert_eq!(with_beta("", THINKING_BINDING_BETA), THINKING_BINDING_BETA);
}

/// A `retry-after` the ladder could never reach — hours, when the ladder's
/// whole reach is minutes — ends the ladder after the first answer, with the
/// hint kept on the error for the runtime's escape. Measured on 2026-09-21:
/// each request slept 30 s up to six times against a 154,912 s hint.
#[tokio::test]
async fn a_wall_hours_away_is_not_retried_at_the_ladders_cap() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let server_hits = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok(Ok((mut socket, _))) =
                tokio::time::timeout(Duration::from_millis(300), listener.accept()).await
            else {
                break;
            };
            server_hits.fetch_add(1, Ordering::SeqCst);
            let mut scratch = [0u8; 2048];
            let _ = socket.read(&mut scratch).await;
            let body = b"{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"This request would exceed your account's rate limit.\"},\"type\":\"error\"}";
            let head = format!(
                "HTTP/1.1 429 Too Many Requests\r\nconnection: close\r\nretry-after: 154912\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
            socket.flush().await.unwrap();
            let _ = socket.shutdown().await;
        }
    });

    let client = AnthropicClient::new("token")
        .with_base_url(format!("http://{addr}"))
        .with_retry_policy(5, Duration::from_millis(1), Duration::from_millis(5));
    let began = std::time::Instant::now();
    let error = client
        .stream_message(&streaming_request())
        .await
        .expect_err("a wall hours away is an error, not a wait");
    let took = began.elapsed();
    server.await.unwrap();

    assert_eq!(hits.load(Ordering::SeqCst), 1, "the ladder asked again against a hint it cannot reach");
    assert!(took < Duration::from_secs(5), "the ladder slept against the wall: {took:?}");
    assert_eq!(
        error.retry_after(),
        Some(Duration::from_secs(154_912)),
        "the hint must ride up with the error: {error}"
    );
}

/// C1 (t-6248): when no Claude credential can be used, the resolution says
/// which of two things is true. A login that is there and cannot be used —
/// the window's managed file, expired, and its own CLI asked to renew it
/// without bringing it back — is `Unusable` with the way back in; a machine
/// where no rung holds anything is `Absent`. The `Option` view every request
/// path reads is unchanged: `None` either way.
#[test]
fn a_refused_managed_login_is_unusable_and_an_empty_machine_is_absent() {
    use crate::credential::CredentialMiss;
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let _disable_keychain = EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1"));
    crate::managed_account::clear();
    super::keychain::invalidate_claude_code_keychain_cache();

    assert_eq!(
        super::resolve_claude_auth_fresh_explained().err(),
        Some(CredentialMiss::Absent),
        "nothing configured anywhere is absent"
    );

    let managed = tempfile::tempdir().expect("managed Claude home");
    std::fs::write(
        managed.path().join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"expired-managed-access","refreshToken":"superseded-managed-branch","expiresAt":1000,"scopes":["user:inference"]}}"#,
    )
    .expect("managed credentials");
    let _claude_home = EnvVarGuard::set(
        "CLAUDE_CONFIG_DIR",
        Some(managed.path().to_str().expect("utf8 managed home")),
    );
    // The CLI ran to its end and the store still holds the expired login.
    let _renewer = RenewerGuard::install(|_renewal| super::keychain::RenewalRun::Ran);

    let miss = super::resolve_claude_auth_fresh_explained()
        .expect_err("a login its CLI could not renew resolves to nothing usable");
    let CredentialMiss::Unusable(why) = miss else {
        panic!("a login that is there is not absent: {miss:?}");
    };
    assert!(why.contains("could not renew") && why.contains("sign in again"), "{why}");
    assert!(!why.contains("expired-managed-access") && !why.contains("superseded-managed-branch"), "no token in the words: {why}");
    assert!(super::resolve_claude_auth_fresh_detailed().is_none());
    crate::managed_account::clear();
}

/// A renewer installed for one test and taken away again, even when an
/// assertion fails — the slot is process-wide.
struct RenewerGuard;

impl RenewerGuard {
    fn install(
        renewer: impl Fn(&super::keychain::ClaudeLoginRenewal) -> super::keychain::RenewalRun
            + Send
            + Sync
            + 'static,
    ) -> Self {
        super::keychain::install_claude_login_renewer(Some(std::sync::Arc::new(renewer)));
        Self
    }
}

impl Drop for RenewerGuard {
    fn drop(&mut self) {
        super::keychain::install_claude_login_renewer(None);
    }
}

/// A credentials file the CLI would write, `expires_at_ms` from now.
fn cli_blob(access: &str, refresh: &str, expires_at_ms: u64) -> String {
    serde_json::json!({"claudeAiOauth": {
        "accessToken": access,
        "refreshToken": refresh,
        "expiresAt": expires_at_ms,
        "scopes": ["user:inference", "user:profile"],
        "subscriptionType": "max",
    }})
    .to_string()
}

fn an_hour_from_now_ms() -> u64 {
    (now_unix_timestamp() + 3_600) * 1_000
}

/// A window pane is launched with two folders: the shared runtime home as its
/// config (the window's COPY of the chosen account, written at a switch) and
/// the account's own folder as its credentials — which is where the CLI of
/// every pane keeps and renews the login. Zo speaks as that login, not as the
/// copy (t-11045; the copy went stale at the CLI's first renewal and zo then
/// spent its superseded refresh token).
#[test]
fn a_pane_speaks_as_the_login_its_cli_keeps_not_the_windows_copy() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let _disable_keychain = EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1"));
    crate::managed_account::clear();
    let runtime_home = tempfile::tempdir().expect("the shared runtime home");
    let account = tempfile::tempdir().expect("the chosen account's folder");
    std::fs::write(
        runtime_home.path().join(".credentials.json"),
        cli_blob("windows-copy-access", "windows-copy-branch", an_hour_from_now_ms()),
    )
    .expect("the window's copy");
    std::fs::write(
        account.path().join(".credentials.json"),
        cli_blob("account-live-access", "account-live-branch", an_hour_from_now_ms()),
    )
    .expect("the login the CLI keeps");
    let _config = EnvVarGuard::set(
        "CLAUDE_CONFIG_DIR",
        Some(runtime_home.path().to_str().expect("utf8 runtime home")),
    );
    let _credentials = EnvVarGuard::set(
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
        Some(account.path().to_str().expect("utf8 account folder")),
    );

    let resolved = super::resolve_claude_auth_fresh_detailed().expect("the pane's login");
    assert_eq!(
        resolved.auth.bearer_token(),
        Some("account-live-access"),
        "zo spoke as the window's copy of the login"
    );
    crate::managed_account::clear();
}

/// An expired Claude Code login is renewed by its own CLI, asked once with
/// the store's folder, and read again — zo spends no refresh token, writes
/// nothing to the store and copies nothing into its own (t-11045).
#[test]
fn an_expired_login_is_renewed_by_its_own_cli_and_read_again() {
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let _disable_keychain = EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1"));
    crate::managed_account::clear();
    let account = tempfile::tempdir().expect("the account's folder");
    let store = account.path().join(".credentials.json");
    std::fs::write(&store, cli_blob("lapsed-access-renewed-case", "cli-branch", 1_000))
        .expect("an expired login");
    let _credentials = EnvVarGuard::set(
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
        Some(account.path().to_str().expect("utf8 account folder")),
    );
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let renewed = cli_blob("renewed-access", "cli-branch-next", an_hour_from_now_ms());
    let _renewer = {
        let asked = std::sync::Arc::clone(&asked);
        let store = store.clone();
        let renewed = renewed.clone();
        RenewerGuard::install(move |renewal| {
            asked.lock().expect("asks").push(renewal.folder.clone());
            // What the CLI does under its own lock: refresh, write its store.
            std::fs::write(&store, &renewed).expect("the CLI writes its store");
            super::keychain::RenewalRun::Ran
        })
    };

    let resolved = super::resolve_claude_auth_fresh_detailed().expect("renewed by its CLI");
    assert_eq!(resolved.auth.bearer_token(), Some("renewed-access"));
    assert_eq!(
        *asked.lock().expect("asks"),
        vec![Some(account.path().to_path_buf())],
        "the CLI is asked once, about this store"
    );
    assert_eq!(
        std::fs::read_to_string(&store).expect("the store"),
        renewed,
        "zo rewrote the CLI's store"
    );
    assert!(
        crate::oauth_store::load_oauth_credentials()
            .expect("zo's own store")
            .is_none(),
        "zo copied the CLI's login into its own store"
    );
    crate::managed_account::clear();
}

/// The CLI ran to its end and the login is still expired: the login itself is
/// gone. Zo says so with the way back, and asks again only when a new sign-in
/// brings a different login — never on a timer (t-10915's rule for the window).
#[test]
fn a_login_its_cli_could_not_renew_is_not_asked_about_again() {
    use crate::credential::CredentialMiss;
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let _disable_keychain = EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1"));
    crate::managed_account::clear();
    let account = tempfile::tempdir().expect("the account's folder");
    let store = account.path().join(".credentials.json");
    std::fs::write(&store, cli_blob("lapsed-access-retired-case", "dead-branch", 1_000))
        .expect("an expired login");
    let _credentials = EnvVarGuard::set(
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
        Some(account.path().to_str().expect("utf8 account folder")),
    );
    let asks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let _renewer = {
        let asks = std::sync::Arc::clone(&asks);
        RenewerGuard::install(move |_renewal| {
            asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            super::keychain::RenewalRun::Ran
        })
    };

    for _ in 0..3 {
        let miss = super::resolve_claude_auth_fresh_explained().expect_err("still expired");
        let CredentialMiss::Unusable(why) = miss else {
            panic!("a login that is there is not absent: {miss:?}");
        };
        assert!(why.contains("sign in again"), "{why}");
    }
    assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), 1, "asked again on a timer");

    // A new sign-in is a different login, and it is simply used.
    std::fs::write(&store, cli_blob("signed-in-again-access", "new-branch", an_hour_from_now_ms()))
        .expect("the person signs in again");
    let resolved = super::resolve_claude_auth_fresh_detailed().expect("the new login");
    assert_eq!(resolved.auth.bearer_token(), Some("signed-in-again-access"));
    crate::managed_account::clear();
}

/// A CLI that could not be asked at all — not on PATH, would not start —
/// learned nothing about the login: the miss says why and that the next
/// connection asks again, and a connection a moment later does not re-run it.
#[test]
fn a_cli_that_cannot_be_asked_accuses_nobody_and_cools_down() {
    use crate::credential::CredentialMiss;
    let _guard = env_lock();
    let _isolation = crate::test_env::CredentialEnvIsolation::empty();
    let _disable_keychain = EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1"));
    crate::managed_account::clear();
    let account = tempfile::tempdir().expect("the account's folder");
    std::fs::write(
        account.path().join(".credentials.json"),
        cli_blob("lapsed-access-cooling-case", "live-branch", 1_000),
    )
    .expect("an expired login");
    let _credentials = EnvVarGuard::set(
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
        Some(account.path().to_str().expect("utf8 account folder")),
    );
    let asks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let _renewer = {
        let asks = std::sync::Arc::clone(&asks);
        RenewerGuard::install(move |_renewal| {
            asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            super::keychain::RenewalRun::NotRun("no `claude` on PATH".to_string())
        })
    };

    let first = super::resolve_claude_auth_fresh_explained().expect_err("not renewed");
    let CredentialMiss::Unusable(why) = first else {
        panic!("a login that is there is not absent: {first:?}");
    };
    assert!(why.contains("no `claude` on PATH") && why.contains("asks again"), "{why}");
    assert!(!why.contains("sign in again"), "a CLI that never ran accused the login: {why}");
    let second = super::resolve_claude_auth_fresh_explained().expect_err("still cooling");
    assert!(
        matches!(&second, CredentialMiss::Unusable(why) if why.contains("a moment ago")),
        "{second:?}"
    );
    assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), 1);
    crate::managed_account::clear();
}

/// C2 (t-6248): whether this process holds a Claude credential — asked of a
/// skip another process wrote — reads every rung the resolution reads and
/// none of it is used: no refresh, no secret. An expired login counts: it is
/// configured, and asking again turns the skip into an honest failure.
#[test]
fn a_claude_credential_is_configured_on_any_rung_and_never_refreshed_to_find_out() {
    let _guard = env_lock();
    let isolation = crate::test_env::CredentialEnvIsolation::empty();
    let _disable_keychain = EnvVarGuard::set("ZO_DISABLE_KEYCHAIN", Some("1"));
    let _no_managed = EnvVarGuard::set("CLAUDE_CONFIG_DIR", None);
    crate::managed_account::clear();
    assert!(!super::claude_credential_configured(), "an empty machine holds nothing");

    {
        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", Some("sk-ant-configured"));
        assert!(super::claude_credential_configured(), "a key in the environment");
    }

    let managed = tempfile::tempdir().expect("managed Claude home");
    std::fs::write(
        managed.path().join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"expired","refreshToken":"never-spent-here","expiresAt":1000}}"#,
    )
    .expect("managed credentials");
    {
        let _claude_home = EnvVarGuard::set(
            "CLAUDE_CONFIG_DIR",
            Some(managed.path().to_str().expect("utf8 managed home")),
        );
        assert!(super::claude_credential_configured(), "the window's managed file, expired or not");
        assert!(
            super::refresh_gate::refresh_blocked("never-spent-here").is_none(),
            "finding out spent no refresh"
        );
    }

    save_oauth_credentials(&core_types::OAuthTokenSet {
        access_token: "saved".to_string(),
        refresh_token: None,
        expires_at: Some(1),
        scopes: Vec::new(),
    })
    .expect("save zo login");
    assert!(super::claude_credential_configured(), "zo's own saved login");
    crate::managed_account::clear();
    drop(isolation);
}

/// Send `request` through a client whose prompt cache is a fresh session,
/// to a one-shot server that answers with an empty turn, and return the body
/// that went out and the request ledger rows it left. The env the effort
/// resolves from is cleared (no per-model ceiling override), so the level on
/// the wire is the request's and the model's alone.
// Single-threaded callers; the env lock across `.await` only serialises env access.
#[allow(clippy::await_holding_lock)]
async fn send_and_read_request_ledger(
    tag: &str,
    request: &MessageRequest,
) -> (serde_json::Value, Vec<serde_json::Value>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = env_lock();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let session = format!("{tag}-{}-{nonce}", std::process::id());
    let home = std::env::temp_dir().join(format!("zo-{session}"));
    let _home = EnvVarGuard::set("ZO_CONFIG_HOME", Some(home.to_str().expect("utf8 home")));
    let _ceilings = EnvVarGuard::set(super::super::MODEL_EFFORT_CEILINGS_ENV, None);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 8192];
        let body_start = loop {
            let read = socket.read(&mut chunk).await.unwrap();
            assert!(read > 0, "request ended inside its headers");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buffer[..body_start]).to_ascii_lowercase();
        let length: usize = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map_or(0, |value| value.trim().parse().expect("content length"));
        while buffer.len() < body_start + length {
            let read = socket.read(&mut chunk).await.unwrap();
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        let body = concat!(
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"input_tokens\":3,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&buffer[body_start..]).expect("request body")
    });

    let client = AnthropicClient::new("test-key")
        .with_base_url(format!("http://{addr}"))
        .with_prompt_cache(crate::PromptCache::new(session.clone()));
    let mut stream = client.stream_message(request).await.expect("stream starts");
    while stream.next_event().await.expect("event parses").is_some() {}
    let sent = server.await.unwrap();

    let ledger = std::fs::read_to_string(crate::PromptCachePaths::for_session(&session).requests_path)
        .expect("request ledger");
    let rows = ledger
        .lines()
        .map(|line| serde_json::from_str(line).expect("ledger row"))
        .collect();
    let _ = std::fs::remove_dir_all(&home);
    (sent, rows)
}

/// A one-message request for `model` asking for `xhigh`.
fn xhigh_request(model: &str) -> MessageRequest {
    MessageRequest {
        model: model.to_string(),
        max_tokens: 64,
        messages: vec![InputMessage::user_text("please refactor this module")],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: Some(crate::types::EffortLevel::Xhigh),
    }
}

/// The two columns agree when the client sends the level asked for, and
/// part when it lowers a level the model does not take (Sonnet 4.6 has no
/// `xhigh`): the ledger must say which level went out.
#[tokio::test]
async fn a_kept_or_lowered_effort_is_recorded_at_the_effort_it_sent() {
    for (model, wire) in [("claude-opus-5-5", "xhigh"), ("claude-sonnet-4-6", "high")] {
        let request = xhigh_request(model);
        let (sent, rows) = send_and_read_request_ledger("kept-or-lowered-effort", &request).await;

        assert_eq!(sent["output_config"]["effort"], wire, "{model}: {sent}");
        assert_eq!(rows.len(), 1, "{model}: {rows:?}");
        assert_eq!(rows[0]["effort"], "xhigh", "{model}: effort stays what the request asked for: {}", rows[0]);
        assert_eq!(rows[0]["sent_effort"], wire, "{model}: the row must carry the effort that went out: {}", rows[0]);
    }
}

const DISCOVERED_SONNET_5_5_OVERLAY: &str = r#"{
    "models":[
        {"provider":"anthropic","ids":["claude-sonnet-5-5"],"context_window":1000000,"class":"balanced","family":"sonnet","display_name":"Sonnet 5.5","effort_levels":["low","medium","high","xhigh","max"]}
    ],
    "aliases":[
        {"alias":"claude-sonnet-5-5","canonical":"claude-sonnet-5-5","provider":"anthropic"},
        {"alias":"sonnet","canonical":"claude-sonnet-5-5","provider":"anthropic","demotes_to":"haiku"},
        {"alias":"claude-sonnet","canonical":"claude-sonnet-5-5","provider":"anthropic"}
    ]
}"#;

struct ResetRegistryOnDrop;

impl Drop for ResetRegistryOnDrop {
    fn drop(&mut self) {
        super::super::reset_model_registry_for_tests();
    }
}

fn without_cache_control(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .filter(|(k, _)| k.as_str() != "cache_control")
                .map(|(k, v)| (k.clone(), without_cache_control(v)))
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(without_cache_control).collect())
        }
        other => other.clone(),
    }
}

async fn spawn_capture_server(
    expected_requests: usize,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<Vec<(String, serde_json::Value)>>,
) {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut captured = Vec::with_capacity(expected_requests);
        for _ in 0..expected_requests {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (headers, body) = read_request(&mut socket).await;
            let sse = concat!(
                "event: message_delta\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"input_tokens\":3,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":5}}\n\n",
                "event: message_stop\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            );
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                sse.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(sse.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            let body = serde_json::from_slice::<serde_json::Value>(&body).expect("request body");
            captured.push((headers, body));
        }
        captured
    });
    (addr, server)
}

/// One request off `socket`: its head, lowercased, and its body's bytes.
async fn read_request(socket: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
    use tokio::io::AsyncReadExt;

    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 8192];
    let body_start = loop {
        let read = socket.read(&mut chunk).await.unwrap();
        assert!(read > 0, "request ended inside its headers");
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buffer[..body_start]).to_ascii_lowercase();
    let length: usize = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map_or(0, |value| value.trim().parse().expect("content length"));
    while buffer.len() < body_start + length {
        let read = socket.read(&mut chunk).await.unwrap();
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = buffer.split_off(body_start);
    (headers, body)
}

#[test]
fn sonnet_5_5_declares_per_message_effort_even_under_discovered_overlay() {
    let _guard = env_lock();
    let _reset = ResetRegistryOnDrop;
    let _unset = EnvVarGuard::set(super::super::MODEL_CONTEXT_WINDOWS_ENV, None);
    super::super::reset_model_registry_for_tests();

    assert!(
        super::super::model_has_capability("claude-sonnet-5-5", "per_message_effort"),
        "bundled catalog must declare per_message_effort for claude-sonnet-5-5"
    );

    let _overlay = EnvVarGuard::set(
        super::super::MODEL_CONTEXT_WINDOWS_ENV,
        Some(DISCOVERED_SONNET_5_5_OVERLAY),
    );
    super::super::refresh_model_registry_from_json(DISCOVERED_SONNET_5_5_OVERLAY);

    assert!(
        super::super::model_has_capability("claude-sonnet-5-5", "per_message_effort"),
        "installed overlay omitting capabilities must fall through to bundled per_message_effort for claude-sonnet-5-5"
    );
}

fn sonnet_request_at(effort: crate::types::EffortLevel, messages: Vec<InputMessage>) -> MessageRequest {
    MessageRequest {
        model: "claude-sonnet-5-5".to_string(),
        max_tokens: 64,
        messages,
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        thinking: None,
        output_config: None,
        effort: Some(effort),
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn sonnet_5_5_escalates_effort_via_per_message_system_mark_even_with_discovered_overlay() {
    let _guard = env_lock();
    let _reset = ResetRegistryOnDrop;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let session = format!("sonnet-5-5-effort-marks-{}-{nonce}", std::process::id());
    let home = std::env::temp_dir().join(format!("zo-{session}"));
    let _home = EnvVarGuard::set("ZO_CONFIG_HOME", Some(home.to_str().expect("utf8 home")));
    let _ceilings = EnvVarGuard::set(super::super::MODEL_EFFORT_CEILINGS_ENV, None);
    let _overlay = EnvVarGuard::set(
        super::super::MODEL_CONTEXT_WINDOWS_ENV,
        Some(DISCOVERED_SONNET_5_5_OVERLAY),
    );
    super::super::refresh_model_registry_from_json(DISCOVERED_SONNET_5_5_OVERLAY);

    let (addr, server) = spawn_capture_server(2).await;
    let client = AnthropicClient::new("test-key")
        .with_base_url(format!("http://{addr}"))
        .with_prompt_cache(crate::PromptCache::new(session));

    let req1 = sonnet_request_at(crate::types::EffortLevel::Xhigh, vec![InputMessage::user_text("hi")]);
    let mut stream1 = client.stream_message(&req1).await.expect("stream1 starts");
    while stream1.next_event().await.expect("event1 parses").is_some() {}

    let req2 = sonnet_request_at(crate::types::EffortLevel::Max, vec![
        InputMessage::user_text("hi"),
        InputMessage {
            role: "assistant".to_string(),
            content: vec![InputContentBlock::Text {
                text: "hello".to_string(),
                cache_control: None,
            }],
            thought_signature: None,
            reasoning_replay: None,
        },
        InputMessage::user_text("please refactor this module"),
    ]);
    let mut stream2 = client.stream_message(&req2).await.expect("stream2 starts");
    while stream2.next_event().await.expect("event2 parses").is_some() {}

    let captured = server.await.unwrap();
    let _ = std::fs::remove_dir_all(&home);
    let (_headers1, body1) = &captured[0];
    let (headers2, body2) = &captured[1];

    assert_eq!(body1["output_config"]["effort"], "xhigh", "request 1 wire effort: {body1}");
    assert_eq!(
        body2["output_config"]["effort"], "xhigh",
        "request 2 must preserve top-level anchor effort: {body2}"
    );
    let messages2 = body2["messages"].as_array().expect("messages array");
    assert_eq!(messages2.len(), 4, "request 2 must carry the effort-only system mark: {body2}");
    assert_eq!(
        messages2[0],
        without_cache_control(&body1["messages"][0]),
        "first user message unchanged"
    );
    assert_eq!(
        messages2[1],
        serde_json::json!({ "role": "assistant", "content": [{ "type": "text", "text": "hello" }] }),
        "assistant reply unchanged"
    );
    assert_eq!(messages2[2]["role"], "user", "new user turn unchanged");
    assert_eq!(messages2[2]["content"][0]["text"], "please refactor this module");
    assert_eq!(
        messages2[3],
        serde_json::json!({
            "role": "system",
            "content": [],
            "output_config": { "effort": "max" }
        }),
        "effort-only system mark must carry the escalated effort: {body2}"
    );
    let beta2 = headers2
        .lines()
        .find_map(|line| line.strip_prefix("anthropic-beta:"))
        .unwrap_or("");
    assert!(
        beta2.contains("mid-conversation-output-config-2026-07-01"),
        "anthropic-beta header must include mid-conversation-output-config-2026-07-01: {headers2}"
    );
    assert!(
        beta2.contains(THINKING_BINDING_BETA),
        "direct Sonnet 5.5 request must also carry thinking-binding beta: {headers2}"
    );
    assert_eq!(
        body1["thinking"]["block_binding"]["prefix_mismatch_behavior"], "drop_block",
        "direct Sonnet 5.5 request must attach block_binding: {body1}"
    );
}

/// A home of its own for the records a test's sessions leave. Its fields go in
/// this order, so the lock is held to the end.
struct RecordsHome {
    _ceilings: EnvVarGuard,
    _home: crate::test_env::CredentialEnvIsolation,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl RecordsHome {
    fn new() -> Self {
        let lock = env_lock();
        Self {
            _ceilings: EnvVarGuard::set(super::super::MODEL_EFFORT_CEILINGS_ENV, None),
            _home: crate::test_env::CredentialEnvIsolation::empty(),
            _lock: lock,
        }
    }
}

/// `turns` user messages, the first of them `opening`, each but the last answered.
fn conversation(opening: &str, turns: usize) -> Vec<InputMessage> {
    let mut messages = vec![InputMessage::user_text(opening)];
    for turn in 1..turns {
        messages.push(InputMessage { role: "assistant".to_string(), ..InputMessage::user_text("done") });
        messages.push(InputMessage::user_text(format!("turn {turn}")));
    }
    messages
}

/// The body `request` goes out with from a client that knows of `session` what
/// its records say, as after a restart.
async fn sent_after_a_restart(session: &str, request: &MessageRequest) -> serde_json::Value {
    let (addr, server) = spawn_capture_server(1).await;
    let client = AnthropicClient::new("test-key")
        .with_base_url(format!("http://{addr}"))
        .with_prompt_cache(crate::PromptCache::new(session));
    let mut stream = client.stream_message(request).await.expect("the stream starts");
    while stream.next_event().await.expect("the event parses").is_some() {}
    server.await.expect("the request arrives").remove(0).1
}

/// The top-level effort of a body, and each change with the place it stands at.
fn efforts_of(body: &serde_json::Value) -> (&str, Vec<(usize, &str)>) {
    let messages = body["messages"].as_array().expect("messages");
    let changes = messages.iter().enumerate().filter_map(|(at, message)| Some((at, super::sent_effort(message)?)));
    (super::sent_effort(body).expect("a top-level effort"), changes.collect())
}

/// The cached messages are keyed on the top-level effort and on where each
/// change stands, so neither may move when zo is started again.
#[tokio::test]
async fn a_conversation_opened_again_keeps_its_effort_and_the_place_of_each_change() {
    let _home = RecordsHome::new();
    let session = "opened-again";
    let turn = |effort, turns| sonnet_request_at(effort, conversation("hi", turns));

    let first = sent_after_a_restart(session, &turn(crate::types::EffortLevel::Xhigh, 1)).await;
    let raised = sent_after_a_restart(session, &turn(crate::types::EffortLevel::Max, 2)).await;
    let later = sent_after_a_restart(session, &turn(crate::types::EffortLevel::Max, 3)).await;

    assert_eq!(efforts_of(&first), ("xhigh", vec![]));
    assert_eq!(efforts_of(&raised), ("xhigh", vec![(3, "max")]));
    assert_eq!(efforts_of(&later), efforts_of(&raised), "the change stays where it was placed");
}

/// Up to 1.1.243 a conversation's top-level effort was kept in its ledger rows
/// alone. The first request after the update opens with it all the same.
#[tokio::test]
async fn the_first_request_after_an_update_keeps_the_effort_the_older_zo_sent() {
    let _home = RecordsHome::new();
    let session = "opened-by-an-older-zo";
    let turn = |effort, turns| sonnet_request_at(effort, conversation("hi", turns));
    sent_after_a_restart(session, &turn(crate::types::EffortLevel::Max, 1)).await;
    let state = crate::PromptCachePaths::for_session(session).session_state_path;
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).expect("the state")).expect("the state is JSON");
    assert!(stored.as_object_mut().expect("an object").remove("efforts").is_some(), "{stored}");
    std::fs::write(&state, stored.to_string()).expect("the older state");

    let next = sent_after_a_restart(session, &turn(crate::types::EffortLevel::Xhigh, 2)).await;

    assert_eq!(efforts_of(&next), ("max", vec![(3, "xhigh")]));
}

/// A compaction replaces the messages, and with them what their effort was
/// kept for.
#[tokio::test]
async fn a_conversation_that_begins_with_another_message_starts_at_the_effort_asked_for() {
    let _home = RecordsHome::new();
    let session = "compacted-before-the-restart";
    let turn = |effort, opening| sonnet_request_at(effort, conversation(opening, 2));
    sent_after_a_restart(session, &turn(crate::types::EffortLevel::Max, "hi")).await;

    let next = sent_after_a_restart(session, &turn(crate::types::EffortLevel::Xhigh, "a summary")).await;

    assert_eq!(efforts_of(&next), ("xhigh", vec![]));
}

#[test]
fn body_has_thinking_on_rejects_disabled_and_between_tools_and_allows_omitted() {
    // Every per_message_effort model in the catalog (Fable 5.1, Opus 5.5,
    // Opus 5, Sonnet 5.5) thinks when `thinking` is omitted; only explicit
    // `disabled` or `between_tools` turns thinking off.
    assert!(AnthropicClient::body_has_thinking_on(&serde_json::json!({
        "output_config": { "effort": "high" }
    })));
    assert!(AnthropicClient::body_has_thinking_on(&serde_json::json!({})));
    assert!(!AnthropicClient::body_has_thinking_on(&serde_json::json!({
        "thinking": { "type": "disabled" }
    })));
    assert!(!AnthropicClient::body_has_thinking_on(&serde_json::json!({
        "thinking": { "type": "between_tools" }
    })));
    assert!(AnthropicClient::body_has_thinking_on(&serde_json::json!({
        "thinking": { "type": "adaptive" }
    })));
    assert!(AnthropicClient::body_has_thinking_on(&serde_json::json!({
        "thinking": { "type": "enabled", "budget_tokens": 1024 }
    })));
}

#[test]
fn per_message_effort_is_never_sent_when_thinking_is_off() {
    let client = AnthropicClient::new("test-key");
    for kind in ["disabled", "between_tools"] {
        let mut body1 = serde_json::json!({
            "model": "claude-opus-5",
            "thinking": { "type": kind },
            "output_config": { "effort": "low" },
            "messages": [{ "role": "user", "content": "hi" }]
        });
        assert!(
            !client.mark_effort_changes("claude-opus-5", false, &mut body1),
            "request 1 with thinking={kind} must not activate per-message effort marks"
        );

        let mut body2 = serde_json::json!({
            "model": "claude-opus-5",
            "thinking": { "type": kind },
            "output_config": { "effort": "high" },
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "hello" },
                { "role": "user", "content": "please refactor this module" }
            ]
        });
        assert!(
            !client.mark_effort_changes("claude-opus-5", false, &mut body2),
            "request 2 with thinking={kind} must not activate per-message effort marks"
        );
        let messages = body2["messages"].as_array().expect("messages array");
        assert!(
            !messages
                .iter()
                .any(|m| m.get("role").and_then(serde_json::Value::as_str) == Some("system")),
            "thinking={kind} must not insert effort-only system message: {body2}"
        );
    }
}

/// What a refresh that did not go says about the next one: a passing failure
/// is sent again, a login failure lets go of this pause only, and only a
/// refusal of the request itself stops refreshes for the whole process.
#[test]
fn a_refresh_failure_stops_every_refresh_only_when_the_request_itself_is_refused() {
    use super::RefreshFailure;
    let answered = |code: u16, retryable: bool| ApiError::Api {
        status: reqwest::StatusCode::from_u16(code).expect("a status"),
        error_type: None,
        message: None,
        body: String::new(),
        retryable,
        retry_after: None,
    };
    assert_eq!(RefreshFailure::of(&answered(529, true)), RefreshFailure::Passing);
    assert_eq!(RefreshFailure::of(&answered(503, true)), RefreshFailure::Passing);
    assert_eq!(RefreshFailure::of(&answered(429, false)), RefreshFailure::Passing, "a rate limit passes");
    assert_eq!(RefreshFailure::of(&answered(401, false)), RefreshFailure::ThisPause, "a lapsed login");
    assert_eq!(RefreshFailure::of(&answered(403, false)), RefreshFailure::ThisPause);
    assert_eq!(RefreshFailure::of(&ApiError::ExpiredOAuthToken), RefreshFailure::ThisPause);
    assert_eq!(RefreshFailure::of(&answered(400, false)), RefreshFailure::Refused);
    assert_eq!(RefreshFailure::of(&answered(404, false)), RefreshFailure::Refused);
}

mod effort_marks {
    use super::super::{is_per_message_effort_unsupported, session_effort_marks, EffortMarks};
    use std::sync::Arc;
    use crate::{ApiError, PromptCache};
    use serde_json::{json, Value};

    fn body(effort: &str, messages: &[Value]) -> Value {
        json!({ "model": "claude-opus-5-5", "output_config": { "effort": effort }, "messages": messages })
    }

    fn user(text: &str) -> Value {
        json!({ "role": "user", "content": [{ "type": "text", "text": text }] })
    }

    fn assistant(text: &str) -> Value {
        json!({ "role": "assistant", "content": [{ "type": "text", "text": text }] })
    }

    fn tool_results() -> Value {
        json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "ok" }] })
    }

    fn effort_message(effort: &str) -> Value {
        json!({ "role": "system", "content": [], "output_config": { "effort": effort } })
    }

    #[test]
    fn sends_the_first_request_as_it_is() {
        let mut marks = EffortMarks::default();
        let mut sent = body("high", &[user("plan it")]);

        let marked = marks.apply(&mut sent);

        assert_eq!((marked, sent), (false, body("high", &[user("plan it")])));
    }

    #[test]
    fn carries_a_new_effort_after_the_turn_that_brought_new_input() {
        let mut marks = EffortMarks::default();
        marks.apply(&mut body("high", &[user("plan it")]));
        let history = [user("plan it"), assistant("planned"), user("now rename the file")];
        let mut sent = body("low", &history);

        marks.apply(&mut sent);

        let mut expected = history.to_vec();
        expected.push(effort_message("low"));
        assert_eq!(sent, body("high", &expected));
    }

    #[test]
    fn keeps_a_change_where_it_was_placed_on_later_requests() {
        let mut marks = EffortMarks::default();
        marks.apply(&mut body("high", &[user("a")]));
        marks.apply(&mut body("low", &[user("a"), assistant("b"), user("c")]));
        let later = [user("a"), assistant("b"), user("c"), assistant("d"), tool_results()];
        let mut sent = body("low", &later);

        marks.apply(&mut sent);

        let expected = [
            user("a"),
            assistant("b"),
            user("c"),
            effort_message("low"),
            assistant("d"),
            tool_results(),
        ];
        assert_eq!(sent, body("high", &expected));
    }

    #[test]
    fn holds_the_effort_inside_a_tool_loop() {
        let mut marks = EffortMarks::default();
        marks.apply(&mut body("high", &[user("a")]));
        let looping = [user("a"), assistant("b"), tool_results()];
        let mut sent = body("max", &looping);

        let marked = marks.apply(&mut sent);

        assert_eq!((marked, sent), (false, body("high", &looping)));
    }

    #[test]
    fn forgets_a_change_a_rewind_took_away() {
        let mut marks = EffortMarks::default();
        marks.apply(&mut body("high", &[user("a")]));
        marks.apply(&mut body("low", &[user("a"), assistant("b"), user("c")]));
        let mut sent = body("high", &[user("a")]);

        let marked = marks.apply(&mut sent);

        assert_eq!((marked, sent), (false, body("high", &[user("a")])));
    }

    /// A summary, sent beside the turn or inside it, may ask for another
    /// effort. Its mark stands after its own instruction, a message the
    /// conversation never gets: in the conversation's marks it would fall
    /// between a tool call and its result.
    #[test]
    fn a_summary_keeps_its_change_to_itself() {
        let client = crate::AnthropicClient::new("key");
        let send = |client: &crate::AnthropicClient, effort: &str, messages: &[Value]| {
            let mut sent = body(effort, messages);
            client.effort_marks.lock().expect("the marks").apply(&mut sent);
            sent
        };
        send(&client, "high", &[user("a")]);
        send(&client, "low", &[user("a"), assistant("b"), user("c")]);

        let summarize = [user("a"), assistant("b"), user("c"), user("summarize")];
        let [beside, inside] = [client.beside_turn(), client.clone().with_own_effort_marks()]
            .map(|summarizer| send(&summarizer, "max", &summarize));
        assert_eq!(beside, inside);
        let goes_on = [user("a"), assistant("b"), user("c"), assistant("calls a tool"), tool_results()];
        let next = send(&client, "low", &goes_on);

        let so_far = [user("a"), assistant("b"), user("c"), effort_message("low")];
        let summary = [&so_far[..], &[user("summarize"), effort_message("max")]].concat();
        assert_eq!(beside, body("high", &summary), "it opens with what the conversation sent");
        let turn = [&so_far[..], &goes_on[3..]].concat();
        assert_eq!(next, body("high", &turn), "the turn's next request carries the summary's change");
    }

    #[test]
    fn keeps_two_conversations_apart() {
        let mut marks = EffortMarks::default();
        marks.apply(&mut body("high", &[user("first conversation")]));
        let mut other = body("low", &[user("a side request")]);

        let marked = marks.apply(&mut other);

        assert_eq!((marked, other), (false, body("low", &[user("a side request")])));
    }

    #[test]
    fn knows_a_conversation_whatever_its_cache_breakpoint() {
        let mut marks = EffortMarks::default();
        let opening = json!({ "role": "user", "content": [{ "type": "text", "text": "a", "cache_control": { "type": "ephemeral" } }] });
        marks.apply(&mut body("high", &[opening]));
        let mut sent = body("low", &[user("a"), assistant("b"), user("c")]);

        marks.apply(&mut sent);

        assert_eq!(sent["output_config"]["effort"], "high");
    }

    #[test]
    fn a_client_built_again_for_a_session_finds_its_marks() {
        let _home = super::RecordsHome::new();
        let first = session_effort_marks(&PromptCache::new("rebuilt"));

        let rebuilt = session_effort_marks(&PromptCache::new("rebuilt"));

        assert!(Arc::ptr_eq(&first, &rebuilt));
    }

    #[test]
    fn two_sessions_keep_their_own_marks() {
        let _home = super::RecordsHome::new();
        let one = session_effort_marks(&PromptCache::new("one"));

        let other = session_effort_marks(&PromptCache::new("other"));

        assert!(!Arc::ptr_eq(&one, &other));
    }

    #[test]
    fn a_session_that_recorded_no_turn_starts_without_marks() {
        let _home = super::RecordsHome::new();
        session_effort_marks(&PromptCache::new("ended"))
            .lock()
            .expect("marks")
            .apply(&mut body("high", &[user("plan it")]));

        let reopened = session_effort_marks(&PromptCache::new("ended"));

        assert!(reopened.lock().expect("marks").conversations.is_empty());
    }

    #[test]
    fn reads_a_400_naming_the_effort_message_as_a_refusal() {
        let refused = ApiError::Api {
            status: reqwest::StatusCode::BAD_REQUEST,
            error_type: Some("invalid_request_error".to_string()),
            message: Some(
                "output_config.effort requires a model that supports per-turn effort; this model does not"
                    .to_string(),
            ),
            body: String::new(),
            retryable: false,
            retry_after: None,
        };

        assert!(is_per_message_effort_unsupported(&refused));
    }
}

/// The retry ladder against the headers the official SDK reads, and the body
/// it sends on each rung — built once, not on every retry.
mod retry_ladder {
    use super::super::{AnthropicClient, WIRE_BODIES_BUILT};
    use super::{env_lock, read_request, sonnet_request_at, streaming_request, EnvVarGuard, ResetRegistryOnDrop};
    use crate::types::{InputContentBlock, InputMessage};
    use crate::ApiError;
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// The ladder's whole run in these tests: each wait is zero, so a test
    /// that takes longer waited on a hint it should have read otherwise.
    const LADDER_BUDGET: Duration = Duration::from_secs(10);

    /// A loopback server that answers the requests it accepts with
    /// `replies`, one each, in order, and hands back what each request
    /// carried: its head, lowercased, and its body's bytes.
    async fn spawn_scripted_server(
        replies: Vec<String>,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<Vec<(String, Vec<u8>)>>) {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut requests = Vec::with_capacity(replies.len());
            for reply in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                requests.push(read_request(&mut socket).await);
                socket.write_all(reply.as_bytes()).await.unwrap();
                socket.flush().await.unwrap();
                let _ = socket.shutdown().await;
            }
            requests
        });
        (addr, server)
    }

    /// An error answer: `status` and `headers` (each line ending `\r\n`) over
    /// an Anthropic error body.
    fn refusal(status: &str, headers: &str, error_type: &str, message: &str) -> String {
        let body = serde_json::json!({ "type": "error", "error": { "type": error_type, "message": message } }).to_string();
        format!(
            "HTTP/1.1 {status}\r\n{headers}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// A finished stream: the end of a turn and its usage.
    fn answered() -> String {
        let sse = concat!(
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"input_tokens\":3,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
            sse.len()
        )
    }

    fn bodies_built() -> usize {
        WIRE_BODIES_BUILT.with(Cell::get)
    }

    /// A 529 the server asks to wait out for 0 ms, though `retry-after`
    /// says 30 s.
    fn overloaded() -> String {
        refusal(
            "529 Overloaded",
            "retry-after-ms: 0\r\nretry-after: 30\r\n",
            "overloaded_error",
            "Overloaded",
        )
    }

    #[tokio::test]
    async fn a_ladder_of_overloads_sends_the_body_it_built_once() {
        let (addr, server) = spawn_scripted_server(vec![overloaded(), overloaded(), answered()]).await;
        let delays = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&delays);
        let client = AnthropicClient::new("token")
            .with_base_url(format!("http://{addr}"))
            .with_retry_policy(3, Duration::from_millis(1), Duration::from_millis(5))
            .with_retry_notice_callback(move |notice| seen.lock().unwrap().push(notice.delay));
        let before = bodies_built();

        let mut stream = tokio::time::timeout(LADDER_BUDGET, client.stream_message(&streaming_request()))
            .await
            .expect("the ladder waited out retry-after, not retry-after-ms")
            .expect("the third attempt is answered");
        while stream.next_event().await.expect("event parses").is_some() {}
        let built = bodies_built() - before;
        let requests = server.await.unwrap();

        assert_eq!(requests.len(), 3, "two overloads and the answer");
        assert_eq!(built, 1, "the body was built again on a retry that changed nothing");
        assert!(
            requests.iter().all(|(_, body)| *body == requests[0].1),
            "every attempt must send the same bytes"
        );
        assert_eq!(
            requests[0].1,
            client.wire_body(&streaming_request().with_streaming()).expect("body").payload,
            "a retry sends the bytes a first build gives"
        );
        assert_eq!(
            *delays.lock().unwrap(),
            vec![Duration::ZERO, Duration::ZERO],
            "retry-after-ms outranks retry-after"
        );
    }

    #[tokio::test]
    async fn x_should_retry_false_stops_the_ladder_on_a_status_it_would_retry() {
        for (status, error_type) in [
            ("429 Too Many Requests", "rate_limit_error"),
            ("500 Internal Server Error", "api_error"),
            ("529 Overloaded", "overloaded_error"),
        ] {
            let (addr, server) = spawn_scripted_server(vec![refusal(
                status,
                "x-should-retry: false\r\nretry-after-ms: 0\r\n",
                error_type,
                "not this time",
            )])
            .await;
            let client = AnthropicClient::new("token")
                .with_base_url(format!("http://{addr}"))
                .with_retry_policy(3, Duration::from_millis(1), Duration::from_millis(5));

            let error = tokio::time::timeout(LADDER_BUDGET, client.stream_message(&streaming_request()))
                .await
                .expect("the ladder ends at once")
                .expect_err("a status the server says not to retry is the answer");
            server.await.unwrap();

            assert!(
                matches!(&error, ApiError::Api { status: code, .. } if status.starts_with(code.as_str())),
                "{status}: the first answer goes up as it came, not as an exhausted ladder: {error:?}"
            );
            assert!(!error.is_retryable(), "{status}: x-should-retry: false outranks the status: {error:?}");
            assert_eq!(error.retry_after(), Some(Duration::ZERO), "{status}: the hint still rides up: {error:?}");
        }
    }

    #[tokio::test]
    async fn x_should_retry_true_retries_a_status_it_would_not() {
        let (addr, server) = spawn_scripted_server(vec![
            refusal(
                "400 Bad Request",
                "x-should-retry: true\r\nretry-after-ms: 0\r\n",
                "invalid_request_error",
                "try again",
            ),
            answered(),
        ])
        .await;
        let client = AnthropicClient::new("token")
            .with_base_url(format!("http://{addr}"))
            .with_retry_policy(3, Duration::from_millis(1), Duration::from_millis(5));

        let mut stream = tokio::time::timeout(LADDER_BUDGET, client.stream_message(&streaming_request()))
            .await
            .expect("the ladder ends at once")
            .expect("a 400 the server says to retry is retried");
        while stream.next_event().await.expect("event parses").is_some() {}

        assert_eq!(server.await.unwrap().len(), 2, "the 400 and the answer");
    }

    /// A retry that changes the request builds its body again: once the
    /// surface refuses per-message effort, the retry carries the effort at
    /// the top level and no effort-only message. In a process of its own:
    /// the refusal holds for the rest of the process.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_retry_that_changes_the_request_builds_its_body_again() {
        if !test_own_process::is_child() {
            test_own_process::run(|_| env_lock());
            return;
        }
        let _guard = env_lock();
        let _reset = ResetRegistryOnDrop;
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
        let session = format!("retry-rebuilds-body-{}-{nonce}", std::process::id());
        let home = std::env::temp_dir().join(format!("zo-{session}"));
        let _home = EnvVarGuard::set("ZO_CONFIG_HOME", Some(home.to_str().expect("utf8 home")));
        let _ceilings = EnvVarGuard::set(super::super::super::MODEL_EFFORT_CEILINGS_ENV, None);
        let (addr, server) = spawn_scripted_server(vec![
            answered(),
            refusal(
                "400 Bad Request",
                "",
                "invalid_request_error",
                "output_config.effort requires a model that supports per-turn effort; this model does not",
            ),
            answered(),
        ])
        .await;
        let client = AnthropicClient::new("test-key")
            .with_base_url(format!("http://{addr}"))
            .with_prompt_cache(crate::PromptCache::new(session));
        assert!(crate::effort_change_keeps_the_cache("claude-sonnet-5-5"));
        let first = sonnet_request_at(crate::types::EffortLevel::Xhigh, vec![InputMessage::user_text("hi")]);
        let mut stream = client.stream_message(&first).await.expect("the first request is answered");
        while stream.next_event().await.expect("event parses").is_some() {}
        let changed = sonnet_request_at(crate::types::EffortLevel::Max, vec![
            InputMessage::user_text("hi"),
            InputMessage {
                role: "assistant".to_string(),
                content: vec![InputContentBlock::Text {
                    text: "hello".to_string(),
                    cache_control: None,
                }],
                thought_signature: None,
                reasoning_replay: None,
            },
            InputMessage::user_text("please refactor this module"),
        ]);
        let before = bodies_built();

        let mut stream = tokio::time::timeout(LADDER_BUDGET, client.stream_message(&changed))
            .await
            .expect("the refusal is answered at once")
            .expect("the retry without per-message effort is answered");
        while stream.next_event().await.expect("event parses").is_some() {}
        let built = bodies_built() - before;
        let requests = server.await.unwrap();
        let _ = std::fs::remove_dir_all(&home);

        assert_eq!(built, 2, "the retry after the refusal must build its body again");
        let messages = |at: usize| {
            let body: serde_json::Value = serde_json::from_slice(&requests[at].1).expect("request body");
            body["messages"].as_array().expect("messages").len()
        };
        assert_eq!(messages(1), 4, "the refused attempt carried the effort-only message");
        assert_eq!(messages(2), 3, "the retry dropped it");
        let top_level = |at: usize| {
            let body: serde_json::Value = serde_json::from_slice(&requests[at].1).expect("request body");
            body["output_config"]["effort"].as_str().map(str::to_string)
        };
        assert_eq!(
            [0, 1, 2].map(top_level),
            ["xhigh", "xhigh", "max"].map(|level| Some(level.to_string())),
            "the retry asks for the changed level at the top"
        );
        assert!(
            !requests[2].0.contains("mid-conversation-output-config"),
            "the retry dropped the per-message effort beta: {}",
            requests[2].0
        );
        assert!(
            !crate::effort_change_keeps_the_cache("claude-sonnet-5-5"),
            "from here on a changed effort moves the top level, which the cache is keyed on"
        );
    }
}

mod wire_bytes {
    use super::*;
    use crate::providers::cloud_gateway::{BedrockAuth, CloudGateway};
    use crate::types::{
        CacheControl, DocumentSource, EffortLevel, ImageSource, SystemBlock, ToolDefinition,
        ToolResultContentBlock,
    };
    use serde_json::{json, Value};

    fn image(data: String) -> ImageSource {
        ImageSource { kind: "base64".into(), media_type: "image/png".into(), data }
    }

    fn rich_request() -> MessageRequest {
        let mut request = req("claude-opus-4-8", Some(ThinkingConfig::enabled(16_000)));
        request.system = Some(vec![SystemBlock::Text {
            text: "instructions".into(), cache_control: Some(CacheControl::ephemeral_1h()),
        }, SystemBlock::text("more")]);
        request.tools = Some(vec![ToolDefinition {
            name: "inspect".into(), description: Some("Inspect a file".into()),
            input_schema: json!({"type":"object", "properties":{"path":{"type":"string"}}}),
        }]);
        request.tool_choice = Some(ToolChoice::Tool { name: "inspect".into() });
        let mut assistant = assistant_with_thinking();
        assistant.content.extend([
            InputContentBlock::RedactedThinking { data: "opaque".into() },
            InputContentBlock::ToolUse {
                id: "tool".into(), name: "inspect".into(), input: json!({"path":"abc", "a":1.5}),
                cache_control: None,
            },
        ]);
        let mut user = InputMessage::user_with_images("quotes \"\n Ω", vec![image("AAAA".into())]);
        user.content.extend([
            InputContentBlock::Document {
                source: DocumentSource::Base64 { media_type: "application/pdf".into(), data: "BBBB".into() },
                cache_control: None,
            },
            InputContentBlock::ToolResult {
                tool_use_id: "tool".into(), is_error: true, cache_control: None,
                content: vec![
                    ToolResultContentBlock::Image { source: image("CCCC".into()) },
                    ToolResultContentBlock::Text { text: "result".into() },
                    ToolResultContentBlock::Json { value: json!({"z":[true,null],"a":1}) },
                ],
            },
        ]);
        request.messages.extend([assistant, user]);
        request
    }

    // Materialize the original owned request and use the pre-optimization
    // profile, effort insertion and gateway path as a byte oracle.
    fn reference(client: &AnthropicClient, request: &MessageRequest, gateway: Option<&CloudGateway>) -> Vec<u8> {
        let mut owned = request.clone();
        let wire = normalize_thinking_for_wire(request);
        let wire = strip_thinking_blocks_when_disabled(wire);
        let wire = bind_thinking_for_wire(normalize_tool_choice_for_wire(wire), gateway.is_none());
        owned.thinking = wire.thinking;
        owned.tool_choice = wire.tool_choice;
        owned.output_config = wire.output_config;
        if let std::borrow::Cow::Owned(messages) = wire.messages {
            owned.messages = messages;
        }
        let mut body = client.request_profile.render_json_body(&owned).unwrap();
        let model = crate::providers::wire_model_for_request(&request.model, request.reasoning_request());
        if model != request.model {
            body["model"] = Value::String(model);
        }
        client.mark_effort_changes(&request.model, gateway.is_some(), &mut body);
        if let Some(gateway) = gateway {
            gateway.adapt_body(&mut body);
        }
        serde_json::to_vec(&body).unwrap()
    }

    #[test]
    fn count_tokens_matches_the_original_map_with_and_without_optional_fields() {
        for mut request in [req("claude-haiku-4-5", None), rich_request()] {
            request.messages[0].content.push(InputContentBlock::Text {
                text: "marked".into(), cache_control: Some(CacheControl::ephemeral()),
            });
            let mut expected = json!({"model":crate::wire_model_id(&request.model), "messages":request.messages});
            if let Some(system) = &request.system {
                expected["system"] = json!(system);
            }
            if let Some(tools) = &request.tools {
                expected["tools"] = json!(tools);
            }
            let actual = super::super::wire::count_tokens_body(&request).unwrap();
            assert_eq!(actual, serde_json::to_vec(&expected).unwrap());
        }
    }

    #[test]
    fn wire_body_matches_the_original_tree_including_cache_defaults_and_both_gateways() {
        static BEDROCK: std::sync::LazyLock<CloudGateway> = std::sync::LazyLock::new(|| CloudGateway::Bedrock {
            base_url: "https://example.test".into(), auth: BedrockAuth::Bearer(String::new()),
        });
        static VERTEX: std::sync::LazyLock<CloudGateway> = std::sync::LazyLock::new(|| CloudGateway::Vertex {
            base_url: "https://example.test".into(), project: "example".into(), region: "test".into(),
        });
        let mut stripped = rich_request();
        stripped.model = "claude-haiku-4-5".into();
        stripped.thinking = None;
        stripped.stream = false;
        let mut forced = rich_request();
        forced.model = "claude-fable-5-1".into();
        forced.messages[0].content.push(InputContentBlock::Text {
            text: "cached".into(), cache_control: Some(CacheControl::ephemeral_1h()),
        });
        let mut legacy = req("claude-haiku-4-5", Some(ThinkingConfig::enabled(1024)));
        legacy.stream = false;
        for request in [legacy, rich_request(), stripped, forced] {
            for gateway in [None, Some(&*VERTEX), Some(&*BEDROCK)] {
                let client = || AnthropicClient::new("test").with_extra_body_param("metadata", json!({"example":true}));
                let expected = reference(&client(), &request, gateway);
                let wire = client().wire_body_for(&request, gateway).unwrap();
                assert_eq!(&wire.payload[..], expected, "{} {gateway:?}", request.model);
            }
        }
    }

    #[test]
    fn wire_body_matches_the_original_effort_changes_and_profile_overrides() {
        for override_messages in [false, true] {
            let client = || {
                let client = AnthropicClient::new("test");
                if override_messages {
                    client.with_extra_body_param("messages", json!([{"role":"user", "content":"override"}]))
                } else {
                    client
                }
            };
            let old = client();
            let new = client();
            let mut request = req("claude-opus-5-5", None);
            for effort in [EffortLevel::Low, EffortLevel::High, EffortLevel::Medium] {
                request.effort = Some(effort);
                let expected = reference(&old, &request, None);
                let wire = new.wire_body(&request).unwrap();
                assert_eq!(&wire.payload[..], expected);
                assert_eq!(wire.effort_marked, effort != EffortLevel::Low);
                assert_eq!(wire.effort.as_deref(), Some(effort.key()), "the ledger's row names the change, not the conversation's first level");
                request.messages.extend([assistant_with_thinking(), InputMessage::user_text("again")]);
            }
        }
    }

    /// Inside a tool loop a new level waits for the next message: the row
    /// names the level the answer is still written at, not the one asked for.
    #[test]
    fn a_level_asked_for_inside_a_tool_loop_is_not_recorded_before_it_applies() {
        let client = AnthropicClient::new("test");
        let mut request = req("claude-opus-5-5", None);
        request.effort = Some(EffortLevel::High);
        client.wire_body(&request).unwrap();
        request.messages.extend([assistant_with_thinking(), InputMessage::user_tool_result("tool", "ok", false)]);
        request.effort = Some(EffortLevel::Max);

        let wire = client.wire_body(&request).unwrap();

        assert_eq!((wire.effort_marked, wire.effort.as_deref()), (false, Some("high")));
    }

    fn large_fields(messages: &[InputMessage]) -> [&str; 2] {
        let InputContentBlock::Image { source, .. } = &messages[1].content[0] else { panic!("image") };
        let InputContentBlock::ToolResult { content, .. } = &messages[2].content[0] else { panic!("result") };
        let ToolResultContentBlock::Text { text } = &content[0] else { panic!("result text") };
        [&source.data, text]
    }

    #[test]
    fn large_history_clone_bytes() {
        // Count backing bytes of the two large strings, not allocator metadata,
        // the caller's input, or the identical final output buffer.
        let mut request = req("claude-opus-4-8", Some(ThinkingConfig::enabled(16_000)));
        request.messages.push(InputMessage::user_with_images("look", vec![image("A".repeat(3 * 1024 * 1024))]));
        request.messages.push(InputMessage::user_tool_result("tool", "x".repeat(1024 * 1024), false));
        let client = AnthropicClient::new("test");
        let start = std::time::Instant::now();
        let old_bytes = reference(&client, &request, None);
        let old_elapsed = start.elapsed();
        let start = std::time::Instant::now();
        let wire = client.wire_body(&request).unwrap();
        let elapsed = start.elapsed();
        assert!(wire.payload == old_bytes);

        let old = request.clone();
        let tree = client.request_profile.render_json_body(&old).unwrap();
        let normalized = normalize_thinking_for_wire(&request);
        let original = large_fields(&request.messages);
        let cloned = large_fields(&old.messages);
        let current = large_fields(&normalized.messages);
        let values = [
            tree["messages"][1]["content"][0]["source"]["data"].as_str().unwrap(),
            tree["messages"][2]["content"][0]["content"][0]["text"].as_str().unwrap(),
        ];
        let mut copied = 0;
        let mut borrowed = 0;
        for index in 0..original.len() {
            assert_ne!(cloned[index].as_ptr(), original[index].as_ptr());
            assert_ne!(values[index].as_ptr(), cloned[index].as_ptr());
            copied += cloned[index].len() + values[index].len();
            if current[index].as_ptr() != original[index].as_ptr() {
                borrowed += current[index].len();
            }
        }
        assert_eq!((copied, borrowed), (8 * 1024 * 1024, 0));
        eprintln!("large backing strings: request clone + tree = {copied} bytes, borrowed = {borrowed} bytes; wire = {} bytes; old {old_elapsed:?}, new {elapsed:?}", wire.payload.len());
    }
}
