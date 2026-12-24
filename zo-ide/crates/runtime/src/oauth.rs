//! OAuth credential helpers for the runtime.
//!
//! The filesystem persistence and PKCE primitives are the single source of
//! truth in [`api::oauth_store`] (the `runtime` crate depends on `api`). They
//! are re-exported here so existing `runtime::oauth::*` consumers compile
//! unchanged. The only logic that lives in this module is the per-server MCP
//! token storage, which layers a nested `mcp_oauth` map on top of the shared
//! credentials file and is needed only by the runtime.

use std::io;

use serde::Deserialize;
use serde_json::{Map, Value};

pub use api::oauth_store::{
    clear_oauth_credentials, clear_openai_oauth, code_challenge_s256, credentials_path,
    generate_pkce_pair, generate_state, load_oauth_credentials, load_openai_oauth,
    loopback_redirect_uri, save_oauth_credentials, save_openai_oauth,
};
pub use core_types::oauth::{parse_oauth_callback_query, parse_oauth_callback_request_target};
// Re-export OAuth types from core-types so that existing consumers of
// `runtime::OAuthTokenSet`, etc. continue to compile unchanged.
pub use core_types::{
    OAuthAuthorizationRequest, OAuthCallbackParams, OAuthConfig, OAuthRefreshRequest, OAuthTokenExchangeRequest,
    OAuthTokenSet, OpenAiOAuthTokens, PkceChallengeMethod, PkceCodePair,
};

// --- Per-server MCP OAuth token storage ---
//
// MCP tokens are keyed by server name under a nested `mcp_oauth` object in the
// shared credentials file, built on the public `api::oauth_store` primitives.
// Beside the token an entry keeps the address of the server that gave it, and
// what a refresh needs ([`McpTokenIssuer`]).

const MCP_OAUTH_KEY: &str = "mcp_oauth";
const SERVER_URL_KEY: &str = "serverUrl";

/// Where the token of a sign-in is refreshed, and as which client.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpTokenIssuer {
    pub(crate) token_url: String,
    pub(crate) client_id: String,
    #[serde(default)]
    pub(crate) client_secret: Option<String>,
}

/// Load the OAuth token that the MCP server `server_name` gave at `server_url`.
///
/// A name can come to point to another address, and a token is a secret
/// between zo and the server that gave it: at another address there is none.
/// Nor is there one in an entry without an address, as older versions of zo
/// write it, because nobody can tell which server gave it.
pub fn load_mcp_oauth_token(
    server_name: &str,
    server_url: &str,
) -> io::Result<Option<OAuthTokenSet>> {
    Ok(load_mcp_sign_in(server_name, server_url)?.map(|(token, _)| token))
}

/// [`load_mcp_oauth_token`], and with it whom a refresh asks.
pub(crate) fn load_mcp_sign_in(
    server_name: &str,
    server_url: &str,
) -> io::Result<Option<(OAuthTokenSet, Option<McpTokenIssuer>)>> {
    let root = api::oauth_store::read_credentials_root(&credentials_path()?)?;
    let Some(entry) = root
        .get(MCP_OAUTH_KEY)
        .and_then(|servers| servers.get(server_name))
        .filter(|entry| entry.get(SERVER_URL_KEY).and_then(Value::as_str) == Some(server_url))
    else {
        return Ok(None);
    };
    let token = api::oauth_store::token_set_from_value(entry)?;
    Ok(Some((token, McpTokenIssuer::deserialize(entry).ok())))
}

/// Save the OAuth token that the MCP server `server_name` at `server_url` got
/// from the sign-in `config` describes.
pub fn save_mcp_oauth_token(
    server_name: &str,
    server_url: &str,
    config: &OAuthConfig,
    token_set: &OAuthTokenSet,
) -> io::Result<()> {
    api::oauth_store::update_credentials_root(&credentials_path()?, |root| {
        let mcp_oauth = root
            .entry(MCP_OAUTH_KEY)
            .or_insert_with(|| Value::Object(Map::new()));
        let servers = mcp_oauth.as_object_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "mcp_oauth must be an object")
        })?;
        let mut entry = api::oauth_store::token_set_to_value(token_set)?;
        entry[SERVER_URL_KEY] = Value::from(server_url);
        entry["tokenUrl"] = Value::from(config.token_url.as_str());
        entry["clientId"] = Value::from(config.client_id.as_str());
        entry["clientSecret"] = Value::from(config.client_secret.clone());
        servers.insert(server_name.to_owned(), entry);
        Ok(())
    })
}

/// Put a refreshed token in the place of the access token `spent`. Whoever
/// signed in or out while the refresh ran is not overruled.
pub(crate) fn replace_mcp_oauth_token(
    server_name: &str,
    spent: &str,
    token_set: &OAuthTokenSet,
) -> io::Result<()> {
    api::oauth_store::update_credentials_root(&credentials_path()?, |root| {
        let entry = root
            .get_mut(MCP_OAUTH_KEY)
            .and_then(|servers| servers.get_mut(server_name))
            .and_then(Value::as_object_mut)
            .filter(|entry| entry.get("accessToken").and_then(Value::as_str) == Some(spent));
        if let (Some(entry), Value::Object(fresh)) =
            (entry, api::oauth_store::token_set_to_value(token_set)?)
        {
            entry.extend(fresh);
        }
        Ok(())
    })
}

/// Forget the sign-in to a specific MCP server: its token, and the client that
/// zo registered with it.
pub fn clear_mcp_oauth_token(server_name: &str) -> io::Result<()> {
    api::oauth_store::update_credentials_root(&credentials_path()?, |root| {
        if let Some(servers) = root.get_mut(MCP_OAUTH_KEY).and_then(Value::as_object_mut) {
            servers.remove(server_name);
        }
        Ok(())
    })?;
    crate::mcp_oauth::forget_registered_client(server_name)
}

/// List all MCP servers with stored OAuth tokens.
pub fn list_mcp_oauth_servers() -> io::Result<Vec<String>> {
    let root = api::oauth_store::read_credentials_root(&credentials_path()?)?;
    let Some(servers) = root.get(MCP_OAUTH_KEY).and_then(Value::as_object) else {
        return Ok(Vec::new());
    };
    Ok(servers.keys().cloned().collect())
}

/// Check if a stored MCP token is expired (with 60-second buffer).
#[must_use]
pub fn is_mcp_token_expired(token: &OAuthTokenSet) -> bool {
    let Some(expires_at) = token.expires_at else {
        return false;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    now + 60 >= expires_at
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{
        is_mcp_token_expired, list_mcp_oauth_servers, load_mcp_oauth_token, replace_mcp_oauth_token,
        save_mcp_oauth_token, OAuthConfig, OAuthTokenSet,
    };

    const URL: &str = "https://mcp.example.com/mcp";

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::test_env_lock()
    }

    fn temp_config_home() -> std::path::PathBuf {
        temp_config_home_at(now_nanos())
    }

    fn temp_config_home_at(nanos: u128) -> std::path::PathBuf {
        static MADE: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "runtime-oauth-test-{}-{nanos}-{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn now_nanos() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    }

    /// The home is removed again, a bounded while (400 times, 5 ms apart), while
    /// Windows answers a sharing violation or access denied: on CI this cleanup
    /// failed with os error 32, another process (a virus check, say) still
    /// holding a file the test had just written. `plugins`' `rename_over` waits
    /// out the same answers.
    fn remove_home(home: &std::path::Path) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            const SHARING_VIOLATION: i32 = 32;
            for _ in 1..400 {
                match std::fs::remove_dir_all(home) {
                    Err(error)
                        if error.kind() == std::io::ErrorKind::PermissionDenied
                            || error.raw_os_error() == Some(SHARING_VIOLATION) =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    result => return result,
                }
            }
        }
        std::fs::remove_dir_all(home)
    }

    #[test]
    fn mcp_oauth_per_server_round_trip() {
        let _guard = env_lock();
        let config_home = temp_config_home();
        std::env::set_var("ZO_CONFIG_HOME", &config_home);
        let path = super::credentials_path().expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");

        let token_a = OAuthTokenSet {
            access_token: "tok-a".to_string(),
            refresh_token: Some("ref-a".to_string()),
            expires_at: Some(9_999_999_999),
            scopes: vec!["read".to_string()],
        };
        let token_b = OAuthTokenSet {
            access_token: "tok-b".to_string(),
            refresh_token: None,
            expires_at: None,
            scopes: vec![],
        };

        let config = OAuthConfig {
            client_id: "client".to_string(),
            authorize_url: "https://auth.example.com/authorize".to_string(),
            token_url: "https://auth.example.com/token".to_string(),
            callback_port: None,
            manual_redirect_url: None,
            scopes: Vec::new(),
            client_secret: None,
        };
        save_mcp_oauth_token("server-a", URL, &config, &token_a).expect("save a");
        save_mcp_oauth_token("server-b", URL, &config, &token_b).expect("save b");

        assert_eq!(
            load_mcp_oauth_token("server-a", URL).expect("load a"),
            Some(token_a.clone())
        );
        assert_eq!(
            load_mcp_oauth_token("server-b", URL).expect("load b"),
            Some(token_b.clone())
        );
        assert_eq!(load_mcp_oauth_token("server-c", URL).expect("load c"), None);

        let servers = list_mcp_oauth_servers().expect("list");
        assert!(servers.contains(&"server-a".to_string()));
        assert!(servers.contains(&"server-b".to_string()));

        super::clear_mcp_oauth_token("server-a").expect("clear a");
        assert_eq!(
            load_mcp_oauth_token("server-a", URL).expect("load cleared"),
            None
        );
        assert!(load_mcp_oauth_token("server-b", URL)
            .expect("load b after clear a")
            .is_some());

        // A refresh that ends after a sign-out, or after another sign-in, does
        // not undo it.
        replace_mcp_oauth_token("server-a", "tok-a", &token_a).expect("signed out");
        assert_eq!(load_mcp_oauth_token("server-a", URL).expect("load a"), None);
        replace_mcp_oauth_token("server-b", "an older one", &token_a).expect("signed in again");
        assert_eq!(load_mcp_oauth_token("server-b", URL).expect("load b"), Some(token_b));
        replace_mcp_oauth_token("server-b", "tok-b", &token_a).expect("replace b");
        assert_eq!(load_mcp_oauth_token("server-b", URL).expect("load b"), Some(token_a));

        std::env::remove_var("ZO_CONFIG_HOME");
        remove_home(&config_home).expect("cleanup");
    }

    #[test]
    fn is_mcp_token_expired_checks_buffer() {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let fresh = OAuthTokenSet {
            access_token: "t".to_string(),
            refresh_token: None,
            expires_at: Some(now_secs + 300),
            scopes: vec![],
        };
        assert!(!is_mcp_token_expired(&fresh));

        let expiring_soon = OAuthTokenSet {
            expires_at: Some(now_secs + 30), // within 60s buffer
            ..fresh.clone()
        };
        assert!(is_mcp_token_expired(&expiring_soon));

        let no_expiry = OAuthTokenSet {
            expires_at: None,
            ..fresh
        };
        assert!(!is_mcp_token_expired(&no_expiry));
    }

    #[test]
    fn lower_root_mcp_token_clear_stays_cleared() {
        let _guard = env_lock();
        // macOS reads the clock in whole microseconds, so homes made back to
        // back can share one reading: make all three from one.
        let tick = now_nanos();
        let primary = temp_config_home_at(tick);
        let lower = temp_config_home_at(tick);
        let home = temp_config_home_at(tick);
        let prior: Vec<(&str, Option<std::ffi::OsString>)> = ["ZO_CONFIG_HOME", "ZO_HOME", "HOME"]
            .into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect();
        std::env::set_var("ZO_CONFIG_HOME", &primary);
        std::env::set_var("ZO_HOME", &lower);
        std::env::set_var("HOME", &home);

        std::fs::create_dir_all(&lower).expect("lower dir");
        std::fs::write(
            lower.join("credentials.json"),
            r#"{"mcp_oauth":{"server-a":{"accessToken":"tok-a","refreshToken":"ref-a","expiresAt":9999999999,"scopes":["read"],"serverUrl":"https://mcp.example.com/mcp"},"server-b":{"accessToken":"tok-b","refreshToken":null,"expiresAt":null,"scopes":[],"serverUrl":"https://mcp.example.com/mcp"}}}
"#,
        )
        .expect("seed lower mcp tokens");

        // Both lower-root servers are visible through the merged view.
        assert!(load_mcp_oauth_token("server-a", URL).expect("load a").is_some());
        assert!(load_mcp_oauth_token("server-b", URL).expect("load b").is_some());
        let servers = list_mcp_oauth_servers().expect("list");
        assert!(servers.contains(&"server-a".to_string()));
        assert!(servers.contains(&"server-b".to_string()));

        // Primary-only logout of one server.
        super::clear_mcp_oauth_token("server-a").expect("clear a");

        // A fresh read re-merges the untouched lower root; server-a stays gone
        // while the other per-server entry survives.
        assert!(load_mcp_oauth_token("server-a", URL).expect("reload a").is_none());
        assert!(load_mcp_oauth_token("server-b", URL).expect("reload b").is_some());
        assert!(!list_mcp_oauth_servers()
            .expect("relist")
            .contains(&"server-a".to_string()));

        // The primary file records a per-entry `null` tombstone for server-a.
        let primary_json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(primary.join("credentials.json")).expect("primary creds"),
        )
        .expect("primary json");
        assert_eq!(
            primary_json.get("mcp_oauth").and_then(|v| v.get("server-a")),
            Some(&serde_json::Value::Null)
        );

        for (key, value) in prior {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
        let _ = std::fs::remove_dir_all(&primary);
        let _ = std::fs::remove_dir_all(&lower);
        let _ = std::fs::remove_dir_all(&home);
    }
}
