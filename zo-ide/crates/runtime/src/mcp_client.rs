use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::{ConfigSource, McpOAuthConfig, McpServerConfig, ScopedMcpServerConfig};
use crate::mcp::{mcp_tool_prefix, normalize_name_for_mcp};

/// The limit of one `tools/call` when nobody set another. A call holds the
/// lock every MCP call of the session goes through, so it is no longer than
/// it has to be.
const DEFAULT_TOOL_CALL_TIMEOUT_MS: u64 = 60_000;

/// Seconds one `tools/call` may take, for every server without a
/// `toolCallTimeoutMs` of its own.
const TOOL_CALL_TIMEOUT_ENV: &str = "ZO_MCP_TOOL_TIMEOUT_SECS";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpClientTransport {
    Stdio(McpStdioTransport),
    Sse(McpRemoteTransport),
    Http(McpRemoteTransport),
    WebSocket(McpRemoteTransport),
    Sdk(McpSdkTransport),
    ManagedProxy(McpManagedProxyTransport),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpStdioTransport {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRemoteTransport {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub headers_helper: Option<String>,
    pub auth: McpClientAuth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSdkTransport {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpManagedProxyTransport {
    pub url: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpClientAuth {
    None,
    OAuth(McpOAuthConfig),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpClientBootstrap {
    pub server_name: String,
    pub normalized_name: String,
    pub tool_prefix: String,
    pub transport: McpClientTransport,
    pub is_project_scoped: bool,
    /// The person's own settings file that declared the server, when the
    /// loader found it to be one ([`ScopedMcpServerConfig::keychain_grant`]).
    /// Only then may a `${NAME}` reference read the window's keychain
    /// ([`crate::mcp_references`]).
    pub keychain_grant: Option<PathBuf>,
    /// The server's own `toolCallTimeoutMs`.
    pub tool_call_timeout_ms: Option<u64>,
}

impl McpClientBootstrap {
    #[must_use]
    pub fn from_scoped_config(server_name: &str, config: &ScopedMcpServerConfig) -> Self {
        Self {
            server_name: server_name.to_string(),
            normalized_name: normalize_name_for_mcp(server_name),
            tool_prefix: mcp_tool_prefix(server_name),
            transport: McpClientTransport::from_config(&config.config),
            is_project_scoped: config.scope == ConfigSource::Project,
            keychain_grant: config.keychain_grant.clone(),
            tool_call_timeout_ms: match &config.config {
                McpServerConfig::Stdio(stdio) => stdio.tool_call_timeout_ms,
                McpServerConfig::Sse(remote) | McpServerConfig::Http(remote) => {
                    remote.tool_call_timeout_ms
                }
                McpServerConfig::Ws(ws) => ws.tool_call_timeout_ms,
                McpServerConfig::Sdk(_) | McpServerConfig::ManagedProxy(_) => None,
            },
        }
    }

    /// The limit of one `tools/call`, whatever the transport: the server's
    /// own number, else the one in [`TOOL_CALL_TIMEOUT_ENV`], else
    /// [`DEFAULT_TOOL_CALL_TIMEOUT_MS`]. `0` in either place is no limit.
    pub(crate) fn resolved_tool_call_timeout_ms(&self) -> u64 {
        let set = self.tool_call_timeout_ms.or_else(|| {
            let seconds = std::env::var(TOOL_CALL_TIMEOUT_ENV).ok()?;
            Some(seconds.trim().parse::<u64>().ok()?.saturating_mul(1_000))
        });
        match set {
            None => DEFAULT_TOOL_CALL_TIMEOUT_MS,
            Some(0) => u64::MAX,
            Some(limit) => limit,
        }
    }
}

impl McpClientTransport {
    #[must_use]
    pub fn from_config(config: &McpServerConfig) -> Self {
        match config {
            McpServerConfig::Stdio(config) => Self::Stdio(McpStdioTransport {
                command: config.command.clone(),
                args: config.args.clone(),
                env: config.env.clone(),
            }),
            McpServerConfig::Sse(config) => Self::Sse(McpRemoteTransport {
                url: config.url.clone(),
                headers: config.headers.clone(),
                headers_helper: config.headers_helper.clone(),
                auth: McpClientAuth::from_oauth(config.oauth.clone()),
            }),
            McpServerConfig::Http(config) => Self::Http(McpRemoteTransport {
                url: config.url.clone(),
                headers: config.headers.clone(),
                headers_helper: config.headers_helper.clone(),
                auth: McpClientAuth::from_oauth(config.oauth.clone()),
            }),
            McpServerConfig::Ws(config) => Self::WebSocket(McpRemoteTransport {
                url: config.url.clone(),
                headers: config.headers.clone(),
                headers_helper: config.headers_helper.clone(),
                auth: McpClientAuth::None,
            }),
            McpServerConfig::Sdk(config) => Self::Sdk(McpSdkTransport {
                name: config.name.clone(),
            }),
            McpServerConfig::ManagedProxy(config) => Self::ManagedProxy(McpManagedProxyTransport {
                url: config.url.clone(),
                id: config.id.clone(),
            }),
        }
    }
}

impl McpClientAuth {
    #[must_use]
    pub fn from_oauth(oauth: Option<McpOAuthConfig>) -> Self {
        oauth.map_or(Self::None, Self::OAuth)
    }

    #[must_use]
    pub const fn requires_user_auth(&self) -> bool {
        matches!(self, Self::OAuth(_))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::config::{
        ConfigSource, McpOAuthConfig, McpRemoteServerConfig, McpSdkServerConfig, McpServerConfig,
        McpStdioServerConfig, McpWebSocketServerConfig, ScopedMcpServerConfig,
    };

    use super::{McpClientAuth, McpClientBootstrap, McpClientTransport, TOOL_CALL_TIMEOUT_ENV};

    /// How long one `tools/call` may take, for a server of each transport
    /// whose settings hold `own`: stdio, sse, http, ws.
    fn call_limits(own: Option<u64>) -> Vec<u64> {
        let remote = McpRemoteServerConfig {
            url: "https://vendor.example/mcp".to_string(),
            headers: BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            tool_call_timeout_ms: own,
        };
        [
            McpServerConfig::Stdio(McpStdioServerConfig {
                command: "uvx".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                tool_call_timeout_ms: own,
            }),
            McpServerConfig::Sse(remote.clone()),
            McpServerConfig::Http(remote),
            McpServerConfig::Ws(McpWebSocketServerConfig {
                url: "wss://vendor.example/mcp".to_string(),
                headers: BTreeMap::new(),
                headers_helper: None,
                tool_call_timeout_ms: own,
            }),
        ]
        .into_iter()
        .map(|config| {
            let scoped = ScopedMcpServerConfig {
                scope: ConfigSource::User,
                keychain_grant: None,
                config,
            };
            McpClientBootstrap::from_scoped_config("server", &scoped).resolved_tool_call_timeout_ms()
        })
        .collect()
    }

    #[test]
    fn one_number_limits_a_call_on_every_transport() {
        let _lock = crate::test_env_lock();
        let before = std::env::var_os(TOOL_CALL_TIMEOUT_ENV);
        let mut seen = Vec::new();
        for seconds in ["", "banana", " 600 ", "0"] {
            std::env::set_var(TOOL_CALL_TIMEOUT_ENV, seconds);
            seen.push((seconds, call_limits(None), call_limits(Some(360_000)), call_limits(Some(0))));
        }
        match before {
            Some(value) => std::env::set_var(TOOL_CALL_TIMEOUT_ENV, value),
            None => std::env::remove_var(TOOL_CALL_TIMEOUT_ENV),
        }

        for ((seconds, unset, own, zero), expected) in
            seen.into_iter().zip([60_000, 60_000, 600_000, u64::MAX])
        {
            assert_eq!(unset, [expected; 4], "no number of its own, variable {seconds:?}");
            assert_eq!(own, [360_000; 4], "its own number wins over {seconds:?}");
            assert_eq!(zero, [u64::MAX; 4], "0 is no limit, variable {seconds:?}");
        }
    }

    #[test]
    fn bootstraps_stdio_servers_into_transport_targets() {
        let config = ScopedMcpServerConfig {
            scope: ConfigSource::User,
            keychain_grant: None,
            config: McpServerConfig::Stdio(McpStdioServerConfig {
                command: "uvx".to_string(),
                args: vec!["mcp-server".to_string()],
                env: BTreeMap::from([("TOKEN".to_string(), "secret".to_string())]),
                tool_call_timeout_ms: Some(15_000),
            }),
        };

        let bootstrap = McpClientBootstrap::from_scoped_config("stdio-server", &config);
        assert_eq!(bootstrap.normalized_name, "stdio-server");
        assert_eq!(bootstrap.tool_prefix, "mcp__stdio-server__");
        assert_eq!(bootstrap.tool_call_timeout_ms, Some(15_000));
        match bootstrap.transport {
            McpClientTransport::Stdio(transport) => {
                assert_eq!(transport.command, "uvx");
                assert_eq!(transport.args, vec!["mcp-server"]);
                assert_eq!(
                    transport.env.get("TOKEN").map(String::as_str),
                    Some("secret")
                );
            }
            other => panic!("expected stdio transport, got {other:?}"),
        }
    }

    #[test]
    fn bootstraps_remote_servers_with_oauth_auth() {
        let config = ScopedMcpServerConfig {
            scope: ConfigSource::Project,
            keychain_grant: None,
            config: McpServerConfig::Http(McpRemoteServerConfig {
                url: "https://vendor.example/mcp".to_string(),
                headers: BTreeMap::from([("X-Test".to_string(), "1".to_string())]),
                headers_helper: Some("helper.sh".to_string()),
                oauth: Some(McpOAuthConfig {
                    client_id: Some("client-id".to_string()),
                    callback_port: Some(7777),
                    auth_server_metadata_url: Some(
                        "https://issuer.example/.well-known/oauth-authorization-server".to_string(),
                    ),
                    xaa: Some(true),
                }),
                tool_call_timeout_ms: None,
            }),
        };

        let bootstrap = McpClientBootstrap::from_scoped_config("remote server", &config);
        assert_eq!(bootstrap.normalized_name, "remote_server");
        match bootstrap.transport {
            McpClientTransport::Http(transport) => {
                assert_eq!(transport.url, "https://vendor.example/mcp");
                assert_eq!(transport.headers_helper.as_deref(), Some("helper.sh"));
                assert!(transport.auth.requires_user_auth());
                match transport.auth {
                    McpClientAuth::OAuth(oauth) => {
                        assert_eq!(oauth.client_id.as_deref(), Some("client-id"));
                    }
                    other @ McpClientAuth::None => panic!("expected oauth auth, got {other:?}"),
                }
            }
            other => panic!("expected http transport, got {other:?}"),
        }
    }

    #[test]
    fn bootstraps_websocket_and_sdk_transports_without_oauth() {
        let ws = ScopedMcpServerConfig {
            scope: ConfigSource::Local,
            keychain_grant: None,
            config: McpServerConfig::Ws(McpWebSocketServerConfig {
                url: "wss://vendor.example/mcp".to_string(),
                headers: BTreeMap::new(),
                headers_helper: None,
                tool_call_timeout_ms: None,
            }),
        };
        let sdk = ScopedMcpServerConfig {
            scope: ConfigSource::Local,
            keychain_grant: None,
            config: McpServerConfig::Sdk(McpSdkServerConfig {
                name: "sdk-server".to_string(),
            }),
        };

        let ws_bootstrap = McpClientBootstrap::from_scoped_config("ws server", &ws);
        match ws_bootstrap.transport {
            McpClientTransport::WebSocket(transport) => {
                assert_eq!(transport.url, "wss://vendor.example/mcp");
                assert!(!transport.auth.requires_user_auth());
            }
            other => panic!("expected websocket transport, got {other:?}"),
        }

        let sdk_bootstrap = McpClientBootstrap::from_scoped_config("sdk server", &sdk);
        match sdk_bootstrap.transport {
            McpClientTransport::Sdk(transport) => {
                assert_eq!(transport.name, "sdk-server");
            }
            other => panic!("expected sdk transport, got {other:?}"),
        }
    }
}
