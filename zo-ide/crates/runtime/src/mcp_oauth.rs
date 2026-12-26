use std::future::Future;
use std::io;
use std::net::TcpListener;
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{McpOAuthConfig, McpRemoteServerConfig};
use crate::oauth::{
    credentials_path, generate_pkce_pair, generate_state, is_mcp_token_expired,
    load_mcp_oauth_token, load_mcp_sign_in, loopback_redirect_uri,
    parse_oauth_callback_request_target, replace_mcp_oauth_token, save_mcp_oauth_token,
    OAuthTokenSet, PkceCodePair,
};
use core_types::{
    OAuthAuthorizationRequest, OAuthCallbackParams, OAuthConfig, OAuthRefreshRequest,
    OAuthTokenExchangeRequest,
};

const DEFAULT_CALLBACK_PORT: u16 = 18_923;

/// Trait for opening a browser URL. CLI provides the real implementation.
pub trait BrowserOpener: Send + Sync {
    fn open_url(&self, url: &str) -> io::Result<()>;
}

/// Result of an MCP OAuth authentication attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpAuthResult {
    /// Already authenticated with a valid token.
    AlreadyAuthenticated { server: String },
    /// Successfully completed OAuth flow.
    Authenticated { server: String, scopes: Vec<String> },
    /// Token was refreshed without user interaction.
    Refreshed { server: String },
    /// OAuth flow failed.
    Failed { server: String, reason: String },
}

/// Build an [`OAuthConfig`] from the MCP-specific config, filling defaults.
///
/// The sign-in and token endpoints come from the RFC 8414 metadata at
/// `auth_server_metadata_url`. Without that URL, or when its document cannot be
/// read, zo does not know where the server signs in: it stops with an error
/// that says what is missing rather than sending the person — and then the
/// authorization code — to a placeholder host.
pub fn mcp_oauth_to_config(server_name: &str, mcp_oauth: &McpOAuthConfig) -> io::Result<OAuthConfig> {
    use crate::config::mcp_keys as keys;
    let Some(metadata_url) = mcp_oauth.auth_server_metadata_url.as_ref() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "MCP server '{server_name}' has an {oauth} block without {key}, so zo does not know where it signs in: \
                 add {oauth}.{key} with the server's OAuth metadata URL; the block's {client_id} and {callback_port} stay as they are",
                oauth = keys::OAUTH,
                key = keys::AUTH_SERVER_METADATA_URL,
                client_id = keys::CLIENT_ID,
                callback_port = keys::CALLBACK_PORT,
            ),
        ));
    };
    let metadata = fetch_oauth_metadata(metadata_url).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "MCP server '{server_name}': could not read the OAuth metadata at {metadata_url} ({error}), \
                 so zo does not know the server's sign-in and token endpoints"
            ),
        )
    })?;

    let port = mcp_oauth.callback_port.unwrap_or(DEFAULT_CALLBACK_PORT);
    let (client_id, client_secret) =
        resolve_client_credentials(server_name, mcp_oauth, &metadata, port);

    Ok(OAuthConfig {
        client_id,
        authorize_url: metadata.authorization_endpoint,
        token_url: metadata.token_endpoint,
        callback_port: mcp_oauth.callback_port,
        manual_redirect_url: None,
        scopes: Vec::new(),
        client_secret,
    })
}

/// RFC 8414 OAuth Authorization Server Metadata (the subset zo uses).
#[derive(Debug, Clone)]
#[allow(clippy::struct_field_names)]
struct OAuthServerMetadata {
    authorization_endpoint: String,
    token_endpoint: String,
    /// RFC 7591 Dynamic Client Registration endpoint, when advertised.
    registration_endpoint: Option<String>,
}

/// A client registered via RFC 7591 DCR, cached in `registered_clients.json` so
/// zo registers once per MCP server rather than on every auth attempt.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RegisteredClient {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    /// The token endpoint of the authorization server that registered it: the
    /// only one its secret is sent to.
    #[serde(default)]
    token_url: Option<String>,
}

/// Fetch RFC 8414 OAuth Authorization Server Metadata and extract the endpoints
/// zo needs (authorization, token, and — for DCR — registration).
fn fetch_oauth_metadata(metadata_url: &str) -> io::Result<OAuthServerMetadata> {
    let body: serde_json::Value = run_http(async {
        let client = api::sync_bridge::http_client().map_err(io::Error::other)?;

        let response = client
            .get(metadata_url)
            .timeout(std::time::Duration::from_secs(10))
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;

        if !response.status().is_success() {
            return Err(io::Error::other(format!(
                "OAuth metadata fetch from {metadata_url} failed: HTTP {}",
                response.status()
            )));
        }

        response
            .json()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    })?;

    let authorization_endpoint = body["authorization_endpoint"]
        .as_str()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "OAuth metadata missing authorization_endpoint",
            )
        })?
        .to_string();

    let token_endpoint = body["token_endpoint"]
        .as_str()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "OAuth metadata missing token_endpoint",
            )
        })?
        .to_string();

    let registration_endpoint = body["registration_endpoint"].as_str().map(str::to_string);

    Ok(OAuthServerMetadata {
        authorization_endpoint,
        token_endpoint,
        registration_endpoint,
    })
}

/// Validate endpoints learned from an untrusted discovery document before
/// opening a browser or sending credentials. Explicit user OAuth settings keep
/// their existing behavior; this boundary applies only to remote discovery.
fn validate_discovered_oauth_metadata(
    metadata: &OAuthServerMetadata,
) -> io::Result<OAuthServerMetadata> {
    Ok(OAuthServerMetadata {
        authorization_endpoint: require_web_url(
            &metadata.authorization_endpoint,
            "authorization_endpoint",
        )?,
        token_endpoint: require_web_url(&metadata.token_endpoint, "token_endpoint")?,
        registration_endpoint: metadata
            .registration_endpoint
            .as_deref()
            .map(|url| require_web_url(url, "registration_endpoint"))
            .transpose()?,
    })
}

/// Resolve the OAuth client for an MCP server: an explicitly configured
/// `client_id` wins (the user manages its secret); otherwise reuse a DCR
/// registration cached for this token endpoint; otherwise, if the server
/// advertises a `registration_endpoint`, register dynamically (RFC 7591) and
/// cache it; otherwise fall back to a public default client id.
fn resolve_client_credentials(
    server_name: &str,
    mcp_oauth: &McpOAuthConfig,
    metadata: &OAuthServerMetadata,
    port: u16,
) -> (String, Option<String>) {
    if let Some(client_id) = &mcp_oauth.client_id {
        return (client_id.clone(), None);
    }
    if let Ok(cached) = load_registered_client(server_name) {
        if cached.token_url.as_ref() == Some(&metadata.token_endpoint) {
            return (cached.client_id, cached.client_secret);
        }
    }
    if let Some(registration_endpoint) = &metadata.registration_endpoint {
        if let Ok(registered) = run_http(register_mcp_client_via_dcr(
            registration_endpoint,
            &metadata.token_endpoint,
            port,
        )) {
            // Cache failures are non-fatal — we just re-register next time.
            let _ = save_registered_client(server_name, &registered);
            return (registered.client_id, registered.client_secret);
        }
    }
    ("mcp-client".to_string(), None)
}

/// Register a confidential client via RFC 7591 Dynamic Client Registration,
/// requesting `client_secret_post` so the token exchange can authenticate.
async fn register_mcp_client_via_dcr(
    registration_endpoint: &str,
    token_url: &str,
    port: u16,
) -> io::Result<RegisteredClient> {
    let client = api::sync_bridge::http_client().map_err(io::Error::other)?;

    let redirect_uri = loopback_redirect_uri(port);
    let registration = serde_json::json!({
        "redirect_uris": [redirect_uri],
        "token_endpoint_auth_method": "client_secret_post",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "client_name": "zo",
        "application_type": "native",
    });

    let response = client
        .post(registration_endpoint)
        .timeout(std::time::Duration::from_secs(30))
        .json(&registration)
        .send()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;

    if !response.status().is_success() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "dynamic client registration failed: HTTP {}",
                response.status()
            ),
        ));
    }

    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let client_id = body["client_id"]
        .as_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "DCR response missing client_id"))?
        .to_string();
    let client_secret = body["client_secret"].as_str().map(str::to_string);

    Ok(RegisteredClient {
        client_id,
        client_secret,
        token_url: Some(token_url.to_string()),
    })
}

/// Path to the DCR cache, a 0600 sibling of `credentials.json`.
fn registered_clients_path() -> io::Result<std::path::PathBuf> {
    Ok(credentials_path()?.with_file_name("registered_clients.json"))
}

fn load_registered_client(server_name: &str) -> io::Result<RegisteredClient> {
    let root = api::oauth_store::read_credentials_root(&registered_clients_path()?)?;
    let entry = root
        .get(server_name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no cached registered client"))?;
    serde_json::from_value(entry.clone())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Drop the cached client, so that the next sign-in registers a new one.
pub(crate) fn forget_registered_client(server_name: &str) -> io::Result<()> {
    let path = registered_clients_path()?;
    if !api::oauth_store::read_credentials_root(&path)?.contains_key(server_name) {
        return Ok(());
    }
    api::oauth_store::update_credentials_root(&path, |root| {
        root.remove(server_name);
        Ok(())
    })
}

fn save_registered_client(server_name: &str, client: &RegisteredClient) -> io::Result<()> {
    api::oauth_store::update_credentials_root(&registered_clients_path()?, |root| {
        let value = serde_json::to_value(client)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        root.insert(server_name.to_owned(), value);
        Ok(())
    })
}

/// Authenticate a remote (HTTP/SSE) MCP server.
///
/// 1. Check for a cached, non-expired token that the server still takes.
/// 2. Refresh a cached token that is not, as the sign-in that gave it says.
/// 3. Otherwise, run the full browser-based PKCE flow.
///
/// An explicit per-server `oauth` block is highest priority. When it is absent,
/// this performs bounded native OAuth discovery against the server's endpoint
/// (probe for a `401` Bearer challenge, resolve RFC 9728 / RFC 8414 metadata) and
/// drives the same PKCE flow with the discovered endpoints. The obtained
/// token is stored under `server_name` with the server's address, so subsequent
/// MCP requests to that address inject it regardless of whether settings ever
/// declared an `oauth` block.
///
/// `scopes` are the ones the consent page is asked for, named on the command
/// line (`zo mcp login <name> --scopes a,b`). The consent page asks for them, so
/// no cached token stands in for it. An empty `scopes` leaves whatever the
/// config or discovery decided.
pub fn authenticate_mcp_server_remote_with_scopes(
    server_name: &str,
    remote: &McpRemoteServerConfig,
    scopes: &[String],
    browser: &dyn BrowserOpener,
) -> McpAuthResult {
    // Fast path first: a cached, valid token short-circuits before any network
    // discovery is attempted. Only the server knows of a token it took back, or
    // of the end of one it gave without a date.
    let cached = load_mcp_oauth_token(server_name, &remote.url).ok().flatten();
    if let Some(token) = cached.as_ref().filter(|_| scopes.is_empty()) {
        let refused = |token: &str| run_http(probe_oauth_challenge(&remote.url, Some(token))).is_ok();
        if !is_mcp_token_expired(token) && !refused(&token.access_token) {
            return McpAuthResult::AlreadyAuthenticated {
                server: server_name.to_string(),
            };
        }
        let refresh = refreshed_mcp_token(server_name, &remote.url, &token.access_token);
        if run_http(refresh).is_ok_and(|fresh| !refused(&fresh)) {
            return McpAuthResult::Refreshed {
                server: server_name.to_string(),
            };
        }
    }

    // Explicit config wins and is unchanged; otherwise discover natively. Both
    // block on the network (`run_http`), so they belong in this top-level
    // synchronous context: inside another `run_http` they would panic with
    // "Cannot start a runtime from within a runtime".
    let config = match &remote.oauth {
        Some(mcp_oauth) => mcp_oauth_to_config(server_name, mcp_oauth),
        None => discover_oauth_config(server_name, &remote.url),
    };
    let mut config = match config {
        Ok(config) => config,
        Err(error) => {
            return McpAuthResult::Failed {
                server: server_name.to_string(),
                reason: error.to_string(),
            };
        }
    };
    if !scopes.is_empty() {
        config.scopes = scopes.to_vec();
    }

    // Full PKCE authorization code flow
    match run_pkce_flow(server_name, &remote.url, &config, browser) {
        Ok(result) => result,
        Err(error) => {
            // The server may no longer know the cached client. Its consent page
            // says so to the person only, and here the sign-in just runs out of
            // time.
            let _ = forget_registered_client(server_name);
            McpAuthResult::Failed {
                server: server_name.to_string(),
                reason: error.to_string(),
            }
        }
    }
}

/// Bounded timeout for every native-discovery HTTP probe/fetch, in seconds.
const DISCOVERY_TIMEOUT_SECS: u64 = 10;

/// A parsed `WWW-Authenticate: Bearer …` challenge — the subset of RFC 6750 /
/// RFC 9728 parameters native OAuth discovery needs.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct BearerChallenge {
    /// RFC 9728 protected-resource metadata URL, when advertised.
    resource_metadata: Option<String>,
    /// A direct authorization-server (RFC 8414) metadata URL hint.
    authorization_uri: Option<String>,
    /// The `error` code (e.g. `invalid_token`), retained for diagnostics only.
    error: Option<String>,
}

/// Perform bounded protocol-level OAuth discovery for a configured remote MCP
/// server that declares no explicit `oauth` block, returning a fully-resolved
/// [`OAuthConfig`].
///
/// The endpoint is probed for a `401` Bearer challenge; its parameters resolve an
/// RFC 8414 authorization-server metadata URL (via RFC 9728 protected-resource
/// metadata when advertised, else the endpoint origin's well-known document).
/// That metadata is fetched and validated, and a client id is resolved (cached
/// DCR, dynamic registration, or the public default) — so a discovered server
/// never falls back to placeholder `example.com` endpoints.
fn discover_oauth_config(server_name: &str, endpoint_url: &str) -> io::Result<OAuthConfig> {
    let endpoint = require_web_url(endpoint_url, "MCP endpoint")?;
    let challenge = run_http(probe_oauth_challenge(&endpoint, None))?;
    let metadata_url = resolve_authorization_metadata_url(&endpoint, &challenge)?;
    let metadata = fetch_oauth_metadata(&metadata_url)?;
    let metadata = validate_discovered_oauth_metadata(&metadata)?;

    let discovered = McpOAuthConfig {
        client_id: None,
        callback_port: None,
        auth_server_metadata_url: Some(metadata_url),
        xaa: None,
    };
    let (client_id, client_secret) =
        resolve_client_credentials(server_name, &discovered, &metadata, DEFAULT_CALLBACK_PORT);

    Ok(OAuthConfig {
        client_id,
        authorize_url: metadata.authorization_endpoint,
        token_url: metadata.token_endpoint,
        callback_port: None,
        manual_redirect_url: None,
        scopes: Vec::new(),
        client_secret,
    })
}

/// Probe a remote MCP endpoint for an OAuth (`401` Bearer) challenge, sending
/// `token` when one is given.
///
/// The primary probe is a minimal valid JSON-RPC `initialize` POST carrying a
/// JSON content type and MCP-appropriate `Accept`. If that yields no Bearer
/// challenge, an SSE `text/event-stream` GET is tried as a fallback for servers
/// that only challenge on the event stream.
async fn probe_oauth_challenge(
    endpoint_url: &str,
    token: Option<&str>,
) -> io::Result<BearerChallenge> {
    let client = api::sync_bridge::http_client().map_err(io::Error::other)?;
    let with_token = |request: reqwest::RequestBuilder| match token {
        Some(token) => request.bearer_auth(token),
        None => request,
    };

    let initialize = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "zo", "version": env!("CARGO_PKG_VERSION") },
        },
    });

    let post = with_token(client.post(endpoint_url))
        .timeout(std::time::Duration::from_secs(DISCOVERY_TIMEOUT_SECS))
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(&initialize)
        .send()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;
    if let Some(challenge) = bearer_challenge_from_response(&post) {
        return Ok(challenge);
    }

    let get = with_token(client.get(endpoint_url))
        .timeout(std::time::Duration::from_secs(DISCOVERY_TIMEOUT_SECS))
        .header(reqwest::header::ACCEPT, "text/event-stream")
        .send()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;
    if let Some(challenge) = bearer_challenge_from_response(&get) {
        return Ok(challenge);
    }

    Err(io::Error::other(format!(
        "MCP server at {endpoint_url} did not issue an OAuth challenge \
         (no `WWW-Authenticate: Bearer` on initialize); it may not require OAuth \
         or expects a pre-provisioned token"
    )))
}

/// Extract a Bearer challenge from a response's `WWW-Authenticate` header, if any.
fn bearer_challenge_from_response(response: &reqwest::Response) -> Option<BearerChallenge> {
    let value = response
        .headers()
        .get(reqwest::header::WWW_AUTHENTICATE)?
        .to_str()
        .ok()?;
    parse_bearer_challenge(value)
}

/// Parse a `WWW-Authenticate` header value into a [`BearerChallenge`].
///
/// The scheme is matched case-insensitively; a non-Bearer challenge yields
/// `None`. Parameter names are matched case-insensitively and values may be
/// quoted (with escapes) or bare tokens.
fn parse_bearer_challenge(header_value: &str) -> Option<BearerChallenge> {
    let rest = strip_bearer_scheme(header_value)?;
    let params = parse_www_auth_params(rest);
    let lookup = |name: &str| {
        params
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    };
    Some(BearerChallenge {
        resource_metadata: lookup("resource_metadata"),
        authorization_uri: lookup("authorization_uri"),
        error: lookup("error"),
    })
}

/// Return the parameter list following a leading `Bearer` scheme token
/// (case-insensitive), or `None` when the challenge is not a Bearer challenge.
fn strip_bearer_scheme(header_value: &str) -> Option<&str> {
    let trimmed = header_value.trim_start();
    let scheme_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let (scheme, rest) = trimmed.split_at(scheme_end);
    scheme.eq_ignore_ascii_case("bearer").then_some(rest)
}

/// Parse `key=value` / `key="quoted value"` auth parameters (RFC 7235 style)
/// into ordered pairs. Quoted values may contain commas and backslash escapes.
fn parse_www_auth_params(input: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let mut chars = input.chars().peekable();
    loop {
        while chars
            .peek()
            .is_some_and(|c| c.is_whitespace() || *c == ',')
        {
            chars.next();
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c == ',' || c.is_whitespace() {
                break;
            }
            key.push(c);
            chars.next();
        }
        if key.is_empty() {
            break;
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek() != Some(&'=') {
            // A bare token (e.g. `token68`) with no value — ignore and continue.
            continue;
        }
        chars.next();
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let mut value = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if let Some(escaped) = chars.next() {
                            value.push(escaped);
                        }
                    }
                    '"' => break,
                    _ => value.push(c),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' || c.is_whitespace() {
                    break;
                }
                value.push(c);
                chars.next();
            }
        }
        params.push((key, value));
    }
    params
}

/// Resolve an RFC 8414 authorization-server metadata URL from a Bearer challenge.
///
/// When the challenge advertises `resource_metadata`, RFC 9728 protected-resource
/// metadata is fetched and its first authorization server resolved — unless a
/// usable `authorization_uri` hint is present, which is honored directly. Without
/// `resource_metadata`, the endpoint origin's `/.well-known/oauth-authorization-server`
/// is used as the protocol-level origin fallback.
fn resolve_authorization_metadata_url(
    endpoint_url: &str,
    challenge: &BearerChallenge,
) -> io::Result<String> {
    if let Some(resource_metadata) = &challenge.resource_metadata {
        let resource_metadata = require_web_url(resource_metadata, "resource_metadata")?;
        if let Some(hint) = &challenge.authorization_uri {
            if let Ok(hint) = require_web_url(hint, "authorization_uri") {
                return Ok(hint);
            }
        }
        let protected = run_http(fetch_json(&resource_metadata))?;
        let issuer = protected
            .get("authorization_servers")
            .and_then(serde_json::Value::as_array)
            .and_then(|servers| servers.first())
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "protected-resource metadata at {resource_metadata} lists no authorization_servers"
                    ),
                )
            })?;
        let issuer = require_web_url(issuer, "authorization server issuer")?;
        return Ok(well_known_oauth_metadata_url(&issuer));
    }

    let origin = origin_of(endpoint_url)?;
    Ok(format!("{origin}/.well-known/oauth-authorization-server"))
}

/// Build an RFC 8414 metadata URL for an authorization-server `issuer`. An issuer
/// that already points at a well-known document is used as-is; otherwise the
/// standard well-known suffix is appended.
fn well_known_oauth_metadata_url(issuer: &str) -> String {
    let issuer = issuer.trim_end_matches('/');
    if issuer.contains("/.well-known/") {
        return issuer.to_string();
    }
    format!("{issuer}/.well-known/oauth-authorization-server")
}

/// Fetch and JSON-decode a discovery document with a bounded timeout.
async fn fetch_json(url: &str) -> io::Result<serde_json::Value> {
    let client = api::sync_bridge::http_client().map_err(io::Error::other)?;
    let response = client
        .get(url)
        .timeout(std::time::Duration::from_secs(DISCOVERY_TIMEOUT_SECS))
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;
    if !response.status().is_success() {
        return Err(io::Error::other(format!(
            "metadata fetch from {url} failed: HTTP {}",
            response.status()
        )));
    }
    response
        .json()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Accept only `http(s)` discovery URLs, rejecting any other scheme so a hostile
/// challenge cannot steer discovery at `file:`, `data:`, etc. The URL is echoed
/// (URLs are not secret) but tokens never are.
fn require_web_url(url: &str, what: &str) -> io::Result<String> {
    let trimmed = url.trim();
    let parsed = reqwest::Url::parse(trimmed).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid MCP OAuth {what}: {error}"),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("MCP OAuth {what} must be an HTTP(S) URL without credentials"),
        ));
    }
    Ok(parsed.into())
}

/// Extract the `scheme://authority` origin of an `http(s)` URL.
fn origin_of(url: &str) -> io::Result<String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("MCP endpoint URL is not HTTP(S): {url}"),
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    if authority.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("MCP endpoint URL has no host: {url}"),
        ));
    }
    Ok(format!("{scheme}://{authority}"))
}

/// How long a refresh waits for another one: longer than one takes.
const REFRESH_WAIT: std::time::Duration = std::time::Duration::from_secs(45);

/// A new access token of the MCP server `server_name` at `server_url` in place
/// of `spent`, which has expired or was refused.
///
/// The refresh ends also when its caller is given up, as a call that ran out of
/// time is: the server may have taken the refresh token for good, and then only
/// its answer holds the next one.
pub(crate) async fn refreshed_mcp_token(
    server_name: &str,
    server_url: &str,
    spent: &str,
) -> io::Result<String> {
    let (server_name, server_url, spent) =
        (server_name.to_owned(), server_url.to_owned(), spent.to_owned());
    let refresh = async move { refresh_mcp_token(&server_name, &server_url, &spent).await };
    api::sync_bridge::spawn_detached(refresh).await.map_err(io::Error::other)?
}

/// The refresh of [`refreshed_mcp_token`]. A server may take a refresh token
/// only once, so one refresh runs at a time over all processes of zo, and one
/// that finds another token stored than `spent` uses that and asks nobody.
async fn refresh_mcp_token(server_name: &str, server_url: &str, spent: &str) -> io::Result<String> {
    let _lock = lock_refresh_of(server_name).await?;
    let Some((token, Some(issuer))) = load_mcp_sign_in(server_name, server_url)? else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no sign-in to refresh"));
    };
    if token.access_token != spent {
        return Ok(token.access_token);
    }
    let Some(refresh_token) = token.refresh_token else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no refresh token"));
    };

    let request = OAuthRefreshRequest {
        grant_type: "refresh_token",
        refresh_token: refresh_token.clone(),
        client_id: issuer.client_id,
        scopes: token.scopes.clone(),
        client_secret: issuer.client_secret,
    };
    let _renewal = api::oauth_store::Renewal::begin();
    let response = api::sync_bridge::http_client()
        .map_err(io::Error::other)?
        .post(&issuer.token_url)
        .timeout(std::time::Duration::from_secs(30))
        .form(&request.form_params())
        .send()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;

    if !response.status().is_success() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("token refresh failed: HTTP {}", response.status()),
        ));
    }

    let mut fresh = parse_token_response(response).await?;
    // The answer may leave out what stays as it was (RFC 6749, sections 5.1
    // and 6).
    if fresh.refresh_token.is_none() {
        fresh.refresh_token = Some(refresh_token);
    }
    if fresh.scopes.is_empty() {
        fresh.scopes = token.scopes;
    }
    replace_mcp_oauth_token(server_name, spent, &fresh)?;
    Ok(fresh.access_token)
}

/// The lock one refresh of `server_name` holds, waited for no longer than
/// [`REFRESH_WAIT`].
async fn lock_refresh_of(server_name: &str) -> io::Result<std::fs::File> {
    let name = format!("mcp_refresh_{:x}.lock", Sha256::digest(server_name.as_bytes()));
    let path = credentials_path()?.with_file_name(name);
    let deadline = tokio::time::Instant::now() + REFRESH_WAIT;
    while tokio::time::Instant::now() < deadline {
        if let Some(lock) = api::oauth_store::try_lock_file(&path)? {
            return Ok(lock);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "another refresh did not end"))
}

/// Run the full PKCE authorization code flow.
fn run_pkce_flow(
    server_name: &str,
    server_url: &str,
    config: &OAuthConfig,
    browser: &dyn BrowserOpener,
) -> io::Result<McpAuthResult> {
    let port = config.callback_port.unwrap_or(DEFAULT_CALLBACK_PORT);
    let pkce = generate_pkce_pair()?;
    let state = generate_state()?;
    let redirect_uri = loopback_redirect_uri(port);

    let auth_url =
        OAuthAuthorizationRequest::from_config(config, redirect_uri.clone(), &state, &pkce)
            .build_url();

    // Listen before the browser opens: a redirect that comes at once, or a
    // preconnect, finds the port listening instead of refused. A port that
    // cannot be listened on opens no consent page whose redirect nobody hears.
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot listen for the OAuth callback on 127.0.0.1:{port}: {error}"),
        )
    })?;

    browser.open_url(&auth_url)?;

    let callback = wait_for_callback_on(&listener)?;

    if callback.state.as_deref() != Some(state.as_str()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "OAuth state mismatch",
        ));
    }

    if let Some(ref error) = callback.error {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "OAuth error: {error}{}",
                callback
                    .error_description
                    .as_deref()
                    .map_or(String::new(), |d| format!(" — {d}"))
            ),
        ));
    }

    let code = callback
        .code
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "OAuth callback missing code"))?;

    let token_set = run_http(exchange_code(
        server_name,
        config,
        &code,
        &state,
        pkce,
        &redirect_uri,
    ))?;
    let scopes = token_set.scopes.clone();
    save_mcp_oauth_token(server_name, server_url, config, &token_set)?;

    Ok(McpAuthResult::Authenticated {
        server: server_name.to_string(),
        scopes,
    })
}

/// Exchange an authorization code for tokens.
async fn exchange_code(
    _server_name: &str,
    config: &OAuthConfig,
    code: &str,
    state: &str,
    pkce: PkceCodePair,
    redirect_uri: &str,
) -> io::Result<OAuthTokenSet> {
    let client = api::sync_bridge::http_client().map_err(io::Error::other)?;

    let exchange = OAuthTokenExchangeRequest::from_config(
        config,
        code,
        state,
        pkce.verifier,
        redirect_uri.to_string(),
    );

    let response = client
        .post(&config.token_url)
        .timeout(std::time::Duration::from_secs(30))
        .form(&exchange.form_params())
        .send()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;

    if !response.status().is_success() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("token exchange failed: HTTP {}", response.status()),
        ));
    }

    parse_token_response(response).await
}

/// Parse a token endpoint JSON response into an `OAuthTokenSet`.
async fn parse_token_response(response: reqwest::Response) -> io::Result<OAuthTokenSet> {
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let access_token = body["access_token"]
        .as_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing access_token"))?
        .to_string();

    let refresh_token = body["refresh_token"].as_str().map(ToString::to_string);
    let expires_in = body["expires_in"].as_u64();
    let expires_at = expires_in.map(|seconds| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() + seconds)
            .unwrap_or(0)
    });

    let scopes: Vec<String> = body["scope"]
        .as_str()
        .map(|s| s.split_whitespace().map(ToString::to_string).collect())
        .unwrap_or_default();

    Ok(OAuthTokenSet {
        access_token,
        refresh_token,
        expires_at,
        scopes,
    })
}

/// Timeout for the OAuth callback listener (120 seconds).
const OAUTH_CALLBACK_TIMEOUT_SECS: u64 = 120;

/// A callback connection that sends this much without ending its first line
/// is not bringing the redirect.
const OAUTH_CALLBACK_LINE_LIMIT: usize = 8 * 1024;

/// Connections held at once while none has brought the redirect; one more
/// lets the oldest go.
const OAUTH_CALLBACK_HELD_LIMIT: usize = 32;

/// A redirect whose head runs past this much is answered with the rest of
/// its head unread: its first line is whole, so it still completes the login.
const OAUTH_CALLBACK_HEAD_LIMIT: usize = 64 * 1024;

/// What a held callback connection has brought so far.
enum RequestLine {
    /// Its first line is whole and so is its head (or it stopped sending, or
    /// its head ran past [`OAUTH_CALLBACK_HEAD_LIMIT`]): it can be answered
    /// without leaving its headers unread, which Linux answers on close with a
    /// reset the browser may show instead of the page.
    Whole(String),
    /// Not yet.
    Partial,
    /// It closed or broke before its first line was whole, or its first line
    /// ran past [`OAUTH_CALLBACK_LINE_LIMIT`].
    Gone,
}

/// Wait for an OAuth callback on `listener`, already bound on the loopback
/// address, so nothing else can take its port first.
///
/// A browser can open a connection before the redirect and send nothing on
/// it yet (a preconnect), or open one and close it unused, so every accepted
/// connection is held and read without waiting: the first to bring a whole
/// request line is the redirect.
fn wait_for_callback_on(listener: &TcpListener) -> io::Result<OAuthCallbackParams> {
    let port = listener.local_addr()?.port();
    // Use non-blocking + poll loop to enforce a deadline on accept().
    listener.set_nonblocking(true)?;

    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(OAUTH_CALLBACK_TIMEOUT_SECS);

    let mut held: Vec<(std::net::TcpStream, Vec<u8>)> = Vec::new();
    let (mut stream, first_line) = 'redirect: loop {
        loop {
            match listener.accept() {
                // macOS hands an accepted socket the listener's non-blocking
                // mode and Linux does not: set it, so no read waits.
                //
                // Setting it fails only when the socket itself is broken, and
                // that connection may be the redirect: the login ends with that
                // cause rather than with a timeout naming no redirect.
                Ok((stream, _addr)) => {
                    stream.set_nonblocking(true).map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!(
                                "the OAuth callback could not read a connection on port \
                                 {port}: {error}"
                            ),
                        )
                    })?;
                    if held.len() == OAUTH_CALLBACK_HELD_LIMIT {
                        drop(held.remove(0));
                    }
                    held.push((stream, Vec::new()));
                }
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        let mut index = 0;
        while index < held.len() {
            let (stream, received) = &mut held[index];
            let status = read_request_line(stream, received);
            match status {
                RequestLine::Whole(line) => break 'redirect (held.remove(index).0, line),
                RequestLine::Partial => index += 1,
                RequestLine::Gone => drop(held.remove(index)),
            }
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "OAuth callback timed out after {OAUTH_CALLBACK_TIMEOUT_SECS}s \
                     — no browser redirect received on port {port}"
                ),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };

    let target = first_line.split_whitespace().nth(1).unwrap_or("/callback");

    let callback = parse_oauth_callback_request_target(target)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));

    // The token is not there yet, so the page does not call the sign-in
    // complete.
    stream.set_nonblocking(false)?;
    let response_body = match &callback {
        Ok(OAuthCallbackParams { code: Some(_), error: None, .. }) => {
            "zo has the answer. You may close this tab: the terminal says whether you are signed in."
        }
        _ => "The sign-in did not complete. The terminal says why.",
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
        response_body.len()
    );
    io::Write::write_all(&mut stream, response.as_bytes())?;

    callback
}

/// Read what `stream` has brought without waiting, and say whether its first
/// line and its head are whole.
fn read_request_line(stream: &mut std::net::TcpStream, received: &mut Vec<u8>) -> RequestLine {
    let mut chunk = [0u8; 4096];
    loop {
        let line_end = received.iter().position(|&byte| byte == b'\n');
        match line_end {
            Some(end) if head_ended(received) || received.len() > OAUTH_CALLBACK_HEAD_LIMIT => {
                return RequestLine::Whole(first_line(received, end));
            }
            None if received.len() > OAUTH_CALLBACK_LINE_LIMIT => return RequestLine::Gone,
            _ => {}
        }
        match io::Read::read(stream, &mut chunk) {
            Ok(0) => {
                return line_end.map_or(RequestLine::Gone, |end| {
                    RequestLine::Whole(first_line(received, end))
                });
            }
            Ok(n) => received.extend_from_slice(&chunk[..n]),
            Err(error) => match error.kind() {
                io::ErrorKind::WouldBlock => return RequestLine::Partial,
                io::ErrorKind::Interrupted => {}
                _ => return RequestLine::Gone,
            },
        }
    }
}

/// Whether `received` holds the blank line that ends a request head.
fn head_ended(received: &[u8]) -> bool {
    received.windows(2).any(|pair| pair == b"\n\n")
        || received.windows(3).any(|three| three == b"\n\r\n")
}

/// The first line of `received`, which ends at `end`, without its line end.
fn first_line(received: &[u8], end: usize) -> String {
    String::from_utf8_lossy(&received[..end])
        .trim_end_matches('\r')
        .to_string()
}

/// Drive an async HTTP future from the synchronous MCP OAuth entry points.
///
/// Delegates to the canonical [`api::sync_bridge::run_blocking`]. The old
/// inline copy here called a bare `Handle::block_on` with no runtime-flavor
/// check and built a fresh runtime per call when no ambient one existed —
/// the per-copy drift the shared bridge exists to eliminate.
fn run_http<F, T>(future: F) -> io::Result<T>
where
    F: Future<Output = io::Result<T>>,
{
    api::sync_bridge::run_blocking(future)
}

/// Get a valid Bearer token for an MCP server, loading from cache.
///
/// Returns `None` if no token given at `server_url` is stored or the token is
/// expired.
#[must_use]
pub fn get_mcp_bearer_token(server_name: &str, server_url: &str) -> Option<String> {
    let token = load_mcp_oauth_token(server_name, server_url).ok()??;
    if is_mcp_token_expired(&token) {
        return None;
    }
    Some(token.access_token)
}

/// The token for a request to an MCP server: the stored one, refreshed first if
/// it has expired. `None` when there is none that could be sent.
pub(crate) async fn mcp_token_for_request(server_name: &str, server_url: &str) -> Option<String> {
    let token = load_mcp_oauth_token(server_name, server_url).ok()??;
    if !is_mcp_token_expired(&token) {
        return Some(token.access_token);
    }
    token.refresh_token?;
    refreshed_mcp_token(server_name, server_url, &token.access_token)
        .await
        .ok()
}

/// Spawn the platform's default browser opener (`open` on macOS, `start` via
/// `cmd` on Windows, `xdg-open` elsewhere) on `url`, returning the first
/// success or an error if no opener is available.
///
/// Single source of truth for launching the user's browser during interactive
/// OAuth flows.
///
/// # Errors
/// Returns an `io::Error` if a launcher is found but fails, or
/// `NotFound` if no supported opener command exists.
/// The launch commands for `target_os`, in the order they are tried. Only a web
/// address (what [`require_web_url`] accepts) gets a plan, and the address is
/// passed as its serialization. The plan is plain data, so the Windows launch
/// can be checked on any host.
///
/// Windows starts the address with `rundll32 url.dll,FileProtocolHandler`, which
/// hands it to `ShellExecute` with no shell. The program is named by its full path
/// under `system_root`, so a program of the same name in the working directory
/// is not the one that runs.
fn browser_opener_plan(
    target_os: &str,
    system_root: Option<&std::ffi::OsStr>,
    address: &str,
) -> io::Result<Vec<(std::path::PathBuf, Vec<String>)>> {
    let address = require_web_url(address, "browser address")?;
    Ok(match target_os {
        "macos" => vec![("open".into(), vec![address])],
        "windows" => {
            let system_root = system_root
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "SystemRoot is not set"))?;
            let rundll32 = std::path::Path::new(system_root)
                .join("System32")
                .join("rundll32.exe");
            vec![(
                rundll32,
                vec!["url.dll,FileProtocolHandler".to_owned(), address],
            )]
        }
        _ => vec![("xdg-open".into(), vec![address])],
    })
}

pub fn open_browser(url: &str) -> io::Result<()> {
    let system_root = std::env::var_os("SystemRoot");
    let plan = browser_opener_plan(std::env::consts::OS, system_root.as_deref(), url)?;
    for (program, args) in plan {
        match Command::new(&program).args(args).spawn() {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no supported browser opener command found",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_opener_hands_the_address_over_without_a_shell() {
        let address = "https://auth.example.test/authorize?client_id=a&state=b|c^d%PATH%";
        let plan = browser_opener_plan(
            "windows",
            Some(std::ffi::OsStr::new("C:\\WINDOWS")),
            address,
        )
        .expect("a web address has a Windows opener");
        let (program, args) = plan.last().expect("one Windows opener");
        assert_ne!(
            program.file_stem().and_then(|stem| stem.to_str()),
            Some("cmd"),
            "cmd reads a bare & in the address as a command separator"
        );
        assert_eq!(args.last().map(String::as_str), Some(address));
    }

    #[test]
    fn only_web_addresses_reach_an_opener() {
        let root = Some(std::ffi::OsStr::new("C:\\WINDOWS"));
        for address in [
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
        ] {
            assert!(
                browser_opener_plan("windows", root, address).is_err(),
                "a non-web address must not reach an opener: {address}"
            );
        }
    }

    #[test]
    fn a_local_web_address_still_reaches_an_opener() {
        let root = Some(std::ffi::OsStr::new("C:\\WINDOWS"));
        assert!(browser_opener_plan("windows", root, "http://localhost:8080/callback").is_ok());
    }

    #[test]
    fn a_non_ascii_address_reaches_the_opener_as_its_ascii_serialization() {
        let address = "https://예시.example/경로?q=a&b=c";
        let plan = browser_opener_plan(
            "windows",
            Some(std::ffi::OsStr::new("C:\\WINDOWS")),
            address,
        )
        .expect("a web address has a Windows opener");
        let (_, args) = plan.last().expect("one Windows opener");
        let argument = args.last().expect("the address argument");
        let serialized = reqwest::Url::parse(address).expect("a parsed address");
        assert!(argument.is_ascii(), "the address is serialized to ASCII: {argument}");
        assert_eq!(argument.as_str(), serialized.as_str());
    }

    /// An oauth block that names no metadata URL leaves zo without a place to
    /// sign in: it says so instead of sending the browser to a placeholder.
    #[test]
    fn an_oauth_block_without_a_metadata_url_is_refused_by_what_it_lacks() {
        let mcp = McpOAuthConfig {
            client_id: None,
            callback_port: Some(9999),
            auth_server_metadata_url: None,
            xaa: None,
        };
        let error = mcp_oauth_to_config("mcp-oauth-defaults-test", &mcp).expect_err("no endpoints");
        let reason = error.to_string();
        assert!(reason.contains("authServerMetadataUrl"), "{reason}");
        assert!(reason.contains("mcp-oauth-defaults-test"), "{reason}");
        assert!(!reason.contains("example.com"), "{reason}");
        assert!(!reason.contains("remove"), "removing the block would lose the person's clientId and callbackPort: {reason}");
    }

    /// A metadata URL whose document cannot be read names the URL and stops;
    /// the token exchange is never pointed at a placeholder host.
    #[test]
    fn an_unreadable_metadata_document_is_refused_and_names_its_url() {
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("a free loopback port")
            .port();
        // Nothing listens there once the probe listener is dropped.
        let metadata_url = format!("http://127.0.0.1:{port}/.well-known/oauth-authorization-server");
        let mcp = McpOAuthConfig {
            client_id: Some("my-client".to_string()),
            callback_port: None,
            auth_server_metadata_url: Some(metadata_url.clone()),
            xaa: Some(true),
        };
        let error = mcp_oauth_to_config("mcp-oauth-provided-test", &mcp).expect_err("unreadable metadata");
        assert!(error.to_string().contains(&metadata_url), "{error}");
    }

    /// Readable metadata supplies both endpoints and the configured client.
    #[test]
    fn mcp_oauth_to_config_takes_endpoints_from_the_metadata() {
        let base = spawn_mock_server(|base| {
            let base = base.to_owned();
            move |method: &str, path: &str, _body: &str| -> MockResponse {
                if method == "GET" && path == "/.well-known/oauth-authorization-server" {
                    return MockResponse::json(&serde_json::json!({
                        "issuer": base,
                        "authorization_endpoint": format!("{base}/authorize"),
                        "token_endpoint": format!("{base}/token"),
                    }));
                }
                MockResponse::ok_empty()
            }
        });
        let mcp = McpOAuthConfig {
            client_id: Some("my-client".to_string()),
            callback_port: None,
            auth_server_metadata_url: Some(format!("{base}/.well-known/oauth-authorization-server")),
            xaa: None,
        };
        let config = mcp_oauth_to_config("mcp-oauth-provided-test", &mcp).expect("metadata read");
        assert_eq!(config.client_id, "my-client");
        assert_eq!(config.authorize_url, format!("{base}/authorize"));
        assert_eq!(config.token_url, format!("{base}/token"));
    }

    #[test]
    fn get_mcp_bearer_token_returns_none_when_no_token() {
        // Use a server name that won't have stored tokens
        let url = "https://mcp.example.com/mcp";
        assert!(get_mcp_bearer_token("nonexistent-test-server-12345", url).is_none());
    }

    struct FakeBrowser {
        opened_url: std::sync::Mutex<Option<String>>,
    }

    impl BrowserOpener for FakeBrowser {
        fn open_url(&self, url: &str) -> io::Result<()> {
            *self.opened_url.lock().unwrap() = Some(url.to_string());
            Ok(())
        }
    }

    // --- Remote MCP OAuth protocol discovery ------------------------------

    #[test]
    fn parse_bearer_challenge_is_case_insensitive_with_quoted_params() {
        let challenge = parse_bearer_challenge(
            r#"bearer REALM="OAuth", Error="invalid_token", Resource_Metadata="https://mcp.example.test/.well-known/oauth-protected-resource""#,
        )
        .expect("a Bearer challenge");
        assert_eq!(
            challenge.resource_metadata.as_deref(),
            Some("https://mcp.example.test/.well-known/oauth-protected-resource")
        );
        assert_eq!(challenge.error.as_deref(), Some("invalid_token"));
    }

    #[test]
    fn parse_bearer_challenge_reads_authorization_uri_hint() {
        let challenge = parse_bearer_challenge(
            r#"Bearer error="invalid_token", resource_metadata="https://mcp.example.test/.well-known/oauth-protected-resource", authorization_uri="https://auth.example.test/.well-known/oauth-authorization-server""#,
        )
        .expect("a Bearer challenge");
        assert_eq!(
            challenge.authorization_uri.as_deref(),
            Some("https://auth.example.test/.well-known/oauth-authorization-server")
        );
    }

    #[test]
    fn parse_bearer_challenge_rejects_non_bearer_scheme() {
        assert!(parse_bearer_challenge(r#"Basic realm="corp""#).is_none());
    }

    #[test]
    fn resolve_metadata_url_falls_back_to_origin_well_known() {
        // Some servers issue a Bearer challenge without `resource_metadata`.
        let challenge = BearerChallenge {
            resource_metadata: None,
            authorization_uri: None,
            error: Some("invalid_token".to_string()),
        };
        let url = resolve_authorization_metadata_url("https://mcp.example.test/v1/sse", &challenge)
            .expect("origin fallback");
        assert_eq!(
            url,
            "https://mcp.example.test/.well-known/oauth-authorization-server"
        );
    }

    #[test]
    fn resolve_metadata_url_honors_authorization_uri_hint() {
        // A usable authorization_uri hint short-circuits the PRM fetch (no network).
        let challenge = BearerChallenge {
            resource_metadata: Some(
                "https://mcp.example.test/.well-known/oauth-protected-resource".to_string(),
            ),
            authorization_uri: Some(
                "https://auth.example.test/.well-known/oauth-authorization-server".to_string(),
            ),
            error: None,
        };
        let url = resolve_authorization_metadata_url("https://mcp.example.test/mcp", &challenge)
            .expect("hint honored");
        assert_eq!(
            url,
            "https://auth.example.test/.well-known/oauth-authorization-server"
        );
    }

    #[test]
    fn require_web_url_rejects_non_http_schemes() {
        assert!(require_web_url("file:///etc/passwd", "test").is_err());
        assert!(require_web_url("ftp://host/x", "test").is_err());
        assert!(require_web_url("https://user:secret@host/x", "test").is_err());
        assert!(require_web_url("https://", "test").is_err());
        assert_eq!(
            require_web_url("  https://ok.example/x  ", "test").expect("https accepted"),
            "https://ok.example/x"
        );
    }

    #[test]
    fn origin_of_extracts_scheme_host_and_port() {
        assert_eq!(
            origin_of("https://mcp.example.test/v1/sse?x=1").expect("origin"),
            "https://mcp.example.test"
        );
        assert_eq!(
            origin_of("http://127.0.0.1:8080/rpc").expect("origin"),
            "http://127.0.0.1:8080"
        );
        assert!(origin_of("ftp://host/y").is_err());
    }

    #[test]
    fn discover_rejects_non_http_endpoint() {
        let error =
            discover_oauth_config("scheme-test", "ftp://example.com/mcp").expect_err("rejected");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn discover_errors_when_no_challenge_is_issued() {
        let base = spawn_mock_server(|_base| {
            |_method: &str, _path: &str, _body: &str| -> MockResponse { MockResponse::ok_empty() }
        });
        let error = discover_oauth_config("no-oauth-test", &format!("{base}/mcp"))
            .expect_err("must fail without a challenge");
        assert!(
            error.to_string().contains("did not issue an OAuth challenge"),
            "actionable error expected, got: {error}"
        );
    }

    #[test]
    fn discover_origin_metadata_fallback_resolves_endpoints() {
        let _guard = crate::test_env_lock();
        let home = unique_temp("discover-origin-fallback");
        std::env::set_var("ZO_CONFIG_HOME", &home);

        let base = spawn_mock_server(|base| {
            let base = base.to_owned();
            move |method: &str, path: &str, _body: &str| -> MockResponse {
                if method == "POST" {
                    // The challenge intentionally omits RFC 9728 resource metadata.
                    return MockResponse::unauthorized(
                        r#"Bearer realm="OAuth", error="invalid_token""#,
                    );
                }
                if path == "/.well-known/oauth-authorization-server" {
                    return MockResponse::json(&serde_json::json!({
                        "issuer": base,
                        "authorization_endpoint": format!("{base}/authorize"),
                        "token_endpoint": format!("{base}/token"),
                    }));
                }
                MockResponse::ok_empty()
            }
        });

        let config = discover_oauth_config("origin-fallback-test", &format!("{base}/v1/sse"))
            .expect("discovery resolves via the origin well-known document");
        assert_eq!(config.authorize_url, format!("{base}/authorize"));
        assert_eq!(config.token_url, format!("{base}/token"));
        assert_eq!(config.client_id, "mcp-client");
        assert!(
            !config.token_url.contains("example.com"),
            "discovered servers must not use placeholder endpoints"
        );

        std::env::remove_var("ZO_CONFIG_HOME");
        std::fs::remove_dir_all(home).ok();
    }

    #[test]
    fn discover_post_resource_metadata_resolves_endpoints() {
        let _guard = crate::test_env_lock();
        let home = unique_temp("discover-resource-metadata");
        std::env::set_var("ZO_CONFIG_HOME", &home);

        let base = spawn_mock_server(|base| {
            let base = base.to_owned();
            move |method: &str, path: &str, _body: &str| -> MockResponse {
                match (method, path) {
                    // This server challenges only the JSON-RPC POST and advertises
                    // RFC 9728 protected-resource metadata.
                    ("POST", _) => MockResponse::unauthorized(&format!(
                        r#"Bearer error="invalid_token", resource_metadata="{base}/.well-known/oauth-protected-resource""#
                    )),
                    ("GET", "/.well-known/oauth-protected-resource") => {
                        MockResponse::json(&serde_json::json!({
                            "resource": format!("{base}/mcp"),
                            "authorization_servers": [base],
                        }))
                    }
                    ("GET", "/.well-known/oauth-authorization-server") => {
                        MockResponse::json(&serde_json::json!({
                            "issuer": base,
                            "authorization_endpoint": format!("{base}/authorize"),
                            "token_endpoint": format!("{base}/token"),
                        }))
                    }
                    _ => MockResponse::ok_empty(),
                }
            }
        });

        let config = discover_oauth_config("resource-metadata-test", &format!("{base}/mcp"))
            .expect("discovery resolves via protected-resource metadata");
        assert_eq!(config.authorize_url, format!("{base}/authorize"));
        assert_eq!(config.token_url, format!("{base}/token"));

        std::env::remove_var("ZO_CONFIG_HOME");
        std::fs::remove_dir_all(home).ok();
    }

    #[test]
    fn discover_uses_sse_get_fallback_when_post_is_not_challenged() {
        let _guard = crate::test_env_lock();
        let home = unique_temp("discover-sse");
        std::env::set_var("ZO_CONFIG_HOME", &home);

        let base = spawn_mock_server(|base| {
            let base = base.to_owned();
            move |method: &str, path: &str, _body: &str| -> MockResponse {
                if path == "/.well-known/oauth-authorization-server" {
                    return MockResponse::json(&serde_json::json!({
                        "authorization_endpoint": format!("{base}/authorize"),
                        "token_endpoint": format!("{base}/token"),
                    }));
                }
                // Only the SSE event-stream GET challenges; the POST does not.
                if method == "GET" {
                    return MockResponse::unauthorized(r#"Bearer realm="OAuth""#);
                }
                MockResponse::ok_empty()
            }
        });

        let config = discover_oauth_config("sse-test", &format!("{base}/sse"))
            .expect("discovery falls back to the SSE GET probe");
        assert_eq!(config.token_url, format!("{base}/token"));

        std::env::remove_var("ZO_CONFIG_HOME");
        std::fs::remove_dir_all(home).ok();
    }

    #[test]
    fn authenticate_remote_uses_cached_token_without_discovery() {
        let _guard = crate::test_env_lock();
        let home = unique_temp("remote-fastpath");
        std::env::set_var("ZO_CONFIG_HOME", &home);

        let token = OAuthTokenSet {
            access_token: "cached-token".to_string(),
            refresh_token: None,
            expires_at: Some(unix_now_secs() + 3600),
            scopes: Vec::new(),
        };
        let browser = FakeBrowser {
            opened_url: std::sync::Mutex::new(None),
        };
        // Nobody listens there: discovery would fail, so AlreadyAuthenticated
        // proves that the fast path needs none, and that a server which cannot
        // be reached has not refused the token.
        let remote = McpRemoteServerConfig {
            url: format!("http://127.0.0.1:{}/mcp", a_free_loopback_port()),
            headers: std::collections::BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            tool_call_timeout_ms: None,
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
        save_mcp_oauth_token("remote-fastpath", &remote.url, &config, &token).expect("save");

        let result =
            authenticate_mcp_server_remote_with_scopes("remote-fastpath", &remote, &[], &browser);
        assert!(matches!(result, McpAuthResult::AlreadyAuthenticated { .. }));
        assert!(browser.opened_url.lock().unwrap().is_none());
        // A token stored under the configured server name is retrievable for
        // injection into subsequent remote MCP requests.
        assert_eq!(
            get_mcp_bearer_token("remote-fastpath", &remote.url).as_deref(),
            Some("cached-token")
        );

        std::env::remove_var("ZO_CONFIG_HOME");
        std::fs::remove_dir_all(home).ok();
    }

    // --- Who a token and a client are shown to ----------------------------

    /// A config home of the test's own, which holds what a sign-in to the
    /// server `srv` left; the person's homes are not read.
    struct OwnHome {
        _lock: std::sync::MutexGuard<'static, ()>,
        home: tempfile::TempDir,
        previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl OwnHome {
        fn new() -> Self {
            let lock = crate::test_env_lock();
            let home = tempfile::tempdir().expect("a config home");
            let previous = ["ZO_CONFIG_HOME", "ZO_HOME", "HOME"]
                .into_iter()
                .map(|key| (key, std::env::var_os(key)))
                .collect::<Vec<_>>();
            for (key, _) in &previous {
                std::env::set_var(key, home.path());
            }
            Self { _lock: lock, home, previous }
        }

        fn write(&self, file: &str, content: &serde_json::Value) {
            std::fs::write(self.home.path().join(file), content.to_string()).expect("write");
        }

        /// The stored entry of `srv`, as a sign-in or an older zo wrote it.
        fn hold(&self, entry: &serde_json::Value) {
            self.write("credentials.json", &serde_json::json!({"mcp_oauth": {"srv": entry}}));
        }

        /// What is stored for `srv` now.
        fn held(&self) -> serde_json::Value {
            let text = std::fs::read_to_string(self.home.path().join("credentials.json")).expect("read");
            let root: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            root["mcp_oauth"]["srv"].clone()
        }
    }

    impl Drop for OwnHome {
        fn drop(&mut self) {
            for (key, value) in &self.previous {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    /// A browser that opens nothing, so a sign-in that comes to it ends there.
    struct NoBrowser;

    impl BrowserOpener for NoBrowser {
        fn open_url(&self, _url: &str) -> io::Result<()> {
            Err(io::Error::other("no browser here"))
        }
    }

    fn a_remote_at(url: &str) -> McpRemoteServerConfig {
        McpRemoteServerConfig {
            url: url.to_string(),
            headers: std::collections::BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            tool_call_timeout_ms: None,
        }
    }

    /// The token in the `Authorization` header of a request.
    fn bearer_in(head: &str) -> Option<String> {
        head.lines().find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("authorization")
                .then(|| value.trim_start_matches("Bearer ").to_string())
        })
    }

    /// One request to the MCP server `srv` at `url`, as the HTTP transport
    /// sends it.
    fn ask(url: &str) -> io::Result<()> {
        ask_with(url, std::collections::BTreeMap::new())
    }

    /// [`ask`], with `headers` in the settings of the server.
    fn ask_with(url: &str, headers: std::collections::BTreeMap<String, String>) -> io::Result<()> {
        let transport = crate::mcp_client::McpRemoteTransport {
            url: url.to_string(),
            headers,
            headers_helper: None,
            auth: crate::mcp_client::McpClientAuth::None,
        };
        run_http(async {
            let process =
                crate::mcp_http::McpHttpProcess::connect(&transport, Some("srv".to_string())).await?;
            process
                .request::<(), serde_json::Value>(crate::mcp_stdio::JsonRpcId::Number(1), "tools/list", None)
                .await
                .map(drop)
        })
    }

    fn an_mcp_answer() -> MockResponse {
        MockResponse::json(&serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {}}))
    }

    /// A name can come to point to another server: by an edit of the settings,
    /// by `remove` and `add`, in another project. That server is not shown the
    /// token, and neither is any server the token of an entry that does not say
    /// who gave it.
    #[test]
    fn a_token_goes_only_to_the_address_that_gave_it() {
        let home = OwnHome::new();
        let shown = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let base = spawn_server_reading_heads(|_base| {
            let shown = shown.clone();
            move |head: &str, _body: &str| -> MockResponse {
                shown.lock().unwrap().push(bearer_in(head));
                an_mcp_answer()
            }
        });
        let url = format!("{base}/mcp");

        for entry in [
            serde_json::json!({"accessToken": "the-token", "serverUrl": "https://mcp.example.com/mcp"}),
            serde_json::json!({"accessToken": "the-token"}),
            serde_json::json!({"accessToken": "the-token", "serverUrl": url}),
        ] {
            home.hold(&entry);
            ask(&url).expect("an answer");
        }
        assert_eq!(*shown.lock().unwrap(), [None, None, Some("the-token".to_string())]);
    }

    /// Whoever put an `Authorization` header into the settings after a sign-in
    /// means that one. The token of the sign-in is not sent beside it.
    #[test]
    fn an_authorization_header_of_the_settings_is_sent_alone() {
        let home = OwnHome::new();
        let shown = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let base = spawn_server_reading_heads(|_base| {
            let shown = shown.clone();
            move |head: &str, _body: &str| -> MockResponse {
                let sent = head
                    .lines()
                    .filter_map(|line| line.split_once(": "))
                    .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                    .map(|(_, value)| value.to_string());
                shown.lock().unwrap().extend(sent);
                an_mcp_answer()
            }
        });
        let url = format!("{base}/mcp");
        home.hold(&serde_json::json!({"accessToken": "the-token", "serverUrl": url}));

        let headers = std::collections::BTreeMap::from([("authorization".to_string(), "a key".to_string())]);
        ask_with(&url, headers).expect("an answer");

        assert_eq!(*shown.lock().unwrap(), ["a key"]);
    }

    /// Whoever reads the error of a refused request, the person or the model, is
    /// told how to sign in. Another failure says nothing of a sign-in, and
    /// neither does a server whose settings hold its `Authorization` header.
    #[test]
    fn a_refused_request_names_the_way_to_sign_in() {
        let _home = OwnHome::new();
        let answers = |answer: MockResponse| {
            let base = spawn_mock_server(|_base| {
                move |_method: &str, _path: &str, _body: &str| -> MockResponse { answer.clone() }
            });
            format!("{base}/mcp")
        };
        let refusing = answers(MockResponse::unauthorized("Bearer"));
        let error = ask(&refusing).expect_err("a 401").to_string();
        assert!(error.contains("401"), "{error}");
        assert!(error.ends_with("; sign in with `zo mcp login srv`"), "{error}");

        let failing = answers(MockResponse { status: 500, ..MockResponse::ok_empty() });
        let error = ask(&failing).expect_err("a 500").to_string();
        assert!(!error.contains("zo mcp login"), "{error}");

        let transport = crate::mcp_client::McpRemoteTransport {
            url: refusing,
            headers: std::collections::BTreeMap::new(),
            headers_helper: None,
            auth: crate::mcp_client::McpClientAuth::None,
        };
        let error = run_http(crate::mcp_sse::connect_mcp_sse(&transport, Some("srv".to_string())))
            .expect_err("a 401")
            .to_string();
        assert!(error.ends_with("; sign in with `zo mcp login srv`"), "{error}");

        let keyed = crate::mcp_client::McpRemoteTransport {
            headers: std::collections::BTreeMap::from([("authorization".to_string(), "a key".to_string())]),
            ..transport
        };
        let error = run_http(crate::mcp_sse::connect_mcp_sse(&keyed, Some("srv".to_string())))
            .expect_err("a 401")
            .to_string();
        assert!(!error.contains("zo mcp login"), "{error}");
    }

    /// The sign-in that the error names has to be one: a token that has not
    /// expired, but that the server refuses, does not count as signed in.
    #[test]
    fn a_login_does_not_stop_at_a_token_that_the_server_refuses() {
        let home = OwnHome::new();
        let base = spawn_mock_server(|_base| {
            |_method: &str, _path: &str, _body: &str| -> MockResponse { MockResponse::unauthorized("Bearer") }
        });
        let remote = a_remote_at(&format!("{base}/mcp"));
        home.hold(&serde_json::json!({"accessToken": "taken-back", "serverUrl": remote.url}));

        let result = authenticate_mcp_server_remote_with_scopes("srv", &remote, &[], &NoBrowser);

        assert!(matches!(result, McpAuthResult::Failed { .. }), "{result:?}");
    }

    /// Only the consent page can grant more, so a login that names scopes goes
    /// there although the cached token still works.
    #[test]
    fn a_login_that_names_scopes_does_not_stop_at_a_good_token() {
        let home = OwnHome::new();
        let base = spawn_mock_server(|_base| {
            |_method: &str, _path: &str, _body: &str| -> MockResponse { MockResponse::ok_empty() }
        });
        let remote = a_remote_at(&format!("{base}/mcp"));
        home.hold(&serde_json::json!({"accessToken": "a-good-one", "serverUrl": remote.url}));
        let login = |scopes: &[String]| {
            authenticate_mcp_server_remote_with_scopes("srv", &remote, scopes, &NoBrowser)
        };

        let result = login(&[]);
        assert!(matches!(result, McpAuthResult::AlreadyAuthenticated { .. }), "{result:?}");
        let result = login(&["write".to_string()]);
        assert!(matches!(result, McpAuthResult::Failed { .. }), "{result:?}");
        assert_eq!(home.held()["accessToken"], "a-good-one");
    }

    /// A server may answer a refresh with a new access token alone. What it left
    /// out stays: without its refresh token the next expiry would ask for the
    /// browser again.
    #[test]
    fn a_refresh_keeps_the_refresh_token_and_the_scopes_its_answer_leaves_out() {
        let home = OwnHome::new();
        let base = spawn_mock_server(|_base| {
            |_method: &str, path: &str, _body: &str| -> MockResponse {
                match path {
                    "/token" => MockResponse::json(&serde_json::json!({
                        "access_token": "token-2",
                        "expires_in": 3600,
                    })),
                    _ => MockResponse::ok_empty(),
                }
            }
        });
        let remote = a_remote_at(&format!("{base}/mcp"));
        home.hold(&serde_json::json!({
            "accessToken": "token-1",
            "refreshToken": "refresh-1",
            "expiresAt": 1,
            "scopes": ["read", "write"],
            "serverUrl": remote.url,
            "tokenUrl": format!("{base}/token"),
            "clientId": "the-client",
        }));

        let result = authenticate_mcp_server_remote_with_scopes("srv", &remote, &[], &NoBrowser);

        assert!(matches!(result, McpAuthResult::Refreshed { .. }), "{result:?}");
        let held = home.held();
        assert_eq!(held["accessToken"], "token-2");
        assert_eq!(held["refreshToken"], "refresh-1");
        assert_eq!(held["scopes"], serde_json::json!(["read", "write"]));
    }

    /// The path and the body of every request a server got.
    type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>;

    /// A server that takes only `token-2` at `/mcp` and no token elsewhere, and
    /// gives it at `/token`. Returns its base address and what it saw.
    fn a_server_that_renews() -> (String, Seen) {
        let seen = Seen::default();
        let base = spawn_server_reading_heads(|_base| {
            let seen = seen.clone();
            move |head: &str, body: &str| -> MockResponse {
                let path = head.split_whitespace().nth(1).unwrap_or_default().to_string();
                seen.lock().unwrap().push((path.clone(), body.to_string()));
                match path.as_str() {
                    "/token" => MockResponse::json(&serde_json::json!({
                        "access_token": "token-2",
                        "refresh_token": "refresh-2",
                        "expires_in": 3600,
                    })),
                    "/mcp" if bearer_in(head).as_deref() == Some("token-2") => an_mcp_answer(),
                    _ => MockResponse::unauthorized("Bearer"),
                }
            }
        });
        (base, seen)
    }

    /// What a sign-in at `path` of [`a_server_that_renews`] left there.
    fn a_renewable_entry(base: &str, path: &str) -> serde_json::Value {
        serde_json::json!({
            "accessToken": "token-1",
            "refreshToken": "refresh-1",
            "serverUrl": format!("{base}{path}"),
            "tokenUrl": format!("{base}/token"),
            "clientId": "the-client",
            "clientSecret": "the-secret",
        })
    }

    /// The person signs in once. A token whose time is over is refreshed before
    /// the request, one that the server refuses after it, each as the client
    /// that signed in, and what a refresh gave is stored.
    #[test]
    fn a_request_refreshes_a_token_that_is_over() {
        let home = OwnHome::new();
        let (base, seen) = a_server_that_renews();
        let mut expired = a_renewable_entry(&base, "/mcp");
        expired["expiresAt"] = serde_json::json!(1);

        for (entry, paths) in [
            (expired, vec!["/token", "/mcp"]),
            (a_renewable_entry(&base, "/mcp"), vec!["/mcp", "/token", "/mcp"]),
        ] {
            home.hold(&entry);
            ask(&format!("{base}/mcp")).expect("an answer");

            let seen = std::mem::take(&mut *seen.lock().unwrap());
            assert_eq!(seen.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), paths);
            let (_, form) = seen.iter().find(|(path, _)| path == "/token").expect("a refresh");
            for field in ["refresh_token=refresh-1", "client_id=the-client", "client_secret=the-secret"] {
                assert!(form.split('&').any(|sent| sent == field), "no {field}");
            }
            let held = home.held();
            assert_eq!(held["accessToken"], "token-2");
            assert_eq!(held["refreshToken"], "refresh-2");
            assert_eq!(held["clientId"], "the-client");
        }
    }

    /// A server that refuses the new token too is not asked a third time, and a
    /// login goes on to the browser instead of calling that a sign-in.
    #[test]
    fn a_request_is_sent_again_only_once() {
        let home = OwnHome::new();
        let (base, seen) = a_server_that_renews();
        home.hold(&a_renewable_entry(&base, "/closed"));

        let error = ask(&format!("{base}/closed")).expect_err("a 401").to_string();

        assert!(error.ends_with("; sign in with `zo mcp login srv`"), "{error}");
        let seen = seen.lock().unwrap();
        let paths = seen.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>();
        assert_eq!(paths, ["/closed", "/token", "/closed"]);
        drop(paths);
        drop(seen);

        let remote = a_remote_at(&format!("{base}/closed"));
        let result = authenticate_mcp_server_remote_with_scopes("srv", &remote, &[], &NoBrowser);
        assert!(matches!(result, McpAuthResult::Failed { .. }), "{result:?}");
    }

    /// A server may take a refresh token only once, so two calls that find the
    /// same token over send one refresh between them.
    #[test]
    fn two_calls_at_once_spend_the_refresh_token_once() {
        let home = OwnHome::new();
        let (base, seen) = a_server_that_renews();
        home.hold(&a_renewable_entry(&base, "/mcp"));
        let url = format!("{base}/mcp");

        let (one, other) = run_http(async {
            Ok(tokio::join!(
                refreshed_mcp_token("srv", &url, "token-1"),
                refreshed_mcp_token("srv", &url, "token-1"),
            ))
        })
        .expect("both ran");

        assert_eq!(one.expect("a token"), "token-2");
        assert_eq!(other.expect("a token"), "token-2");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    /// The server takes the refresh token with its answer, so a refresh is not
    /// over, and zo does not end, before the next one is in its file.
    #[test]
    fn a_refresh_runs_until_its_token_is_in_its_file() {
        use api::oauth_store::{let_renewals_finish, try_lock_file};
        use std::time::{Duration, Instant};

        let home = OwnHome::new();
        let (base, seen) = a_server_that_renews();
        home.hold(&a_renewable_entry(&base, "/mcp"));
        // Another zo writes the file just now, so the answer waits to be saved.
        let lock = home.home.path().join("credentials.json.lock");
        let writing = try_lock_file(&lock).expect("its lock").expect("a free lock");

        let url = format!("{base}/mcp");
        let refresh = std::thread::spawn(move || run_http(refreshed_mcp_token("srv", &url, "token-1")));
        let until = Instant::now() + Duration::from_secs(10);
        while seen.lock().unwrap().is_empty() {
            assert!(Instant::now() < until, "the server was not asked");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(writing);
        });

        let_renewals_finish(Duration::from_secs(30));

        assert_eq!(home.held()["refreshToken"], "refresh-2");
        assert_eq!(refresh.join().expect("the refresh ran").expect("a token"), "token-2");
    }

    /// The secret of a registered client is sent to the token endpoint, so a
    /// client is used only at the one it was registered for.
    #[test]
    fn a_registered_client_is_used_only_at_the_token_endpoint_it_was_registered_for() {
        let home = OwnHome::new();
        let registrations = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let base = spawn_mock_server(|base| {
            let base = base.to_owned();
            let registrations = registrations.clone();
            move |method: &str, path: &str, _body: &str| -> MockResponse {
                match (method, path) {
                    (_, "/register") => {
                        registrations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        MockResponse::json(&serde_json::json!({
                            "client_id": "client-here",
                            "client_secret": "secret-here",
                        }))
                    }
                    ("POST", _) => MockResponse::unauthorized("Bearer"),
                    _ => MockResponse::json(&serde_json::json!({
                        "authorization_endpoint": format!("{base}/authorize"),
                        "token_endpoint": format!("{base}/token"),
                        "registration_endpoint": format!("{base}/register"),
                    })),
                }
            }
        });

        for client in [
            serde_json::json!({
                "client_id": "client-there",
                "client_secret": "secret-there",
                "token_url": "https://auth.example.com/token",
            }),
            serde_json::json!({"client_id": "client-there", "client_secret": "secret-there"}),
        ] {
            home.write("registered_clients.json", &serde_json::json!({"srv": client}));
            for _ in 0..2 {
                let config = discover_oauth_config("srv", &format!("{base}/mcp")).expect("discovery");
                assert_eq!(config.client_id, "client-here");
                assert_eq!(config.client_secret.as_deref(), Some("secret-here"));
            }
        }
        // The second discovery of each round used what the first registered.
        assert_eq!(registrations.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    /// A server may forget the client that zo registered with it. Neither a
    /// logout nor a sign-in that failed leaves that client to the next login.
    #[test]
    fn a_registered_client_is_forgotten_with_its_sign_in() {
        let home = OwnHome::new();
        let base = spawn_mock_server(|base| {
            let base = base.to_owned();
            move |method: &str, _path: &str, _body: &str| -> MockResponse {
                if method == "POST" {
                    return MockResponse::unauthorized("Bearer");
                }
                MockResponse::json(&serde_json::json!({
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                }))
            }
        });
        let remote = a_remote_at(&format!("{base}/mcp"));
        let client = serde_json::json!({"client_id": "client-1", "token_url": format!("{base}/token")});
        let clients = serde_json::json!({"srv": client, "other": client});
        let is_kept = |name: &str| load_registered_client(name).is_ok();

        home.write("registered_clients.json", &clients);
        home.hold(&serde_json::json!({"accessToken": "token-1", "serverUrl": remote.url}));
        crate::clear_mcp_oauth_token("srv").expect("logout");
        assert!(!is_kept("srv"), "after a logout");
        assert!(is_kept("other"));

        home.write("registered_clients.json", &clients);
        let result = authenticate_mcp_server_remote_with_scopes("srv", &remote, &[], &NoBrowser);
        assert!(matches!(result, McpAuthResult::Failed { .. }), "{result:?}");
        assert!(!is_kept("srv"), "after a failed sign-in");
        assert!(is_kept("other"));
    }

    /// The person declined, or the server did: the page does not say that the
    /// sign-in went well.
    #[test]
    fn a_refused_consent_is_not_called_complete_in_the_browser() {
        use std::io::{Read as _, Write as _};

        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let address = listener.local_addr().expect("the listener's address");
        let waiting = std::thread::spawn(move || wait_for_callback_on(&listener));

        let mut redirect = std::net::TcpStream::connect(address).expect("connect");
        redirect
            .write_all(b"GET /callback?error=access_denied&state=s HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("send the redirect");
        let mut page = String::new();
        redirect.read_to_string(&mut page).expect("the page");

        assert!(page.ends_with("The sign-in did not complete. The terminal says why."), "{page}");
        let callback = waiting.join().expect("no panic").expect("a callback");
        assert_eq!(callback.error.as_deref(), Some("access_denied"));
    }

    /// A connection that brings nothing does not cost the login: a browser can
    /// open one before the redirect and hold it (a preconnect), or open one and
    /// close it unused, and the redirect on the next one still completes the
    /// callback. macOS hands an accepted socket the listener's non-blocking
    /// mode, so reading the first connection as it came failed with
    /// `WouldBlock`.
    #[test]
    fn a_connection_that_brings_nothing_does_not_cost_the_callback() {
        use std::io::Write as _;
        use std::net::{Shutdown, TcpStream};
        use std::time::Duration;

        // The test hands the callback the listener it bound: a port it let go
        // of could be taken before the callback listened there.
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let port = listener.local_addr().expect("the listener's address").port();
        // Another socket on the machine takes the port the moment it is free
        // and does not listen there, which leaves every connect refused, as
        // gate l82f g3b1's were for 10 s.
        #[cfg(unix)]
        let _taker = take_port(port);
        let (sender, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(wait_for_callback_on(&listener));
        });
        let connect = || {
            TcpStream::connect(("127.0.0.1", port)).unwrap_or_else(|error| {
                panic!(
                    "the callback stopped listening ({error}); it answered {:?}",
                    answer.recv_timeout(Duration::from_secs(10))
                )
            })
        };

        let _preconnect = connect();
        let unused = connect();
        unused.shutdown(Shutdown::Write).expect("close the unused connection");
        let mut redirect = connect();
        redirect
            .write_all(b"GET /callback?code=the-code&state=the-state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("send the redirect");

        let callback = answer
            .recv_timeout(Duration::from_secs(20))
            .expect("the callback answered within 20 s")
            .expect("the redirect completed the callback");
        assert_eq!(callback.code.as_deref(), Some("the-code"));
        assert_eq!(callback.state.as_deref(), Some("the-state"));
    }

    /// The callback answers only once the redirect's whole head has come, so
    /// it never closes a socket with the browser's headers still unread —
    /// Linux answers such a close with a reset, and the browser may show the
    /// reset instead of the page. The test holds back the blank line that ends
    /// the head: an answer before it is the callback answering early, on every
    /// system, where a reset is seen only on Linux. Then it sends more than
    /// 1 KiB of headers and reads the answer to its end.
    #[test]
    fn the_callback_answers_only_after_the_redirects_whole_head() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpStream;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let port = listener.local_addr().expect("the listener's address").port();
        let (sender, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(wait_for_callback_on(&listener));
        });

        let mut redirect = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        redirect
            .write_all(
                b"GET /callback?code=the-code&state=the-state HTTP/1.1\r\nHost: 127.0.0.1\r\n",
            )
            .expect("send the request line");
        redirect
            .set_read_timeout(Some(Duration::from_millis(600)))
            .expect("a read timeout");
        let mut early = [0u8; 64];
        match redirect.read(&mut early) {
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            other => panic!(
                "the callback answered before the head ended: {:?}",
                other.map(|n| String::from_utf8_lossy(&early[..n]).to_string())
            ),
        }

        let long_header = format!("Cookie: {}\r\n\r\n", "a".repeat(1500));
        redirect
            .write_all(long_header.as_bytes())
            .expect("send the rest of the head");
        redirect
            .set_read_timeout(Some(Duration::from_secs(20)))
            .expect("a read timeout");
        let mut response = Vec::new();
        redirect
            .read_to_end(&mut response)
            .expect("the answer ends with the connection closed, not reset");
        let response = String::from_utf8_lossy(&response);
        assert!(
            response.starts_with("HTTP/1.1 200 OK"),
            "the answer: {response}"
        );
        assert!(
            response.ends_with("the terminal says whether you are signed in."),
            "the answer: {response}"
        );

        let callback = answer
            .recv_timeout(Duration::from_secs(20))
            .expect("the callback answered within 20 s")
            .expect("the redirect completed the callback");
        assert_eq!(callback.code.as_deref(), Some("the-code"));
        assert_eq!(callback.state.as_deref(), Some("the-state"));
    }

    /// A browser that opens a connection to the callback port without one
    /// moment's delay.
    struct PromptBrowser {
        port: u16,
        redirect: std::sync::Mutex<Option<std::net::TcpStream>>,
    }

    impl BrowserOpener for PromptBrowser {
        fn open_url(&self, url: &str) -> io::Result<()> {
            use std::io::Write as _;

            let state = url
                .split_once('?')
                .map_or("", |(_, query)| query)
                .split('&')
                .find_map(|pair| pair.strip_prefix("state="))
                .expect("the authorization address carries a state");
            let mut redirect = std::net::TcpStream::connect(("127.0.0.1", self.port))?;
            redirect.write_all(
                format!(
                    "GET /callback?error=access_denied&state={state} HTTP/1.1\r\n\
                     Host: 127.0.0.1\r\n\r\n"
                )
                .as_bytes(),
            )?;
            *self.redirect.lock().unwrap() = Some(redirect);
            Ok(())
        }
    }

    const PROMPT_URL: &str = "https://mcp.example.com/mcp";

    fn a_free_loopback_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("a free loopback port")
            .port()
    }

    fn a_config_calling_back_on(port: u16) -> OAuthConfig {
        OAuthConfig {
            client_id: "prompt-client".to_string(),
            authorize_url: "https://auth.example.com/oauth/authorize".to_string(),
            token_url: "https://auth.example.com/oauth/token".to_string(),
            callback_port: Some(port),
            manual_redirect_url: None,
            scopes: Vec::new(),
            client_secret: None,
        }
    }

    /// The callback listens before the browser opens, so a redirect that
    /// comes at once (or a preconnect) is not refused. The redirect brings an
    /// `access_denied` answer, so the flow ends at the callback with no token
    /// exchange.
    #[test]
    fn a_redirect_that_comes_the_moment_the_browser_opens_is_heard() {
        let port = a_free_loopback_port();
        let browser = PromptBrowser {
            port,
            redirect: std::sync::Mutex::new(None),
        };

        let error = run_pkce_flow("prompt-server", PROMPT_URL, &a_config_calling_back_on(port), &browser)
            .expect_err("an access_denied redirect ends the flow");

        assert_eq!(
            error.kind(),
            io::ErrorKind::PermissionDenied,
            "the redirect reached the callback: {error}"
        );
        assert!(
            error.to_string().contains("OAuth error: access_denied"),
            "the redirect reached the callback: {error}"
        );
    }

    /// When the callback port cannot be listened on, the browser is not
    /// opened: a consent page whose redirect nobody can hear is not shown.
    #[test]
    fn a_callback_port_that_cannot_be_listened_on_opens_no_browser() {
        let holder = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let port = holder.local_addr().expect("the listener's address").port();
        let browser = FakeBrowser {
            opened_url: std::sync::Mutex::new(None),
        };

        let error = run_pkce_flow("prompt-server", PROMPT_URL, &a_config_calling_back_on(port), &browser)
            .expect_err("a taken callback port ends the flow");

        assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
        assert!(
            browser.opened_url.lock().unwrap().is_none(),
            "the browser opened although nothing could hear its redirect"
        );
    }

    /// A socket bound to `port` on the loopback address without listening,
    /// when the port is free to take; dropping it gives the port back.
    #[cfg(unix)]
    fn take_port(port: u16) -> Option<std::os::fd::OwnedFd> {
        use std::os::fd::AsRawFd as _;

        use nix::sys::socket::{AddressFamily, SockFlag, SockType, SockaddrIn, bind, socket};

        let taker = socket(AddressFamily::Inet, SockType::Stream, SockFlag::empty(), None)
            .expect("socket");
        bind(taker.as_raw_fd(), &SockaddrIn::new(127, 0, 0, 1, port)).ok()?;
        Some(taker)
    }

    // --- Discovery test harness -------------------------------------------

    fn unix_now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn unique_temp(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "{label}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[derive(Clone)]
    struct MockResponse {
        status: u16,
        www_authenticate: Option<String>,
        body: String,
    }

    impl MockResponse {
        fn json(body: &serde_json::Value) -> Self {
            Self {
                status: 200,
                www_authenticate: None,
                body: body.to_string(),
            }
        }

        fn unauthorized(challenge: &str) -> Self {
            Self {
                status: 401,
                www_authenticate: Some(challenge.to_string()),
                body: "{}".to_string(),
            }
        }

        fn ok_empty() -> Self {
            Self {
                status: 200,
                www_authenticate: None,
                body: "{}".to_string(),
            }
        }

        fn to_http(&self) -> String {
            let reason = if self.status == 401 {
                "Unauthorized"
            } else {
                "OK"
            };
            let mut out = format!("HTTP/1.1 {} {reason}\r\n", self.status);
            if let Some(challenge) = &self.www_authenticate {
                out.push_str("WWW-Authenticate: ");
                out.push_str(challenge);
                out.push_str("\r\n");
            }
            out.push_str("Content-Type: application/json\r\n");
            out.push_str("Content-Length: ");
            out.push_str(&self.body.len().to_string());
            out.push_str("\r\nConnection: close\r\n\r\n");
            out.push_str(&self.body);
            out
        }
    }

    /// Spawn a single-connection-per-request mock HTTP server on a loopback port,
    /// routing each request through `make_handler` (which receives the server's
    /// own base URL so responses can embed absolute discovery URLs). Returns the
    /// base URL. The accept loop runs on a detached thread for the test's life.
    fn spawn_mock_server<F>(make_handler: impl FnOnce(&str) -> F) -> String
    where
        F: Fn(&str, &str, &str) -> MockResponse + Send + 'static,
    {
        spawn_server_reading_heads(|base| {
            let handler = make_handler(base);
            move |head: &str, body: &str| -> MockResponse {
                let mut request_line = head.split_whitespace();
                let method = request_line.next().unwrap_or("");
                let path = request_line.next().unwrap_or("");
                handler(method, path, body)
            }
        })
    }

    /// [`spawn_mock_server`] for a handler that is given the whole request head,
    /// so that it can answer by the headers.
    fn spawn_server_reading_heads<F>(make_handler: impl FnOnce(&str) -> F) -> String
    where
        F: Fn(&str, &str) -> MockResponse + Send + 'static,
    {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().expect("mock server addr");
        let base = format!("http://{addr}");
        let handler = make_handler(&base);

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                if let Some((head, body)) = read_http_request(&mut stream) {
                    let response = handler(&head, &body);
                    let _ = stream.write_all(response.to_http().as_bytes());
                    let _ = stream.flush();
                }
            }
        });

        base
    }

    /// Read one HTTP request (head, body) from `stream`, honoring
    /// `Content-Length` for the body.
    fn read_http_request(stream: &mut std::net::TcpStream) -> Option<(String, String)> {
        use std::io::Read;

        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        let header_end = loop {
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos;
            }
            if buf.len() > 64 * 1024 {
                return None;
            }
        };

        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_length = head
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);

        let body_start = header_end + 4;
        while buf.len() < body_start + content_length {
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let end = (body_start + content_length).min(buf.len());
        let body = String::from_utf8_lossy(&buf[body_start..end]).to_string();

        Some((head, body))
    }
}
