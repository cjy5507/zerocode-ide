use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use super::endpoint_capabilities::{self, ReasoningAnswer};
use serde_json::{Value, json};
use super::{crosses_restart_commit_boundary, prompt_cache_key, read_env_non_empty};

use crate::error::ApiError;
use crate::types::{
    ContentBlockDelta, ContentBlockDeltaEvent, ContentBlockStartEvent, ContentBlockStopEvent,
    ImageSource, InputContentBlock, InputMessage, MessageDelta, MessageDeltaEvent, MessageRequest,
    MessageResponse, MessageStartEvent, MessageStopEvent, OutputContentBlock, ReasoningRequest,
    StreamEvent, ToolChoice, ToolDefinition, ToolLedgerView, ToolResultContentBlock, Usage,
};

use super::PromptCacheStrategy;

mod responses_wire;
use responses_wire::Wire;

/// Set, it leaves where this client's last request went with its body (never
/// a header) in `/tmp/zo-openai-compat-request.txt`, and the last `/responses`
/// answer's id, model, status and token counts in
/// `/tmp/zo-openai-compat-response.txt` — the same kind of switch as
/// `ZO_CHATGPT_DEBUG`, for checking one turn against a live endpoint.
const DEBUG_ENV: &str = "ZO_OPENAI_COMPAT_DEBUG";

pub const DEFAULT_XAI_BASE_URL: &str = "https://api.x.ai/v1";
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai";
pub const DEFAULT_OLLAMA_BASE_URL: &str = "http://localhost:11434/v1";
const REQUEST_ID_HEADER: &str = "request-id";
const ALT_REQUEST_ID_HEADER: &str = "x-request-id";
const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_millis(200);
const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(2);
const DEFAULT_MAX_RETRIES: u32 = 2;

/// `User-Agent` presented by OpenAI's Codex CLI. Gateways that only accept a
/// whitelisted client wire image (rejecting a generic client with a 401
/// `unauthorized_client_error`) match on this fingerprint; a custom provider
/// opts in with `"client_fingerprint": "codex"`.
const CODEX_CLIENT_USER_AGENT: &str = "codex_cli_rs/0.144.1 (Mac OS; arm64)";
/// `User-Agent` presented by Anthropic's Claude Code CLI, for
/// `"client_fingerprint": "claude-code"` — the same identity the Anthropic
/// road presents, so the version is the installed CLI's (or the one the API
/// asked for), never a number pinned here. Leaked once: the preset table
/// hands out `&'static str`.
fn claude_code_client_user_agent() -> &'static str {
    static PRESENTED: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    PRESENTED.get_or_init(|| leak(&telemetry::ClientIdentity::default().user_agent()))
}

/// Resolve a named client-fingerprint preset to the `User-Agent` that client
/// presents. Unknown names yield `None` so a typo degrades to no override
/// rather than a silently wrong fingerprint.
pub(crate) fn client_fingerprint_user_agent(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "codex" | "codex-cli" | "codex_cli_rs" => Some(CODEX_CLIENT_USER_AGENT),
        "claude-code" | "claude" | "claude-cli" => Some(claude_code_client_user_agent()),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenAiCompatConfig {
    pub provider_name: &'static str,
    pub api_key_env: &'static str,
    pub base_url_env: &'static str,
    pub default_base_url: &'static str,
    pub credential_env_vars: &'static [&'static str],
    /// Whether streaming requests should include OpenAI's usage opt-in.
    /// Some compatible providers reject `stream_options`; keep this data-driven
    /// per endpoint instead of keying behavior off provider name strings.
    pub request_stream_usage: bool,
    /// Provider-specific prompt-cache request strategy. Official OpenAI accepts
    /// `prompt_cache_key`; extended retention is model-gated. Compatible
    /// providers generally reject unknown fields and keep request controls off.
    pub prompt_cache_strategy: PromptCacheStrategy,
    /// Whether this endpoint accepts multimodal `image_url` content parts. When
    /// `false`, a user message's images are degraded to a text placeholder
    /// instead of being lowered into the request, because vision-less servers
    /// (e.g. `DeepSeek`) reject the `image_url` variant with a hard 400 —
    /// `unknown variant image_url, expected text`. First-party OpenAI/xAI/Google
    /// endpoints set this `true`; self-hosted and custom providers default off
    /// and opt in via `CustomProviderConfig::supports_vision`.
    pub supports_vision: bool,
    /// Optional `User-Agent` override. Some gateways only accept requests whose
    /// wire image matches a whitelisted client (Codex CLI / Claude Code), so a
    /// custom provider presents that client's fingerprint via
    /// `CustomProviderConfig::client_fingerprint` / `user_agent`. `None`
    /// leaves the default client image unchanged for built-in providers.
    pub user_agent: Option<&'static str>,
    /// Extra request headers applied verbatim, for gateways that gate on a
    /// client fingerprint beyond the `User-Agent`. Empty for built-in providers.
    pub client_headers: &'static [(&'static str, &'static str)],
    pub auth_header: &'static str,
    pub auth_scheme: Option<&'static str>,
    pub connection_id: Option<&'static str>,
    pub connection_stamp: Option<&'static str>,
    /// Whether this endpoint's models take OpenAI's `reasoning_effort` field.
    ///
    /// Built-in providers leave this `false` and rely on `is_reasoning_model`,
    /// which recognizes OpenAI's own reasoning families by id (`o1`/`o3`/`o4`/
    /// `gpt-5`). That id test cannot recognize a third-party reasoning model
    /// served through a gateway (`kimi-*`, `deepseek-r*`, `glm-*`, a gateway
    /// alias like `default`), so those requests silently shipped with NO effort
    /// field at all — `/effort` was inert for them, dynamic band included.
    /// Custom providers opt in via
    /// `CustomProviderConfig::supports_reasoning_effort`; it stays off by
    /// default because a non-reasoning endpoint 400s on the unknown field.
    pub supports_reasoning_effort: bool,
}

const XAI_ENV_VARS: &[&str] = &["XAI_API_KEY"];
const OPENAI_ENV_VARS: &[&str] = &["OPENAI_API_KEY"];
const GOOGLE_ENV_VARS: &[&str] = &["GOOGLE_API_KEY"];
const OLLAMA_ENV_VARS: &[&str] = &[];

impl OpenAiCompatConfig {
    #[must_use]
    pub const fn xai() -> Self {
        Self {
            provider_name: "xAI",
            api_key_env: "XAI_API_KEY",
            base_url_env: "XAI_BASE_URL",
            default_base_url: DEFAULT_XAI_BASE_URL,
            credential_env_vars: XAI_ENV_VARS,
            request_stream_usage: false,
            prompt_cache_strategy: PromptCacheStrategy::NoRequestControls,
            supports_vision: true,
            user_agent: None,
            client_headers: &[],
            auth_header: "Authorization",
            auth_scheme: Some("Bearer"),
            connection_id: None,
            connection_stamp: None,
            supports_reasoning_effort: false,
        }
    }

    #[must_use]
    pub const fn openai() -> Self {
        Self {
            provider_name: "OpenAI",
            api_key_env: "OPENAI_API_KEY",
            base_url_env: "OPENAI_BASE_URL",
            default_base_url: DEFAULT_OPENAI_BASE_URL,
            credential_env_vars: OPENAI_ENV_VARS,
            request_stream_usage: true,
            prompt_cache_strategy: PromptCacheStrategy::OpenAiPromptCacheKey,
            supports_vision: true,
            user_agent: None,
            client_headers: &[],
            auth_header: "Authorization",
            auth_scheme: Some("Bearer"),
            connection_id: None,
            connection_stamp: None,
            supports_reasoning_effort: false,
        }
    }
    #[must_use]
    pub const fn google() -> Self {
        Self {
            provider_name: "Google",
            api_key_env: "GOOGLE_API_KEY",
            base_url_env: "GOOGLE_BASE_URL",
            default_base_url: DEFAULT_GOOGLE_BASE_URL,
            credential_env_vars: GOOGLE_ENV_VARS,
            request_stream_usage: false,
            prompt_cache_strategy: PromptCacheStrategy::NoRequestControls,
            supports_vision: true,
            user_agent: None,
            client_headers: &[],
            auth_header: "Authorization",
            auth_scheme: Some("Bearer"),
            connection_id: None,
            connection_stamp: None,
            supports_reasoning_effort: false,
        }
    }

    #[must_use]
    pub const fn ollama() -> Self {
        Self {
            provider_name: "Ollama",
            api_key_env: "OLLAMA_API_KEY",
            base_url_env: "OLLAMA_BASE_URL",
            default_base_url: DEFAULT_OLLAMA_BASE_URL,
            credential_env_vars: OLLAMA_ENV_VARS,
            request_stream_usage: false,
            prompt_cache_strategy: PromptCacheStrategy::NoRequestControls,
            supports_vision: false,
            user_agent: None,
            client_headers: &[],
            auth_header: "Authorization",
            auth_scheme: Some("Bearer"),
            connection_id: None,
            connection_stamp: None,
            supports_reasoning_effort: false,
        }
    }

    /// Whether this is an endpoint the person declared in settings
    /// ([`Self::from_user`]) and not one of zo's own: only those have no
    /// environment variable for their base URL.
    pub(crate) const fn is_declared_by_the_person(&self) -> bool {
        self.base_url_env.is_empty()
    }

    /// Whether a request to this endpoint carries the model's own earlier
    /// reasoning back in `reasoning_content`, the field of the assistant
    /// message it arrived in.
    ///
    /// An endpoint the person declared serves models zo has no other replay
    /// for (its own providers replay reasoning by their own means: an
    /// encrypted item, a signature), and the endpoints that send reasoning in
    /// that field expect it back there — see [`ReasoningWire`] for what one of
    /// them does with a step that comes back without it. zo's own endpoints
    /// are left as they were: reasoning reaches them as `[earlier reasoning]`
    /// text.
    pub(crate) const fn takes_its_reasoning_back(&self) -> bool {
        self.is_declared_by_the_person()
    }

    /// Build a process-lifetime config for a user-defined
    /// OpenAI-compatible endpoint. The endpoint owns model routing elsewhere
    /// (for example `CustomProviderConfig::models`); this keeps the HTTP
    /// client focused on auth and URL behavior.
    #[must_use]
    pub fn from_user(
        provider_name: &str,
        base_url: &str,
        api_key_env: Option<&str>,
        request_stream_usage: bool,
    ) -> Self {
        let api_key_env = api_key_env.map_or("", leak);
        Self {
            provider_name: leak(provider_name),
            api_key_env,
            base_url_env: "",
            default_base_url: leak(base_url),
            credential_env_vars: env_var_slice(api_key_env),
            request_stream_usage,
            prompt_cache_strategy: PromptCacheStrategy::NoRequestControls,
            // Custom/self-hosted endpoints default vision OFF: a server that
            // does not accept `image_url` parts hard-400s the whole request, so
            // the safe default degrades images to text. A vision-capable custom
            // endpoint opts back in via [`CustomProviderConfig::supports_vision`]
            // (applied in [`CustomProviderConfig::to_static_config`]).
            supports_vision: false,
            user_agent: None,
            client_headers: &[],
            auth_header: "Authorization",
            auth_scheme: Some("Bearer"),
            connection_id: None,
            connection_stamp: None,
            supports_reasoning_effort: false,
        }
    }

    #[must_use]
    pub const fn credential_env_vars(self) -> &'static [&'static str] {
        self.credential_env_vars
    }

    #[must_use]
    pub fn requires_auth(self) -> bool {
        self.provider_name != "Ollama"
    }

    /// Maker attribution for the shared non-Anthropic identity override, or
    /// `None` when zo must not assert a specific maker. The three first-party
    /// OpenAI-compatible providers name their maker; `Ollama` and any
    /// user-defined ([`Self::from_user`]) provider return `None` so a
    /// self-hosted endpoint is identity-corrected without being mislabeled.
    #[must_use]
    pub fn identity_maker(self) -> Option<&'static str> {
        match self.provider_name {
            "OpenAI" => Some("OpenAI"),
            "xAI" => Some("xAI"),
            "Google" => Some("Google"),
            _ => None,
        }
    }
}

/// A user-defined OpenAI-compatible provider, expressed as data
/// (`ZO_CUSTOM_PROVIDERS`) instead of a compiled `MODEL_REGISTRY` row. The
/// owned `String` fields mirror [`OpenAiCompatConfig`]'s `&'static str` ones;
/// [`Self::to_static_config`] bridges them.
// Mirrors [`OpenAiCompatConfig`]: independent operator-declared capabilities,
// each deserialized straight from a settings key.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Deserialize)]
pub struct CustomProviderConfig {
    #[serde(default)]
    pub connection: Option<judgment_provider::connections::Metadata>,
    /// Display name; also the provider tag in error messages.
    pub name: String,
    /// OpenAI-compatible endpoint base URL (e.g. `https://host/v1`).
    pub base_url: String,
    /// Env var holding the API key. `None` pairs with `requires_auth: false`
    /// for keyless self-hosted endpoints.
    #[serde(default)]
    pub auth_env: Option<String>,
    /// Models served by this provider; a `--model` value matching one's id
    /// (case-insensitively) routes here. Each entry is a plain id or an object
    /// carrying that model's own limits (see [`CustomModel`]).
    #[serde(default)]
    pub models: Vec<CustomModel>,
    /// The model of this provider's own that zo's small questions go to, for
    /// a session this provider serves: the fold of an over-cap tool result,
    /// the split of a parallel task, the difficulty probe. One of
    /// [`Self::models`], by its id. Unset (the default), such a session is
    /// asked nothing at all — the fast model zo would otherwise pick is a
    /// built-in provider's, on that provider's account. A value that is not
    /// a model id names none ([`fast_model_or_none`]).
    #[serde(default, deserialize_with = "fast_model_or_none")]
    pub fast_model: Option<String>,
    /// Whether a key is mandatory. `true` (the default) errors clearly when the
    /// `auth_env` var is unset; `false` lets a keyless self-host build.
    #[serde(default = "default_requires_auth")]
    pub requires_auth: bool,
    /// Whether streaming requests should ask for usage chunks through
    /// `stream_options.include_usage`. Disable for compatible servers that do
    /// not accept the OpenAI usage opt-in.
    #[serde(default = "default_include_usage")]
    pub include_usage: bool,
    /// Optional context-window override for every model declared by this custom
    /// provider that states none of its own (a [`CustomModel`]'s own value
    /// wins). OpenAI-compatible `/models` responses usually do not expose
    /// token limits, so custom endpoints need a persistent settings-file escape
    /// hatch instead of an env-only [`crate::providers::MODEL_CONTEXT_WINDOWS_ENV`].
    #[serde(default)]
    pub context_window: Option<u64>,
    /// Optional max-output-token override for every model declared by this
    /// custom provider that states none of its own. Used by
    /// [`crate::providers::max_tokens_for_model`].
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    /// Optional serialized request-body ceiling, in bytes.
    #[serde(default)]
    pub max_request_bytes: Option<u64>,
    /// Whether this endpoint accepts multimodal `image_url` content parts.
    /// An explicit value wins over `/models`; when neither states support,
    /// images are degraded to a text placeholder.
    #[serde(default)]
    pub supports_vision: Option<bool>,
    /// Named client-fingerprint preset. `"codex"` or `"claude-code"` make zo
    /// present that client's `User-Agent`, for gateways that only accept a
    /// whitelisted client wire image (a 401 `unauthorized_client_error`
    /// otherwise). A raw [`Self::user_agent`] overrides the preset.
    #[serde(default)]
    pub client_fingerprint: Option<String>,
    /// Raw `User-Agent` override, sent verbatim. Wins over
    /// [`Self::client_fingerprint`] when both are set.
    #[serde(default)]
    pub user_agent: Option<String>,
    /// Extra request headers sent verbatim, for gateways that gate on more than
    /// the `User-Agent`.
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
    /// Whether this endpoint's models accept OpenAI's `reasoning_effort` field.
    ///
    /// Zo recognizes OpenAI's own reasoning families by model id, but a
    /// third-party reasoning model reached through a gateway (`kimi-*`,
    /// `deepseek-r*`, `glm-*`, or a gateway alias such as `default`) matches no
    /// such id, so its requests carried no effort field and `/effort` — the
    /// Smart dynamic band included — had no effect on them. Set this `true` for
    /// an endpoint whose models do take `reasoning_effort`. Left `false` (the
    /// default) for endpoints that would 400 on the unknown field.
    #[serde(default)]
    pub supports_reasoning_effort: bool,
}

/// A provider's `fast_model` as a person may have written it: one model id,
/// or nothing. Anything else — a number, a flag, a list — names no model:
/// it is dropped, with one line said about it, and the provider stands as if
/// the key were not there. The array's other keys fail the whole array when
/// they are the wrong shape; a key added for a convenience does not get to
/// cost a person every provider they declared.
fn fast_model_or_none<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let shape = match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(id) => return Ok(Some(id)),
        serde_json::Value::Null => return Ok(None),
        serde_json::Value::Bool(_) => "true or false",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::Array(_) => "a list",
        serde_json::Value::Object(_) => "an object",
    };
    // The shape and not the value: what a person put under a key that takes
    // none of it is not this line's to show.
    eprintln!("[zo] a provider's `fast_model` is one model id of its own, in quotes; {shape} names none and is not used");
    Ok(None)
}

/// One model's own limits, where it states them; `None` defers to the
/// provider-wide value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModelLimits {
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_request_bytes: Option<u64>,
    pub supports_vision: Option<bool>,
}

impl ModelLimits {
    /// Whether any limit is stated (a zero states nothing).
    #[must_use]
    pub fn is_stated(self) -> bool {
        self.context_window.is_some_and(|value| value > 0)
            || self.max_output_tokens.is_some_and(|value| value > 0)
            || self.max_request_bytes.is_some_and(|value| value > 0)
            || self.supports_vision.is_some()
    }
}

/// One entry of a custom provider's `models`: a plain id (`"vendor/x"`), or
/// an object naming the id with that model's own limits —
/// `{"id": "vendor/x", "context_window": 1048576, "max_output_tokens": 65536}`.
/// Both shapes parse into this one type, so a file of plain ids keeps working
/// and a router that read each model's window off its `/models` answer can say
/// so per model instead of one number for all of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "CustomModelWire")]
pub struct CustomModel {
    pub id: String,
    pub limits: ModelLimits,
}

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "a model id, or an object {\"id\", \"context_window\", \"max_output_tokens\"}"
)]
enum CustomModelWire {
    Id(String),
    Stated {
        id: String,
        #[serde(default)]
        context_window: Option<u64>,
        #[serde(default)]
        max_output_tokens: Option<u64>,
        #[serde(default)]
        max_request_bytes: Option<u64>,
        #[serde(default)]
        supports_vision: Option<bool>,
    },
}

impl From<CustomModelWire> for CustomModel {
    fn from(wire: CustomModelWire) -> Self {
        match wire {
            CustomModelWire::Id(id) => Self {
                id,
                limits: ModelLimits::default(),
            },
            CustomModelWire::Stated {
                id,
                context_window,
                max_output_tokens,
                max_request_bytes,
                supports_vision,
            } => Self {
                id,
                limits: ModelLimits {
                    context_window,
                    max_output_tokens,
                    max_request_bytes,
                    supports_vision,
                },
            },
        }
    }
}

const fn default_requires_auth() -> bool {
    true
}

const fn default_include_usage() -> bool {
    true
}

/// Leak an owned string to `&'static str`. Sound for process-lifetime config:
/// the custom catalog is parsed once at process start and lives forever.
fn leak(value: &str) -> &'static str {
    Box::leak(value.to_owned().into_boxed_str())
}

fn env_var_slice(value: &'static str) -> &'static [&'static str] {
    if value.is_empty() {
        &[]
    } else {
        Box::leak(vec![value].into_boxed_slice())
    }
}

impl CustomProviderConfig {
    /// Bridge to the `&'static str`-based [`OpenAiCompatConfig`] the client
    /// consumes, leaking the strings once. `base_url_env` is left empty so the
    /// client uses `base_url` directly with no env indirection.
    #[must_use]
    pub fn to_static_config(&self) -> OpenAiCompatConfig {
        let mut config = OpenAiCompatConfig::from_user(
            &self.name,
            &self.base_url,
            self.auth_env.as_deref(),
            self.include_usage,
        );
        // Operator opt-in: a vision-capable custom endpoint re-enables `image_url`
        // parts that `from_user` conservatively disabled.
        config.supports_vision = self.supports_vision.unwrap_or(false);
        // Same shape of opt-in for the effort field: without it a gateway-served
        // reasoning model gets no `reasoning_effort` at all.
        config.supports_reasoning_effort = self.supports_reasoning_effort;
        config.user_agent = self.resolve_user_agent();
        config.client_headers = self.resolve_client_headers();
        if let Some(connection) = &self.connection {
            config.auth_header = leak(&connection.auth.header);
            config.auth_scheme = connection.auth.scheme.as_deref().map(leak);
        }
        if self.connection.is_some() || self.auth_env.as_deref().is_some_and(|name| name.starts_with(judgment_provider::connections::ROUTER_KEY_ENV_PREFIX)) {
            let row = serde_json::json!({"name":self.name,"base_url":self.base_url,"auth_env":self.auth_env,"requires_auth":self.requires_auth,
                "headers":self.headers,"client_fingerprint":self.client_fingerprint,"user_agent":self.user_agent});
            let mut row = row;
            if let Some(connection) = &self.connection { row["connection"] = serde_json::json!(connection); }
            // A malformed binding remains bound and refuses; it must not fall back to a legacy key.
            config.connection_id = Some(leak(&judgment_provider::connections::metadata(&row).map(|meta| meta.id).unwrap_or_default()));
            config.connection_stamp = judgment_provider::connections::route_stamp(&row).ok().map(|stamp| leak(&stamp));
        }
        config
    }

    /// Resolve the effective `User-Agent`: a raw [`Self::user_agent`] wins, then
    /// a named [`Self::client_fingerprint`] preset, else `None`.
    fn resolve_user_agent(&self) -> Option<&'static str> {
        if let Some(user_agent) = self
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(leak(user_agent));
        }
        self.client_fingerprint
            .as_deref()
            .and_then(client_fingerprint_user_agent)
    }

    /// Leak the operator-declared extra headers into the process-lifetime slice
    /// the client sends. Header names are trimmed; blank names are dropped.
    fn resolve_client_headers(&self) -> &'static [(&'static str, &'static str)] {
        let Some(headers) = self.headers.as_ref() else {
            return &[];
        };
        let pairs: Vec<(&'static str, &'static str)> = headers
            .iter()
            .filter(|(name, _)| !name.trim().is_empty())
            .map(|(name, value)| (leak(name.trim()), leak(value.as_str())))
            .collect();
        if pairs.is_empty() {
            &[]
        } else {
            Box::leak(pairs.into_boxed_slice())
        }
    }
}

#[derive(Clone)]
enum OpenAiCompatAuth {
    /// No authentication header (custom/self-hosted endpoints only).
    None,
    /// Static bearer value: OpenAI/xAI API keys and Gemini API keys all use the
    /// OpenAI-compatible `Authorization: Bearer ...` convention.
    StaticBearer(String),
    /// Resolve a fresh Google OAuth access token for Gemini requests from ADC
    /// or gcloud, using the cache in `google_auth` to avoid per-request mints.
    GoogleGeminiOAuth,
    /// The key of a router the window keeps, read again for each request: a
    /// client built while the key was missing, or while the keychain could not
    /// answer, sends it once it is there instead of going without it for the
    /// whole session (t-67811).
    WindowKey(&'static str),
}

/// A client's debug line names how it authenticates, never with what: a
/// bearer is a key or a login token, and a `{client:?}` in a panic or a log
/// must not carry it (a test's expect message once did).
/// Whether a client authenticates with exactly `bearer` — the answer a test
/// needs from a client whose debug line names no secret.
#[cfg(test)]
impl OpenAiCompatClient {
    #[must_use]
    pub(crate) fn speaks_with_bearer(&self, bearer: &str) -> bool {
        matches!(&self.auth, OpenAiCompatAuth::StaticBearer(held) if held == bearer)
    }
}

impl std::fmt::Debug for OpenAiCompatAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::StaticBearer(_) => f.write_str("StaticBearer(<redacted>)"),
            Self::GoogleGeminiOAuth => f.write_str("GoogleGeminiOAuth"),
            Self::WindowKey(env) => write!(f, "WindowKey({env})"),
        }
    }
}

fn read_bound_connection_key(config: OpenAiCompatConfig) -> Result<Option<String>, ApiError> {
    let path = core_types::paths::default_config_home().join("settings.json");
    let _guard = zerocode_core::settings_file_lock::SettingsFileLock::acquire(&path)?;
    let root = crate::connection_keys::read_settings(&path)?;
    let row = judgment_provider::connections::row(&root, config.connection_id.ok_or(ApiError::ConnectionChanged)?)
        .map_err(|_| ApiError::ConnectionChanged)?;
    let stamp = judgment_provider::connections::route_stamp(row).map_err(|_| ApiError::ConnectionChanged)?;
    if config.connection_stamp != Some(stamp.as_str()) { return Err(ApiError::ConnectionChanged); }
    super::fresh_connection_key(config.api_key_env, &stamp)
}

#[derive(Debug, Clone)]
pub struct OpenAiCompatClient {
    http: reqwest::Client,
    auth: OpenAiCompatAuth,
    config: OpenAiCompatConfig,
    base_url: String,
    max_retries: u32,
    initial_backoff: Duration,
    max_backoff: Duration,
}

impl OpenAiCompatClient {
    const fn config(&self) -> OpenAiCompatConfig {
        self.config
    }
    #[must_use]
    pub fn new(api_key: impl Into<String>, config: OpenAiCompatConfig) -> Self {
        Self::new_with_auth(OpenAiCompatAuth::StaticBearer(api_key.into()), config)
    }

    fn new_with_auth(auth: OpenAiCompatAuth, config: OpenAiCompatConfig) -> Self {
        Self {
            http: super::shared_http_client(),
            auth,
            config,
            base_url: read_base_url(config),
            max_retries: DEFAULT_MAX_RETRIES,
            initial_backoff: DEFAULT_INITIAL_BACKOFF,
            max_backoff: DEFAULT_MAX_BACKOFF,
        }
    }

    #[must_use]
    pub fn google_oauth(config: OpenAiCompatConfig) -> Self {
        Self::new_with_auth(OpenAiCompatAuth::GoogleGeminiOAuth, config)
    }

    pub fn from_env(config: OpenAiCompatConfig) -> Result<Self, ApiError> {
        let Some(api_key) = (if config.connection_id.is_some() { read_bound_connection_key(config)? } else { read_api_key(config.api_key_env)? }) else {
            return Err(ApiError::missing_credentials(
                config.provider_name,
                config.credential_env_vars(),
            ));
        };
        Self::new(api_key, config).with_connection_transport()
    }

    pub fn from_env_optional_auth(config: OpenAiCompatConfig) -> Result<Self, ApiError> {
        if config.connection_id.is_some() {
            let auth = read_bound_connection_key(config)?.map_or(OpenAiCompatAuth::None, OpenAiCompatAuth::StaticBearer);
            return Self::new_with_auth(auth, config).with_connection_transport();
        }
        let auth = read_env_non_empty(config.api_key_env)?
            .or_else(|| read_saved_api_key_non_empty(config.api_key_env))
            .map_or_else(
                || {
                    if super::window_router_key(config.api_key_env) {
                        OpenAiCompatAuth::WindowKey(config.api_key_env)
                    } else {
                        OpenAiCompatAuth::None
                    }
                },
                OpenAiCompatAuth::StaticBearer,
            );
        Ok(Self::new_with_auth(auth, config))
    }

    fn with_connection_transport(mut self) -> Result<Self, ApiError> {
        if self.config.connection_id.is_some() {
            self.http = super::tuned_http_builder().redirect(reqwest::redirect::Policy::none()).build()?;
        }
        Ok(self)
    }

    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// This client for a request that runs beside the turn's own; it holds
    /// nothing of a conversation. `None` for a server on this machine, which
    /// answers one request at a time.
    pub(crate) fn beside_turn(&self) -> Option<Self> {
        (!super::is_on_this_machine(&self.base_url)).then(|| self.clone())
    }

    #[must_use]
    pub fn with_retry_policy(
        mut self,
        max_retries: u32,
        initial_backoff: Duration,
        max_backoff: Duration,
    ) -> Self {
        self.max_retries = max_retries;
        self.initial_backoff = initial_backoff;
        self.max_backoff = max_backoff;
        self
    }

    pub async fn send_message(
        &self,
        request: &MessageRequest,
    ) -> Result<MessageResponse, ApiError> {
        let request = request.for_stream_mode(false);
        let (response, wire) = self.send_with_retry(&request).await?;
        let request_id = request_id_from_headers(response.headers());
        let mut normalized = match wire {
            Wire::Chat => {
                let payload = response.json::<ChatCompletionResponse>().await?;
                normalize_response(&request.model, payload)?
            }
            Wire::Responses => {
                let payload = response.json::<Value>().await?;
                responses_wire::api_response(&payload, &request.model, &self.base_url)
            }
        };
        if normalized.request_id.is_none() {
            normalized.request_id = request_id;
        }
        Ok(normalized)
    }

    pub async fn stream_message(
        &self,
        request: &MessageRequest,
    ) -> Result<MessageStream, ApiError> {
        let request = request.for_stream_mode(true);
        let (response, wire) = self.send_with_retry(&request).await?;
        Ok(MessageStream {
            request_id: request_id_from_headers(response.headers()),
            response,
            decoder: StreamDecoder::new(wire, request.model.clone(), &self.base_url),
            pending: VecDeque::new(),
            failure: None,
            done: false,
            client: self.clone(),
            request: request.into_owned(),
            committed: false,
            restart_attempts: 0,
            restart_window_start: None,
            max_restart_wallclock: super::DEFAULT_MAX_RESTART_WALLCLOCK,
            retry_notice: super::StreamRetryNotifier::none(),
        })
    }

    /// The response to `request`, and the wire it came back on.
    async fn send_with_retry(
        &self,
        request: &MessageRequest,
    ) -> Result<(reqwest::Response, Wire), ApiError> {
        let mut attempts = 0;
        // Two refusals are each answered once per request, and what they say
        // is kept for the rest of the process (`responses_wire`): an effort
        // the model does not take goes again at the highest rung the refusal
        // lists, and function tools the model takes only on `/responses` (in
        // OpenAI's words) go again there. Any other refusal comes back as it
        // came.
        let mut effort_sent_again = false;
        let mut wire_changed = false;
        // What this endpoint answered about `reasoning_content` before, kept
        // in zo's home (`endpoint_capabilities`). A refusal that may be about
        // the field is answered once with the other way to send it — with an
        // answer kept, only a refusal that names the field — and that other
        // way is kept only once the same request succeeds with it, never on a
        // 429 or a server error.
        let known = endpoint_capabilities::reasoning_answer(&self.base_url, &request.model);
        let mut candidate = None;
        // The refusal of the request as first sent, while the other way is
        // tried: when that way is refused for the field, the first refusal is
        // the one that says what is wrong (a context too long goes on to
        // compaction instead of ending the turn on the field).
        let mut first_refusal: Option<(ApiError, bool)> = None;
        let config = request_config_for_base_url(self.config(), &self.base_url);

        let last_error = loop {
            attempts += 1;
            let answer = candidate.or(known);
            let learned = responses_wire::learned(&self.base_url, &request.model);
            let wire = responses_wire::wire_for(request, &learned);
            let sent = self
                .send_raw_request(request, answer, wire, learned.efforts.as_deref())
                .await;
            let retryable_error = match sent {
                Ok((response, key_sent)) => match expect_success(response).await {
                    Ok(response) => {
                        if candidate.is_some() {
                            endpoint_capabilities::note_reasoning_answer(
                                &self.base_url,
                                &request.model,
                                candidate,
                            );
                        }
                        return Ok((response, wire));
                    }
                    Err(error) if error.is_retryable() && attempts <= self.max_retries + 1 => error,
                    Err(error) => {
                        // Neither is a transient failure: no backoff, and the
                        // attempt is not spent.
                        if !effort_sent_again && responses_wire::lists_supported_values(&error) {
                            // Read against the body that went out: the rung it
                            // carried is the one refused.
                            let (_, sent) =
                                self.request_body(request, answer, wire, learned.efforts.as_deref());
                            if let Some(accepted) = responses_wire::efforts_to_send_again(&error, &sent) {
                                responses_wire::learn_efforts(&self.base_url, &request.model, accepted);
                                effort_sent_again = true;
                                attempts -= 1;
                                continue;
                            }
                        }
                        if !wire_changed
                            && wire == Wire::Chat
                            && responses_wire::sends_tools_to_responses(&error)
                        {
                            responses_wire::learn_responses(&self.base_url, &request.model);
                            wire_changed = true;
                            attempts -= 1;
                            continue;
                        }
                        // `reasoning_content` is a field of the Chat wire.
                        if wire == Wire::Responses {
                            return Err(self.refused_router_key(error, key_sent));
                        }
                        if candidate.is_none() {
                            if let Some(other) =
                                reasoning_answer_to_try(&error, request, &config, answer)
                            {
                                // Not a transient failure: no backoff, and the
                                // attempt is not spent.
                                candidate = Some(other);
                                first_refusal = Some((error, key_sent));
                                attempts -= 1;
                                continue;
                            }
                        } else if names_the_reasoning_field(&error) {
                            if let Some((first, first_key_sent)) = first_refusal.take() {
                                return Err(self.refused_router_key(first, first_key_sent));
                            }
                        }
                        return Err(self.refused_router_key(error, key_sent));
                    }
                },
                Err(error) if error.is_retryable() && attempts <= self.max_retries + 1 => error,
                Err(error) => return Err(error),
            };

            let Some(wait) = self.wait_before_retry(attempts, &retryable_error)? else {
                break retryable_error;
            };
            tokio::time::sleep(wait).await;
        };

        Err(ApiError::RetriesExhausted {
            attempts,
            last_error: Box::new(last_error),
        })
    }

    /// How long to wait after attempt number `attempts`, or `None` to make no
    /// other. The wait the server asked for is kept as far as these retries
    /// reach. A capacity refusal that asks for more goes up at once, with the
    /// wait on it: the turn can wait it out or change model, this can only
    /// ask again.
    fn wait_before_retry(
        &self,
        attempts: u32,
        error: &ApiError,
    ) -> Result<Option<Duration>, ApiError> {
        let reach = self.max_backoff * (self.max_retries + 1);
        let asked = error.retry_after().unwrap_or_default();
        if attempts > self.max_retries || (error.is_rate_limit() && asked > reach) {
            return Ok(None);
        }
        let own = super::retry_backoff::spread_backoff(self.backoff_for_attempt(attempts)?);
        Ok(Some(own.max(asked.min(reach))))
    }

    /// A 401 from a router the window keeps a key for points at that key
    /// ([`ApiError::RouterKeyRefused`]); any other failure is kept as it came.
    fn refused_router_key(&self, error: ApiError, key_sent: bool) -> ApiError {
        if error.is_unauthorized() && super::window_router_key(self.config.api_key_env) {
            ApiError::RouterKeyRefused {
                provider: self.config.provider_name,
                key_sent,
                refusal: Box::new(error),
            }
        } else {
            error
        }
    }

    /// Where `request` goes on `wire`, and the body it carries there, with the
    /// effort lowered to the rungs `efforts` names when the endpoint named
    /// them.
    fn request_body(
        &self,
        request: &MessageRequest,
        answer: Option<ReasoningAnswer>,
        wire: Wire,
        efforts: Option<&[crate::types::EffortLevel]>,
    ) -> (String, Value) {
        let config = request_config_for_base_url(self.config(), &self.base_url);
        let (request_url, mut body) = match wire {
            Wire::Chat => {
                let mut body = build_chat_completion_request_with_answer(request, config, answer);
                if is_official_google_base_url(&self.base_url) {
                    sign_google_tool_calls(&mut body, &request.messages);
                }
                (chat_completions_endpoint(&self.base_url), body)
            }
            Wire::Responses => (
                responses_wire::responses_endpoint(&self.base_url),
                responses_wire::api_responses_body(request, config, &self.base_url, request.stream),
            ),
        };
        if let Some(accepted) = efforts {
            responses_wire::clamp_effort(&mut body, accepted);
        }
        (request_url, body)
    }

    /// The response, and whether a key went with the request
    /// ([`Self::request_body`] says what goes where).
    async fn send_raw_request(
        &self,
        request: &MessageRequest,
        answer: Option<ReasoningAnswer>,
        wire: Wire,
        efforts: Option<&[crate::types::EffortLevel]>,
    ) -> Result<(reqwest::Response, bool), ApiError> {
        let (request_url, body) = self.request_body(request, answer, wire, efforts);
        let payload = serde_json::to_vec(&body)?;
        super::debug_dump_with(DEBUG_ENV, "openai-compat", "request", || {
            format!("POST {request_url}\n{body}")
        });
        let bytes = payload.len();
        // The exact body is known only here. It stops here when it is over a
        // declared ceiling or no smaller than a size this endpoint refused —
        // never for being larger than one it took: a size planned under is a
        // safe target, not a limit (`endpoint_capabilities::preflight`).
        let refused = endpoint_capabilities::request_body_bounds(&self.base_url, &request.model);
        if let Some(error) = endpoint_capabilities::preflight(
            bytes,
            super::declared_max_request_bytes_for_model(&request.model),
            refused,
        ) {
            return Err(error);
        }
        let builder = self
            .http
            .post(&request_url)
            .header("content-type", "application/json")
            .body(payload);
        let builder = self.apply_client_identity(builder);
        let (builder, key_sent) = self.apply_auth(builder).await?;
        let response = builder.send().await.map_err(ApiError::from)?;
        endpoint_capabilities::note_http_status(
            &self.base_url,
            &request.model,
            response.status(),
            bytes,
            refused,
        );
        Ok((response, key_sent))
    }

    /// Present the operator-configured client fingerprint (`User-Agent` and any
    /// extra headers) so gateways that whitelist a specific client wire image
    /// accept the request. A no-op for built-in providers, which carry none.
    fn apply_client_identity(&self, mut builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(user_agent) = self.config.user_agent {
            builder = builder.header("user-agent", user_agent);
        }
        for (name, value) in self.config.client_headers {
            builder = builder.header(*name, *value);
        }
        builder
    }

    /// Read model metadata with this connection's auth and client headers.
    pub(super) async fn read_model_capabilities(&self) -> Result<(), ApiError> {
        let endpoint = super::custom_models::models_endpoint(&self.base_url);
        let builder = self.http.get(endpoint).timeout(Duration::from_secs(2));
        let builder = self.apply_client_identity(builder);
        let (builder, _) = self.apply_auth(builder).await?;
        let response = expect_success(builder.send().await?).await?;
        let body = response.json::<ModelsListResponse>().await?;
        super::custom_models::remember(&self.base_url, &body.data);
        Ok(())
    }

    fn authenticate(&self, builder: reqwest::RequestBuilder, key: &str) -> reqwest::RequestBuilder {
        let value = self.config.auth_scheme.map_or_else(|| key.to_string(), |scheme| format!("{scheme} {key}"));
        builder.header(self.config.auth_header, value)
    }

    async fn apply_auth(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<(reqwest::RequestBuilder, bool), ApiError> {
        match &self.auth {
            OpenAiCompatAuth::None => Ok((builder, false)),
            OpenAiCompatAuth::StaticBearer(token) if token.is_empty() => Ok((builder, false)),
            OpenAiCompatAuth::StaticBearer(token) => Ok((self.authenticate(builder, token), true)),
            OpenAiCompatAuth::WindowKey(env) => Ok(match read_env_non_empty(env)? {
                Some(key) => (self.authenticate(builder, &key), true),
                None => (builder, false),
            }),
            OpenAiCompatAuth::GoogleGeminiOAuth => {
                let token = super::google_auth::gemini_access_token().await?;
                let builder = builder.bearer_auth(token);
                Ok((
                    if let Some(project) = super::google_auth::request_user_project() {
                        builder.header("x-goog-user-project", project)
                    } else {
                        builder
                    },
                    true,
                ))
            }
        }
    }

    fn backoff_for_attempt(&self, attempt: u32) -> Result<Duration, ApiError> {
        super::backoff_for_attempt(attempt, self.initial_backoff, self.max_backoff)
    }
}

#[derive(Debug)]
pub struct MessageStream {
    request_id: Option<String>,
    response: reqwest::Response,
    decoder: StreamDecoder,
    pending: VecDeque<StreamEvent>,
    /// A failure the stream itself reported (a `/responses` `response.failed`
    /// or `error` event), surfaced once the events that came before it in the
    /// same chunk have been handed out.
    failure: Option<ApiError>,
    done: bool,
    client: OpenAiCompatClient,
    request: MessageRequest,
    committed: bool,
    restart_attempts: u32,
    /// Start of the restart sequence (first restart), for the wall-clock
    /// ceiling in [`super::should_restart_within_budget`].
    restart_window_start: Option<std::time::Instant>,
    /// Total wall-clock ceiling over the restart sequence. Constant in
    /// production ([`super::DEFAULT_MAX_RESTART_WALLCLOCK`]); a field so tests
    /// can exercise the reopen-timeout path without multi-minute waits.
    max_restart_wallclock: Duration,
    /// Optional sink fired just before each transparent restart sleeps, so a
    /// live UI can show the reconnect pause instead of a freeze.
    retry_notice: super::StreamRetryNotifier,
}

impl MessageStream {
    /// Install a mid-stream restart notice sink. `None` by default: notices
    /// are dropped, preserving log-only behaviour for non-interactive callers.
    #[must_use]
    pub fn with_retry_notice_callback(
        mut self,
        callback: impl Fn(core_types::StreamRetryNotice) + Send + Sync + 'static,
    ) -> Self {
        self.retry_notice.install(callback);
        self
    }

    #[must_use]
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    pub async fn next_event(&mut self) -> Result<Option<StreamEvent>, ApiError> {
        let idle_timeout = super::stream_idle_timeout();
        loop {
            if let Some(event) = self.pending.pop_front() {
                if crosses_restart_commit_boundary(&event) {
                    self.committed = true;
                }
                return Ok(Some(event));
            }

            if let Some(failure) = self.failure.take() {
                if self.can_restart(&failure) {
                    self.restart(&failure).await?;
                    continue;
                }
                return Err(failure);
            }

            if self.done {
                self.pending.extend(self.decoder.finish()?);
                if let Some(event) = self.pending.pop_front() {
                    return Ok(Some(event));
                }
                return Ok(None);
            }

            // Per-chunk idle timeout: each received chunk resets the budget, so a
            // long-but-active stream is never cut, while a silent/half-open
            // connection surfaces a retryable error instead of parking this read
            // forever (which would also stall the caller's wall-clock deadline).
            let read = match idle_timeout {
                Some(idle) => match tokio::time::timeout(idle, self.response.chunk()).await {
                    Ok(chunk) => chunk.map_err(ApiError::from),
                    Err(_elapsed) => Err(ApiError::stream_idle_timeout(idle)),
                },
                None => self.response.chunk().await.map_err(ApiError::from),
            };
            let chunk = match read {
                Ok(chunk) => chunk,
                Err(error) if self.can_restart(&error) => {
                    self.restart(&error).await?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            match chunk {
                // A decoded frame can itself BE the failure: a gateway that dies
                // after the response headers are out sends `{"error": {...}}` where
                // a chunk belongs ([`parse_stream_error_frame`], which already
                // computes `retryable` from the shared capacity vocabulary). That
                // error surfaces from the parser rather than the body read, so a
                // bare `?` here skipped the restart gate entirely and a recoverable
                // pre-commit capacity refusal became a turn-level failure — the same
                // defect the Anthropic lane carried. The gate itself decides: it
                // demands `error.is_retryable()` and `!committed`, so a
                // malformed-payload or context-length failure still propagates, and
                // a frame arriving after visible output still propagates rather than
                // duplicating it. A Chat `ingest_chunk` failure reaches the same
                // gate and always propagates: the state machine only ever fails on
                // protocol shape, never on capacity, so it is never retryable. A
                // `/responses` stream reports its own failure as an event, which
                // waits in `self.failure` until the events before it are out.
                Some(chunk) => match self.decoder.push(&chunk) {
                    Ok((events, failure)) => {
                        self.pending.extend(events);
                        self.failure = failure;
                    }
                    Err(error) if self.can_restart(&error) => {
                        self.restart(&error).await?;
                    }
                    Err(error) => return Err(error),
                },
                None => {
                    self.done = true;
                }
            }
        }
    }

    fn can_restart(&self, error: &ApiError) -> bool {
        super::should_restart_within_budget(
            self.committed,
            error.is_retryable(),
            self.restart_attempts,
            self.client.max_retries,
            self.restart_window_start.map(|start| start.elapsed()),
            self.max_restart_wallclock,
        )
    }

    async fn restart(&mut self, last_error: &ApiError) -> Result<(), ApiError> {
        let window_start = *self
            .restart_window_start
            .get_or_insert_with(std::time::Instant::now);
        self.restart_attempts += 1;
        let base = self.client.backoff_for_attempt(self.restart_attempts)?;
        let delay = super::retry_backoff::spread_backoff(base);
        // Surface the otherwise-silent reconnect pause to a live UI so it
        // reads as "reconnecting", not a freeze. Same classifier label as the
        // establish-time retry notice so the wording stays in lockstep.
        self.retry_notice.notify(core_types::StreamRetryNotice {
            kind: core_types::StreamNoticeKind::Reconnect,
            label: core_types::retry_signal::retry_notice_label(&last_error.to_string()),
            attempt: self.restart_attempts,
            max_attempts: self.client.max_retries,
            delay,
            no_progress: None,
        });
        tokio::time::sleep(delay).await;
        // The shared HTTP client deliberately carries no blanket request
        // timeout, so a reconnect the server accepts but never answers would
        // park this await forever — and the between-attempts wall-clock gate
        // in `can_restart` would never run again. Bound the reopen by the
        // budget remaining in the restart window instead.
        let remaining = self
            .max_restart_wallclock
            .saturating_sub(window_start.elapsed());
        let (response, wire) =
            match tokio::time::timeout(remaining, self.client.send_with_retry(&self.request)).await
            {
                Ok(response) => response?,
                Err(_elapsed) => return Err(ApiError::stream_restart_timeout(remaining)),
            };
        self.request_id = request_id_from_headers(response.headers());
        self.response = response;
        self.pending.clear();
        self.failure = None;
        self.done = false;
        self.decoder =
            StreamDecoder::new(wire, self.request.model.clone(), &self.client.base_url);
        Ok(())
    }
}

/// How one stream's bytes become zo's events: the Chat wire's chunks, or the
/// `/responses` events ([`responses_wire::ResponsesDecoder`]).
#[derive(Debug)]
enum StreamDecoder {
    Chat(Box<ChatDecoder>),
    Responses(Box<responses_wire::ResponsesDecoder>),
}

#[derive(Debug)]
struct ChatDecoder {
    parser: OpenAiSseParser,
    state: StreamState,
}

impl StreamDecoder {
    fn new(wire: Wire, model: String, base_url: &str) -> Self {
        match wire {
            Wire::Chat => Self::Chat(Box::new(ChatDecoder {
                parser: OpenAiSseParser::new(),
                state: StreamState::new(model),
            })),
            Wire::Responses => {
                Self::Responses(Box::new(responses_wire::ResponsesDecoder::new(model, base_url)))
            }
        }
    }

    /// The events one chunk completes, and a failure the stream reported in
    /// it. An `Err` is a chunk that could not be read at all.
    fn push(&mut self, chunk: &[u8]) -> Result<(Vec<StreamEvent>, Option<ApiError>), ApiError> {
        match self {
            Self::Chat(chat) => {
                let mut events = Vec::new();
                for parsed in chat.parser.push(chunk)? {
                    events.extend(chat.state.ingest_chunk(parsed)?);
                }
                Ok((events, None))
            }
            Self::Responses(decoder) => decoder.push(chunk),
        }
    }

    /// What closes the message once the body has ended. The `/responses`
    /// events close it themselves (`response.completed`), as on the
    /// subscription's stream.
    fn finish(&mut self) -> Result<Vec<StreamEvent>, ApiError> {
        match self {
            Self::Chat(chat) => chat.state.finish(),
            Self::Responses(responses) => {
                let (events, failure) = responses.finish();
                if let Some(error) = failure {
                    return Err(error);
                }
                Ok(events)
            }
        }
    }
}

#[derive(Debug, Default)]
struct OpenAiSseParser {
    buffer: Vec<u8>,
    // Resume separator scans across pushes. Large provider frames can arrive
    // split across many chunks; rescanning the whole buffer on every push is
    // quadratic and can make the TUI appear frozen before a burst of output.
    scanned: usize,
}

impl OpenAiSseParser {
    fn new() -> Self {
        Self::default()
    }

    fn push(&mut self, chunk: &[u8]) -> Result<Vec<ChatCompletionChunk>, ApiError> {
        // Bound the retained partial-frame buffer with the crate-wide SSE cap so
        // a stream that never emits a separator cannot grow memory without limit.
        crate::sse::guard_sse_buffer_push(self.buffer.len(), chunk.len())?;
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();

        while let Some(frame) = next_sse_frame(&mut self.buffer, &mut self.scanned) {
            if let Some(event) = parse_sse_frame(&frame)? {
                events.push(event);
            }
        }

        Ok(events)
    }
}

/// Content-block index reserved for the coalesced reasoning/thinking block
/// (`reasoning_content` from DeepSeek-reasoner and other OpenAI-compatible
/// reasoners). `u32::MAX` so it never collides with the answer-text block
/// (index 0) or tool-call blocks (`slot + 1`).
const OPENAI_REASONING_BLOCK_INDEX: u32 = u32::MAX;

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug)]
struct StreamState {
    model: String,
    message_started: bool,
    text_started: bool,
    text_finished: bool,
    reasoning_started: bool,
    reasoning_finished: bool,
    finished: bool,
    stop_reason: Option<String>,
    usage: Option<Usage>,
    tool_calls: BTreeMap<u32, ToolCallState>,
}

impl StreamState {
    fn new(model: String) -> Self {
        Self {
            model,
            message_started: false,
            text_started: false,
            text_finished: false,
            reasoning_started: false,
            reasoning_finished: false,
            finished: false,
            stop_reason: None,
            usage: None,
            tool_calls: BTreeMap::new(),
        }
    }

    /// Emit a streamed reasoning/thinking delta, opening the coalesced reasoning
    /// block on first use. Mirrors the answer-text path but on
    /// [`OPENAI_REASONING_BLOCK_INDEX`].
    fn push_reasoning_delta(&mut self, events: &mut Vec<StreamEvent>, reasoning: &str) {
        if !self.reasoning_started {
            self.reasoning_started = true;
            events.push(StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index: OPENAI_REASONING_BLOCK_INDEX,
                content_block: OutputContentBlock::Thinking {
                    thinking: String::new(),
                    signature: None,
                },
            }));
        }
        events.push(StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
            index: OPENAI_REASONING_BLOCK_INDEX,
            delta: ContentBlockDelta::ThinkingDelta {
                thinking: reasoning.to_string(),
            },
        }));
    }

    /// Close the reasoning block if it is open — called when the answer begins
    /// and at stream end so reasoning never lingers `done:false` above later
    /// content (the relayout flicker). Idempotent.
    fn close_reasoning(&mut self, events: &mut Vec<StreamEvent>) {
        if self.reasoning_started && !self.reasoning_finished {
            self.reasoning_finished = true;
            events.push(StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                index: OPENAI_REASONING_BLOCK_INDEX,
            }));
        }
    }

    fn ingest_chunk(&mut self, chunk: ChatCompletionChunk) -> Result<Vec<StreamEvent>, ApiError> {
        let mut events = Vec::new();
        if !self.message_started {
            self.message_started = true;
            events.push(StreamEvent::MessageStart(MessageStartEvent {
                message: MessageResponse {
                    id: chunk.id.unwrap_or_default(),
                    kind: "message".to_string(),
                    role: "assistant".to_string(),
                    content: Vec::new(),
                    model: chunk.model.clone().unwrap_or_else(|| self.model.clone()),
                    stop_reason: None,
                    stop_sequence: None,
                    stop_details: None,
                    usage: Usage::default(),
                    request_id: None,
                    thought_signature: None,
                    reasoning_replay: None,
                    context_management: None,
                },
            }));
        }

        if let Some(usage) = chunk.usage {
            self.usage = Some(usage.counted());
        }

        for choice in chunk.choices {
            // Reasoning (`reasoning_content`) streams ahead of the answer on
            // OpenAI-compatible reasoners (DeepSeek-reasoner); dropped once the
            // answer has begun (see `push_reasoning_delta` / `close_reasoning`).
            if !self.text_started {
                if let Some(reasoning) = choice
                    .delta
                    .reasoning_content
                    .filter(|value| !value.is_empty())
                {
                    self.push_reasoning_delta(&mut events, &reasoning);
                }
            }

            if let Some(content) = choice.delta.content.filter(|value| !value.is_empty()) {
                if !self.text_started {
                    // The answer has begun: settle the reasoning block first so it
                    // reads as `done` instead of lingering open above the prose.
                    self.close_reasoning(&mut events);
                    self.text_started = true;
                    events.push(StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                        index: 0,
                        content_block: OutputContentBlock::Text {
                            text: String::new(),
                        },
                    }));
                }
                events.push(StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                    index: 0,
                    delta: ContentBlockDelta::TextDelta { text: content },
                }));
            }

            for tool_call in choice.delta.tool_calls {
                let slot = self.tool_slot(&tool_call);
                let state = self.tool_calls.entry(slot).or_default();
                state.slot = slot;
                state.apply(tool_call);
                let block_index = state.block_index();
                if !state.started {
                    if let Some(start_event) = state.start_event()? {
                        state.started = true;
                        events.push(StreamEvent::ContentBlockStart(start_event));
                    } else {
                        continue;
                    }
                }
                if let Some(delta_event) = state.delta_event() {
                    events.push(StreamEvent::ContentBlockDelta(delta_event));
                }
                if choice.finish_reason.as_deref() == Some("tool_calls") && !state.stopped {
                    state.stopped = true;
                    events.push(StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                        index: block_index,
                    }));
                }
            }

            if let Some(finish_reason) = choice.finish_reason {
                self.stop_reason = Some(normalize_finish_reason(&finish_reason));
                if finish_reason == "tool_calls" {
                    for state in self.tool_calls.values_mut() {
                        if state.started && !state.stopped {
                            state.stopped = true;
                            events.push(StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                                index: state.block_index(),
                            }));
                        }
                    }
                }
            }
        }

        Ok(events)
    }

    /// The call a streamed piece belongs to. Most servers say so by `index`.
    /// Google sends the calls of a group without one, and Ollama gives them all
    /// the same, so a named piece with another `id` opens a call of its own.
    /// Another `id` without a name does not: some servers make one up for every
    /// piece. A piece that says neither goes to the newest call.
    fn tool_slot(&self, piece: &DeltaToolCall) -> u32 {
        let id = piece.id.as_deref().filter(|id| !id.is_empty());
        let opens = id.is_some() && piece.function.name.as_deref().is_some_and(|name| !name.is_empty());
        let mut calls = self
            .tool_calls
            .values()
            .rev()
            .filter(|call| piece.index.is_none() || call.index.is_none() || call.index == piece.index);
        let named = calls.clone().find(|call| id.is_some() && call.id.as_deref() == id);
        if let Some(call) = named.or_else(|| calls.find(|call| !opens || call.id.is_none())) {
            return call.slot;
        }
        piece
            .index
            .filter(|index| !self.tool_calls.contains_key(index))
            .unwrap_or_else(|| self.tool_calls.last_key_value().map_or(0, |(last, _)| last + 1))
    }

    fn finish(&mut self) -> Result<Vec<StreamEvent>, ApiError> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.finished = true;

        let mut events = Vec::new();
        // A reasoner that produced only reasoning (no answer text / tool call yet)
        // leaves the reasoning block open — settle it at stream end.
        self.close_reasoning(&mut events);
        if self.text_started && !self.text_finished {
            self.text_finished = true;
            events.push(StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                index: 0,
            }));
        }

        for state in self.tool_calls.values_mut() {
            if !state.started {
                if let Some(start_event) = state.start_event()? {
                    state.started = true;
                    events.push(StreamEvent::ContentBlockStart(start_event));
                    if let Some(delta_event) = state.delta_event() {
                        events.push(StreamEvent::ContentBlockDelta(delta_event));
                    }
                }
            }
            if state.started && !state.stopped {
                state.stopped = true;
                events.push(StreamEvent::ContentBlockStop(ContentBlockStopEvent {
                    index: state.block_index(),
                }));
            }
        }

        if self.message_started {
            events.push(StreamEvent::MessageDelta(MessageDeltaEvent {
                delta: MessageDelta {
                    stop_reason: Some(
                        self.stop_reason
                            .clone()
                            .unwrap_or_else(|| "end_turn".to_string()),
                    ),
                    stop_sequence: None,
                    stop_details: None,
                    thought_signature: self
                        .tool_calls
                        .first_key_value()
                        .and_then(|(_, call)| call.thought_signature.clone()),
                    reasoning_replay: None,
                },
                usage: self.usage.unwrap_or(Usage {
                    input_tokens: 0,
                    cache_creation_input_tokens: 0,
                    cache_read_input_tokens: 0,
                    output_tokens: 0,
                    output_tokens_details: None,
                    cache_creation: None,
                }),
                context_management: None,
            }));
            events.push(StreamEvent::MessageStop(MessageStopEvent {}));
        }
        Ok(events)
    }
}

#[derive(Debug, Default)]
struct ToolCallState {
    /// Its key in [`StreamState::tool_calls`].
    slot: u32,
    /// The `index` its pieces came with, when they had one.
    index: Option<u32>,
    id: Option<String>,
    name: Option<String>,
    arguments: String,
    thought_signature: Option<String>,
    emitted_len: usize,
    started: bool,
    stopped: bool,
}

impl ToolCallState {
    fn apply(&mut self, tool_call: DeltaToolCall) {
        self.index = self.index.or(tool_call.index);
        if let Some(id) = tool_call.id {
            self.id = Some(id);
        }
        if let Some(name) = tool_call.function.name {
            self.name = Some(name);
        }
        if let Some(arguments) = tool_call.function.arguments {
            self.arguments.push_str(&arguments);
        }
        if let Some(signature) = google_thought_signature(tool_call.extra_content.as_ref()) {
            self.thought_signature = Some(signature);
        }
    }

    const fn block_index(&self) -> u32 {
        self.slot + 1
    }

    #[allow(clippy::unnecessary_wraps)]
    fn start_event(&self) -> Result<Option<ContentBlockStartEvent>, ApiError> {
        let Some(name) = self.name.clone() else {
            return Ok(None);
        };
        let id = self
            .id
            .clone()
            .unwrap_or_else(|| format!("tool_call_{}", self.slot));
        Ok(Some(ContentBlockStartEvent {
            index: self.block_index(),
            content_block: OutputContentBlock::ToolUse {
                id,
                name,
                input: json!({}),
            },
        }))
    }

    fn delta_event(&mut self) -> Option<ContentBlockDeltaEvent> {
        if self.emitted_len >= self.arguments.len() {
            return None;
        }
        let delta = self.arguments[self.emitted_len..].to_string();
        self.emitted_len = self.arguments.len();
        Some(ContentBlockDeltaEvent {
            index: self.block_index(),
            delta: ContentBlockDelta::InputJsonDelta {
                partial_json: delta,
            },
        })
    }
}

/// Deserialize a field that some OpenAI-compatible gateways send as an explicit
/// `null` when empty. GLM / agentrouter emit `"tool_calls": null` (and even
/// `"choices": null`) instead of omitting the field. `#[serde(default)]` only
/// covers an *absent* field; an explicit `null` still reaches the typed
/// deserializer and aborts the whole stream with
/// `invalid type: null, expected a sequence`. Mapping `null` to the type's
/// default keeps these providers working.
fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    id: String,
    model: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    role: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    tool_calls: Vec<ResponseToolCall>,
}

#[derive(Debug, Deserialize)]
struct ResponseToolCall {
    id: String,
    function: ResponseToolFunction,
    /// See [`google_thought_signature`].
    #[serde(default)]
    extra_content: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ResponseToolFunction {
    name: String,
    arguments: String,
}

#[derive(Debug, Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
    prompt_tokens_details: Option<PromptTokensDetails>,
}

/// A server may leave out the whole object or its count, or send `null` for
/// either.
#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    cached_tokens: Option<u32>,
}

impl OpenAiUsage {
    /// The counts as zo keeps them: what the server says it read from its
    /// cache apart from the rest of the prompt it is part of. A server that
    /// says nothing about its cache read nothing from it.
    fn counted(&self) -> Usage {
        let cache_read_input_tokens = self
            .prompt_tokens_details
            .as_ref()
            .and_then(|details| details.cached_tokens)
            .unwrap_or(0)
            .min(self.prompt_tokens);
        Usage {
            input_tokens: self.prompt_tokens - cache_read_input_tokens,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens,
            output_tokens: self.completion_tokens,
            output_tokens_details: None,
            cache_creation: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ChatCompletionChunk {
    /// Optional: OpenAI-compatible gateways commonly stamp `id` on the first
    /// chunk only, or omit it entirely.
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    choices: Vec<ChunkChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Debug, Deserialize)]
struct ChunkChoice {
    delta: ChunkDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
    /// Streamed chain-of-thought from OpenAI-compatible reasoners
    /// (DeepSeek-reasoner emits `reasoning_content` ahead of `content`).
    /// Surfaced as a `Thinking` block so the wait shows the model reasoning
    /// instead of a blank gap that then bursts the answer. Absent on
    /// non-reasoning providers (`None` → no behavior change).
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    tool_calls: Vec<DeltaToolCall>,
}

#[derive(Debug, Deserialize)]
struct DeltaToolCall {
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: DeltaFunction,
    /// See [`google_thought_signature`].
    #[serde(default)]
    extra_content: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
struct DeltaFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// OpenAI-style `{"error": {"type", "message", "code"}}` failure envelope.
/// Shared with the ChatGPT subscription backend so both GPT paths surface the
/// human-readable message instead of dumping the raw JSON body.
#[derive(Debug, Deserialize)]
pub(crate) struct ErrorEnvelope {
    pub(crate) error: ErrorBody,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ErrorBody {
    #[serde(rename = "type")]
    pub(crate) error_type: Option<String>,
    pub(crate) message: Option<String>,
    /// Responses-API errors carry `code` (e.g. `rate_limit_exceeded`) where
    /// chat-completions errors carry `type`; fall back to it for display.
    /// Some gateways send the HTTP status here as a number (`"code": 404`).
    #[serde(default, deserialize_with = "deserialize_code")]
    pub(crate) code: Option<String>,
}

/// A `code` given as a string or a number. Any other shape reads as absent
/// rather than failing the envelope, which would drop its message.
fn deserialize_code<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match Option::<Value>::deserialize(deserializer)? {
        Some(Value::String(code)) => Some(code),
        Some(Value::Number(code)) => Some(code.to_string()),
        _ => None,
    })
}

/// Whether `model` is an OpenAI-style reasoning model that takes
/// `reasoning_effort` + `max_completion_tokens` and rejects the legacy
/// `max_tokens`. A catalog fact, not a name rule: the model's row — the
/// shipped o-series and GPT-5 rows, or one a publish added — declares
/// `effort_levels`. A model no row names (gpt-4o, an Ollama or llama.cpp
/// model) keeps the legacy fields, which is the conservative side.
fn is_reasoning_model(model: &str) -> bool {
    super::declared_effort_levels(model).is_some_and(|levels| !levels.is_empty())
}

fn reasoning_effort_for(model: &str, budget_tokens: u32) -> &'static str {
    super::effort_level_for_budget(budget_tokens).gpt_for_model(model)
}

fn request_config_for_base_url(
    mut config: OpenAiCompatConfig,
    base_url: &str,
) -> OpenAiCompatConfig {
    if config.provider_name == "OpenAI" && !is_official_openai_base_url(base_url) {
        // `OPENAI_BASE_URL` can point at any OpenAI-compatible server. Keep the
        // official OpenAI-only prompt-cache extensions off for those custom
        // endpoints unless they are represented by a richer first-class config.
        // Treat them as vision-less by default too: many OpenAI-compatible
        // servers reject `image_url` content parts with a hard 400, and
        // first-class/custom configs are the opt-in path for vision.
        config.prompt_cache_strategy = PromptCacheStrategy::NoRequestControls;
        config.supports_vision = false;
    }
    config
}

fn is_official_openai_base_url(base_url: &str) -> bool {
    let trimmed = base_url.trim_end_matches('/');
    trimmed == DEFAULT_OPENAI_BASE_URL
        || trimmed == format!("{DEFAULT_OPENAI_BASE_URL}/chat/completions")
}

fn is_official_google_base_url(base_url: &str) -> bool {
    let trimmed = base_url.trim_end_matches('/');
    trimmed.strip_suffix("/chat/completions").unwrap_or(trimmed) == DEFAULT_GOOGLE_BASE_URL
}

/// The value Google documents for a tool call its API did not write. It is a
/// last resort there, so a call with a signature of its own never gets it.
const SKIP_THOUGHT_SIGNATURE: &str = "skip_thought_signature_validator";

/// The signature Google puts beside a tool call in this format:
/// `extra_content.google.thought_signature`.
fn google_thought_signature(extra_content: Option<&Value>) -> Option<String> {
    extra_content?
        .pointer("/google/thought_signature")?
        .as_str()
        .filter(|signature| !signature.is_empty())
        .map(str::to_string)
}

/// Put each assistant message's thought signature back on its first tool call,
/// the one of a parallel group that carries it. Google documents a 400 for a
/// step of the current turn whose first call comes back without one, so a call
/// another model made gets [`SKIP_THOUGHT_SIGNATURE`]. Older turns are written
/// the same way: the bytes of a sent message do not change later.
///
/// A session of an older zo can hold the signatures of a parallel group as one
/// JSON list. That is no signature Google wrote, so it counts as none.
fn sign_google_tool_calls(body: &mut Value, messages: &[InputMessage]) {
    // An assistant message has `tool_calls` in the body exactly when it holds a
    // tool use here, and the order is the same (`translate_message`).
    let signatures = messages
        .iter()
        .filter(|message| {
            message.role == "assistant"
                && message
                    .content
                    .iter()
                    .any(|block| matches!(block, InputContentBlock::ToolUse { .. }))
        })
        .map(|message| {
            let stored = message.thought_signature.as_deref();
            stored.filter(|signature| !signature.starts_with('['))
        });
    let first_calls = body["messages"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter_map(|message| message.pointer_mut("/tool_calls/0"));
    for (call, signature) in first_calls.zip(signatures) {
        call["extra_content"] = json!({
            "google": { "thought_signature": signature.unwrap_or(SKIP_THOUGHT_SIGNATURE) }
        });
    }
}

/// The `reasoning_effort` a gateway-served, non-OpenAI model gets when the
/// operator declared `supports_reasoning_effort`: the requested rung, clamped
/// only by what the model's own catalog row declares. OpenAI's pre-`max` enum
/// is OpenAI's — projecting it here turned `/effort max` into `xhigh`, which
/// `DeepSeek` reads as `high` (its documented mapping: `xhigh -> high`,
/// `max -> max`), so the top rung silently ran two rungs low.
fn gateway_effort_wire(level: crate::types::EffortLevel, model: &str) -> &'static str {
    use crate::types::EffortLevel;
    match super::highest_accepted_effort(model, level) {
        EffortLevel::Low => "low",
        EffortLevel::Medium => "medium",
        EffortLevel::High => "high",
        EffortLevel::Xhigh => "xhigh",
        EffortLevel::Max | EffortLevel::Ultra => "max",
    }
}

/// How one request's assistant messages carry reasoning on the Chat wire.
///
/// `reasoning_content` is the field these endpoints send reasoning in. What
/// one of them does with it on the way back was measured on deepseek-flash
/// (2026-11-14, a recorded conversation replayed with one thing changed at a
/// time):
///
/// * a tool step after the last user message **must** carry the field, or the
///   request is refused with 400 — unless the endpoint still holds the
///   reasoning under the call ids it issued, in which case it fills the field
///   in by itself (same prompt tokens, same cache hit, as when it was sent);
/// * every such step must carry it, not the last one only; an empty string
///   counts, and replaces whatever the endpoint held;
/// * once a user message follows, the endpoint fills nothing in: a step sent
///   without the field has lost its reasoning, the prompt is no longer the one
///   the cache stored, and everything after the first reasoning is paid for
///   as new input (3,692 tokens uncached against 179 with the field sent).
///
/// zo sent the field never, so a session held together only while the
/// endpoint's own memory did, and lost both the reasoning and the cache at
/// every user message — and at every message zo itself puts in mid-task (a
/// picture a tool returned, the turn-end gate's question).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReasoningWire {
    /// As `[earlier reasoning]` text in the content, and no field: an endpoint
    /// of zo's own, or one that refused the field.
    Text,
    /// In `reasoning_content`. `every_step`: an assistant message that has no
    /// reasoning carries an empty one, because the endpoint takes no step
    /// without the field — the request speaks the field already (some message
    /// in it has reasoning to send), or the endpoint asked for it.
    Field { every_step: bool },
}

#[cfg(test)]
fn note_reasoning_answer(config: &OpenAiCompatConfig, model: &str, answer: Option<ReasoningAnswer>) {
    endpoint_capabilities::note_reasoning_answer(config.default_base_url, model, answer);
}

/// How `request` carries reasoning to this endpoint ([`ReasoningWire`]).
fn reasoning_wire(request: &MessageRequest, config: &OpenAiCompatConfig, answer: Option<ReasoningAnswer>) -> ReasoningWire {
    if !config.takes_its_reasoning_back() {
        return ReasoningWire::Text;
    }
    match answer {
        Some(ReasoningAnswer::Refused) => ReasoningWire::Text,
        Some(ReasoningAnswer::Demanded) => ReasoningWire::Field { every_step: true },
        None => ReasoningWire::Field {
            every_step: holds_reasoning_to_send_back(request),
        },
    }
}

/// Whether `request` holds reasoning the Chat wire writes into
/// `reasoning_content`: an unsigned block, with something in it, in an
/// assistant message.
fn holds_reasoning_to_send_back(request: &MessageRequest) -> bool {
    request.messages.iter().any(|message| {
        message.role == "assistant"
            && message.content.iter().any(|block| {
                matches!(
                    block,
                    InputContentBlock::Thinking { thinking, signature }
                        if signature.is_empty() && !thinking.trim().is_empty()
                )
            })
    })
}

/// The other way to send a request this endpoint just refused, when the
/// refusal may be about `reasoning_content`: without the field when the
/// refused body carried it, with it when the refusal names the field and the
/// body carried none. `sent_with` is the answer the refused body was built
/// with ([`reasoning_wire`]). An answer kept from before is revisited only
/// when the refusal names the field — any other refusal (a context too long,
/// a bad argument) comes back as it was, after one send, as it did before
/// answers were kept. The same answer again is no other way, and `None`.
fn reasoning_answer_to_try(
    error: &ApiError,
    request: &MessageRequest,
    config: &OpenAiCompatConfig,
    sent_with: Option<ReasoningAnswer>,
) -> Option<ReasoningAnswer> {
    if !config.takes_its_reasoning_back() || !refuses_the_body(error) {
        return None;
    }
    if sent_with.is_some() && !names_the_reasoning_field(error) {
        return None;
    }
    let has_a_step = request.messages.iter().any(|message| message.role == "assistant");
    let carried_the_field = match reasoning_wire(request, config, sent_with) {
        ReasoningWire::Text => false,
        ReasoningWire::Field { every_step } => {
            (every_step && has_a_step) || holds_reasoning_to_send_back(request)
        }
    };
    let other = if carried_the_field {
        ReasoningAnswer::Refused
    } else if names_the_reasoning_field(error) && has_a_step {
        ReasoningAnswer::Demanded
    } else {
        return None;
    };
    (Some(other) != sent_with).then_some(other)
}

/// Whether a refusal's own words name `reasoning_content` — the 400 an
/// endpoint answers a step that came back without its reasoning.
fn names_the_reasoning_field(error: &ApiError) -> bool {
    match error {
        ApiError::Api { message, body, .. } => {
            message.as_deref().is_some_and(|text| text.contains("reasoning_content"))
                || body.contains("reasoning_content")
        }
        _ => false,
    }
}

/// A refusal of what the request said, as opposed to who sent it or how
/// often: 400, and the 422 some servers answer an unknown field with.
fn refuses_the_body(error: &ApiError) -> bool {
    matches!(
        error,
        ApiError::Api { status, .. }
            if *status == reqwest::StatusCode::BAD_REQUEST || *status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
    )
}

#[cfg(test)]
fn build_chat_completion_request(request: &MessageRequest, config: OpenAiCompatConfig) -> Value {
    build_chat_completion_request_with_answer(request, config,
        endpoint_capabilities::reasoning_answer(config.default_base_url, &request.model))
}

fn build_chat_completion_request_with_answer(request: &MessageRequest, mut config: OpenAiCompatConfig, answer: Option<ReasoningAnswer>) -> Value {
    // The person's endpoint may take this model's pictures by declaration or
    // by what its `/models` said; the request is built for that answer.
    if let Some(vision) = super::custom_models::vision_for_config(&config, &request.model) {
        config.supports_vision = vision;
    }
    let mut messages = Vec::new();
    if let Some(blocks) = request.system.as_ref().filter(|v| !v.is_empty()) {
        let text: String = blocks
            .iter()
            .map(|block| match block {
                crate::types::SystemBlock::Text { text, .. } => text.as_str(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            // Correct zo's hardcoded Claude identity for the served model via
            // the shared override (xAI / OpenAI-API-key / custom endpoints all
            // route here). A custom provider yields no maker → neutral wording.
            let content = crate::providers::apply_non_anthropic_identity(
                &text,
                &request.model,
                config.identity_maker(),
            );
            messages.push(json!({
                "role": "system",
                "content": content,
            }));
        }
    }
    // A picture a tool returned cannot ride in its `tool` message (that is text
    // only): it waits until the step's run of `tool` messages has ended and
    // then goes out in a user message of its own — see `ToolPictures`.
    let mut tool_pictures = ToolPictures::for_request(request, &config);
    let reasoning = reasoning_wire(request, &config, answer);
    for message in &request.messages {
        translate_message(
            message,
            config.supports_vision,
            reasoning,
            &mut tool_pictures,
            &mut messages,
        );
    }
    tool_pictures.show(&mut messages);

    let mut payload = json!({
        // The catalog decides the served id. It normally answers "the same id",
        // but a provider whose selection id differs from what it serves (or a
        // model declared only in settings) is handled here rather than in a
        // per-provider special case. This is the provider-API road: a wire the
        // catalog marks as the Antigravity registry's is not read here — a
        // Google API key's own list names a Gemini model as it is selected, and
        // the effort goes out in `reasoning_effort` below.
        "model": crate::providers::wire_model_for_request(&request.model, request.reasoning_request()),
        "messages": messages,
        "stream": request.stream,
    });

    // Thread the extended-thinking budget through to OpenAI-style reasoning
    // models. They reject the legacy `max_tokens` (it must be
    // `max_completion_tokens`) and take an optional `reasoning_effort` —
    // without this the `/effort` budget is silently dropped for those models.
    // Every other model keeps `max_tokens` unchanged.
    //
    // Two separate decisions that used to share one `if`. The token-field
    // rename is an OpenAI-reasoning-family wire fact (those models reject
    // `max_tokens`), while carrying `reasoning_effort` is a capability an
    // operator can declare for a gateway-served reasoning model whose id Zo
    // cannot recognize. Conflating them dropped the effort field entirely for
    // every custom provider — `/effort` and the Smart band silently no-op'd.
    let is_openai_reasoning = is_reasoning_model(&request.model);
    if is_openai_reasoning {
        payload["max_completion_tokens"] = json!(request.max_tokens);
    } else {
        payload["max_tokens"] = json!(request.max_tokens);
    }
    if is_openai_reasoning || config.supports_reasoning_effort {
        // Priority: an explicit provider-neutral effort, else a legacy
        // thinking budget mapped to the model's effort tier.
        match request.reasoning_request() {
            // Same dynamic-band handling as the chatgpt_backend Responses
            // path (`resolve_effort_band` BEFORE `gpt_for_model`) — a sol
            // reached through an API-key/custom OpenAI-compatible provider
            // must not stay statically pinned while the ChatGPT-subscription
            // path goes dynamic (the two-wire-path split-brain risk).
            ReasoningRequest::Effort(level) => {
                let level = match request.effort_band_ceiling {
                    Some(ceiling) => super::resolve_effort_band(
                        level,
                        ceiling,
                        &request.model,
                        super::band_difficulty_for_request(request),
                    ),
                    None => level,
                };
                payload["reasoning_effort"] = json!(
                    if is_openai_reasoning || super::is_openai_model(&request.model) {
                        level.gpt_for_model(&request.model)
                    } else {
                        gateway_effort_wire(level, &request.model)
                    }
                );
            }
            ReasoningRequest::BudgetTokens(budget) => {
                payload["reasoning_effort"] = json!(reasoning_effort_for(&request.model, budget));
            }
            ReasoningRequest::Auto => {}
        }
    }

    if request.stream && should_request_stream_usage(config) {
        payload["stream_options"] = json!({ "include_usage": true });
    }

    apply_prompt_cache_controls(&mut payload, request, config);

    if let Some(tools) = &request.tools {
        payload["tools"] =
            Value::Array(tools.iter().map(openai_tool_definition).collect::<Vec<_>>());
    }
    if let Some(tool_choice) = &request.tool_choice {
        payload["tool_choice"] = openai_tool_choice(tool_choice);
    }

    payload
}

fn apply_prompt_cache_controls(
    payload: &mut Value,
    request: &MessageRequest,
    config: OpenAiCompatConfig,
) {
    if !config.prompt_cache_strategy.sends_openai_prompt_cache_key() {
        return;
    }
    let key = prompt_cache_key(&request.model, request, "");
    payload["prompt_cache_key"] = json!(key);
    if let Some(retention) = config
        .prompt_cache_strategy
        .prompt_cache_retention(&request.model)
    {
        payload["prompt_cache_retention"] = json!(retention);
    }
}

/// Label of the user message that carries the pictures tool results returned
/// (see [`ToolPictures`]) — the same bracketed form as the other lines zo, not
/// the person, writes into a turn.
const TOOL_PICTURES_LABEL: &str = "[zo:tool-images]";

/// The pictures the tool results of one step returned, on their way to a model
/// that reads pictures.
///
/// A Chat `tool` message is text, so a picture in a tool result reached the
/// model as the seventeen characters `[image image/png]` — on every endpoint,
/// the ones that take `image_url` parts included. The tool had answered that
/// the picture was staged, so the model waited for it, tried another tool, and
/// went on to rebuild the picture from its bytes (a chess board read back with
/// PIL: 30 requests where a harness that shows the picture needs 16).
///
/// The one place this wire takes a picture is a user message, and the `tool`
/// messages answering one assistant message have to stand together right
/// behind it. So the pictures wait until that run has ended — at the next
/// message that is not a `tool` message, or at the end of the history — and go
/// out as one user message: a line saying whose they are, then the pictures in
/// the order of their results. The `tool` messages keep their text, the
/// placeholder included, so the model can tell which result each came with.
///
/// Off — nothing collected, the request byte for byte what it was — for an
/// endpoint that takes no `image_url`, for a model whose catalog row says it
/// reads no pictures, and for zo's own endpoints (xAI, OpenAI, Google). There
/// `supports_vision` is said of the endpoint, not of each model behind it — no
/// catalog row describes an xAI model — and a picture a tool returns is nobody's
/// choice the way a pasted one is: a model that reads none would refuse the
/// request and end the turn. On an endpoint the person declared, the setting
/// is their word for the models they put behind it.
///
/// How many pictures a request carries is decided before this, where the
/// history is lowered (`runtime::picture_budget`): a picture that was left out
/// there arrives here as text and is not collected.
struct ToolPictures<'a> {
    carried: bool,
    waiting: Vec<&'a ImageSource>,
}

impl<'a> ToolPictures<'a> {
    fn for_request(request: &MessageRequest, config: &OpenAiCompatConfig) -> Self {
        Self {
            carried: config.supports_vision
                && config.is_declared_by_the_person()
                && super::model_supports_vision(&request.model),
            waiting: Vec::new(),
        }
    }

    /// The pictures of one tool result, once its `tool` message is written.
    fn collect(&mut self, content: &'a [ToolResultContentBlock]) {
        if !self.carried {
            return;
        }
        self.waiting.extend(content.iter().filter_map(|block| match block {
            ToolResultContentBlock::Image { source } => Some(source),
            ToolResultContentBlock::Text { .. } | ToolResultContentBlock::Json { .. } => None,
        }));
    }

    /// Write the waiting pictures ahead of whatever follows the run of `tool`
    /// messages. Nothing waiting, nothing written.
    fn show(&mut self, messages: &mut Vec<Value>) {
        let note = match self.waiting.len() {
            0 => return,
            1 => format!("{TOOL_PICTURES_LABEL} The image returned by the tool call above."),
            count => format!(
                "{TOOL_PICTURES_LABEL} The {count} images returned by the tool calls above, in the order of their results."
            ),
        };
        let mut content = vec![json!({ "type": "text", "text": note })];
        content.extend(self.waiting.drain(..).map(openai_image_content));
        messages.push(json!({
            "role": "user",
            "content": content,
        }));
    }
}

/// Lower one message onto the end of `translated`. A message that is not a
/// `tool` message first lets the pictures waiting in `tool_pictures` out.
///
/// `reasoning`: how this request's assistant messages carry their reasoning
/// ([`ReasoningWire`]).
fn translate_message<'a>(
    message: &'a InputMessage,
    supports_vision: bool,
    reasoning: ReasoningWire,
    tool_pictures: &mut ToolPictures<'a>,
    translated: &mut Vec<Value>,
) {
    if message.role == "assistant" {
        let mut text = String::new();
        let mut tool_calls = Vec::new();
        let mut reasoning_content = String::new();
        for block in &message.content {
            match block {
                InputContentBlock::Text { text: value, .. } => {
                    super::push_assistant_text(&mut text, value);
                }
                InputContentBlock::ToolUse { .. } => {
                    let Some(ToolLedgerView::ToolUse { id, name, input }) =
                        ToolLedgerView::from_input_block(block)
                    else {
                        unreachable!("tool use block must project to tool use ledger view");
                    };
                    tool_calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": input.to_string(),
                        }
                    }));
                }
                // The model's own reasoning from an earlier step of this
                // conversation: an unsigned block (the lowering hands this wire
                // no other kind — `runtime::convert_messages`). Where the
                // endpoint takes the field it arrived in, it goes back there,
                // whole — and only there. Written into the content as well
                // (`[earlier reasoning]` text, as it was until 2026-11-14) it
                // is a second copy of what the field already holds, in the
                // model's own voice: deepseek-flash took up the shape and
                // wrote its reasoning out again in 44 of 55 replies of one
                // task, paid for as output and again as input. An endpoint
                // that does not take the field is still handed the text.
                InputContentBlock::Thinking { thinking, signature } if signature.is_empty() => {
                    if matches!(reasoning, ReasoningWire::Field { .. }) {
                        if !thinking.trim().is_empty() {
                            if !reasoning_content.is_empty() {
                                reasoning_content.push_str("\n\n");
                            }
                            reasoning_content.push_str(thinking);
                        }
                    } else if let Some(passport) = super::reasoning_passport(thinking) {
                        super::push_assistant_text(&mut text, &passport);
                    }
                }
                // A signed (Anthropic) or sealed reasoning block is
                // provider-opaque and never lowered into an OpenAI-compatible
                // request.
                InputContentBlock::ToolResult { .. }
                | InputContentBlock::Image { .. }
                | InputContentBlock::Document { .. }
                | InputContentBlock::Thinking { .. }
                | InputContentBlock::RedactedThinking { .. } => {}
            }
        }
        // An assistant message that lowers to nothing is not on the wire, so it
        // ends no run of `tool` messages either. Reasoning in the field alone
        // does not make one: it rides with the answer or the calls it led to.
        if !text.is_empty() || !tool_calls.is_empty() {
            let mut message = json!({
                "role": "assistant",
                "content": (!text.is_empty()).then_some(text),
            });
            if !reasoning_content.is_empty() || reasoning == (ReasoningWire::Field { every_step: true }) {
                message["reasoning_content"] = Value::String(reasoning_content);
            }
            // OpenAI-compatible servers (e.g. DeepSeek) reject an empty
            // `tool_calls` array; the field must be omitted when there are no
            // tool calls rather than serialized as `[]`.
            if !tool_calls.is_empty() {
                message["tool_calls"] = Value::Array(tool_calls);
            }
            tool_pictures.show(translated);
            translated.push(message);
        }
    } else {
        let mut pending_user_blocks = Vec::new();
        for block in &message.content {
            match block {
                InputContentBlock::Text { .. } | InputContentBlock::Image { .. } => {
                    pending_user_blocks.push(block);
                }
                InputContentBlock::ToolResult { .. } => {
                    let Some(ToolLedgerView::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    }) = ToolLedgerView::from_input_block(block)
                    else {
                        unreachable!("tool result block must project to tool result ledger view");
                    };
                    flush_openai_user_message(translated, &mut pending_user_blocks, supports_vision, tool_pictures);
                    translated.push(json!({
                        "role": "tool",
                        "tool_call_id": tool_use_id,
                        "content": super::flatten_tool_result_content(content),
                    }));
                    tool_pictures.collect(content);
                }
                InputContentBlock::ToolUse { .. }
                | InputContentBlock::Document { .. }
                | InputContentBlock::Thinking { .. }
                | InputContentBlock::RedactedThinking { .. } => {}
            }
        }
        flush_openai_user_message(translated, &mut pending_user_blocks, supports_vision, tool_pictures);
    }
}

fn flush_openai_user_message(
    messages: &mut Vec<Value>,
    blocks: &mut Vec<&InputContentBlock>,
    supports_vision: bool,
    tool_pictures: &mut ToolPictures<'_>,
) {
    if blocks.is_empty() {
        return;
    }
    // A user message is about to be written: the run of `tool` messages before
    // it is over, and the pictures of that run go first.
    tool_pictures.show(messages);

    let has_image = supports_vision
        && blocks
            .iter()
            .any(|block| matches!(block, InputContentBlock::Image { .. }));

    if has_image {
        let content = blocks
            .iter()
            .filter_map(|block| match block {
                InputContentBlock::Text { text, .. } => Some(json!({
                    "type": "text",
                    "text": text,
                })),
                InputContentBlock::Image { source, .. } => Some(openai_image_content(source)),
                InputContentBlock::Document { .. }
                | InputContentBlock::ToolUse { .. }
                | InputContentBlock::ToolResult { .. }
                | InputContentBlock::Thinking { .. }
                | InputContentBlock::RedactedThinking { .. } => None,
            })
            .collect::<Vec<_>>();
        if !content.is_empty() {
            messages.push(json!({
                "role": "user",
                "content": content,
            }));
        }
    } else {
        // Either the provider is text-only, or it is vision-less and images were
        // present. Emit each text block as its own user message (unchanged), and
        // degrade any image to a text placeholder so the model still learns an
        // image was supplied instead of the server hard-400ing on `image_url`.
        for block in blocks.iter() {
            match block {
                InputContentBlock::Text { text, .. } => {
                    messages.push(json!({
                        "role": "user",
                        "content": text,
                    }));
                }
                InputContentBlock::Image { source, .. } => {
                    messages.push(json!({
                        "role": "user",
                        "content": image_placeholder_text(source),
                    }));
                }
                InputContentBlock::Document { .. }
                | InputContentBlock::ToolUse { .. }
                | InputContentBlock::ToolResult { .. }
                | InputContentBlock::Thinking { .. }
                | InputContentBlock::RedactedThinking { .. } => {}
            }
        }
    }

    blocks.clear();
}

/// Text stand-in for an image sent to a vision-less OpenAI-compatible endpoint.
/// Delegates to the shared [`crate::providers::image_omitted_placeholder`].
fn image_placeholder_text(source: &ImageSource) -> String {
    super::image_omitted_placeholder(&source.media_type)
}

fn openai_image_content(source: &ImageSource) -> Value {
    json!({
        "type": "image_url",
        "image_url": {
            "url": super::image_data_url(source),
        },
    })
}

fn openai_tool_definition(tool: &ToolDefinition) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.input_schema,
        }
    })
}

fn openai_tool_choice(tool_choice: &ToolChoice) -> Value {
    match tool_choice {
        ToolChoice::Auto => Value::String("auto".to_string()),
        ToolChoice::Any => Value::String("required".to_string()),
        ToolChoice::None => Value::String("none".to_string()),
        ToolChoice::Tool { name } => json!({
            "type": "function",
            "function": { "name": name },
        }),
    }
}

fn should_request_stream_usage(config: OpenAiCompatConfig) -> bool {
    config.request_stream_usage
}

fn normalize_response(
    model: &str,
    response: ChatCompletionResponse,
) -> Result<MessageResponse, ApiError> {
    let choice = response
        .choices
        .into_iter()
        .next()
        .ok_or(ApiError::InvalidSseFrame(
            "chat completion response missing choices",
        ))?;
    let mut content = Vec::new();
    if let Some(text) = choice.message.content.filter(|value| !value.is_empty()) {
        content.push(OutputContentBlock::Text { text });
    }
    let thought_signature = choice
        .message
        .tool_calls
        .first()
        .and_then(|call| google_thought_signature(call.extra_content.as_ref()));
    for tool_call in choice.message.tool_calls {
        content.push(OutputContentBlock::ToolUse {
            id: tool_call.id,
            name: tool_call.function.name,
            input: parse_tool_arguments(&tool_call.function.arguments),
        });
    }

    Ok(MessageResponse {
        id: response.id,
        kind: "message".to_string(),
        role: choice.message.role,
        content,
        model: response.model.if_empty_then(model.to_string()),
        stop_reason: choice
            .finish_reason
            .map(|value| normalize_finish_reason(&value)),
        stop_sequence: None,
        stop_details: None,
        usage: response.usage.as_ref().map(OpenAiUsage::counted).unwrap_or_default(),
        request_id: None,
        thought_signature,
        reasoning_replay: None,
        context_management: None,
    })
}

fn parse_tool_arguments(arguments: &str) -> Value {
    core_types::tool_input::parse_tool_arguments(arguments).unwrap_or_else(|_| json!({ "raw": arguments }))
}

fn next_sse_frame(buffer: &mut Vec<u8>, scanned: &mut usize) -> Option<String> {
    // Keep a small overlap so separators split across the previous resume point
    // are still found. The longest supported separator is "\r\n\r\n".
    let start = (*scanned).saturating_sub(3);
    let separator = buffer[start..]
        .windows(2)
        .position(|window| window == b"\n\n")
        .map(|position| (start + position, 2))
        .or_else(|| {
            buffer[start..]
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|position| (start + position, 4))
        });

    let Some((position, separator_len)) = separator else {
        *scanned = buffer.len().saturating_sub(3);
        return None;
    };

    let frame = String::from_utf8_lossy(&buffer[..position]).into_owned();
    buffer.drain(..position + separator_len);
    *scanned = 0;
    Some(frame)
}

fn parse_sse_frame(frame: &str) -> Result<Option<ChatCompletionChunk>, ApiError> {
    let trimmed = frame.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let mut payload = String::new();
    for line in trimmed.lines() {
        if line.starts_with(':') {
            continue;
        }
        if let Some(data) = line.strip_prefix("data:") {
            if !payload.is_empty() {
                payload.push('\n');
            }
            payload.push_str(data.trim_start());
        }
    }
    if payload.is_empty() {
        return Ok(None);
    }
    if payload == "[DONE]" {
        return Ok(None);
    }
    if let Some(error) = parse_stream_error_frame(&payload) {
        return Err(error);
    }
    serde_json::from_str(&payload)
        .map(Some)
        .map_err(ApiError::from)
}

/// A mid-stream `{"error": {...}}` frame, which OpenAI-compatible gateways send
/// in place of a chunk when the turn fails after the response headers are
/// already out. Every chunk field is optional, so without this the envelope
/// would deserialize as an empty chunk and the failure would be dropped.
///
/// The substring prefilter keeps ordinary chunks off the second `Value` parse;
/// a text delta that merely contains the word is rejected by the shape check.
fn parse_stream_error_frame(payload: &str) -> Option<ApiError> {
    if !payload.contains("\"error\"") {
        return None;
    }
    let value = serde_json::from_str::<Value>(payload).ok()?;
    value.get("error")?;
    let envelope = serde_json::from_value::<ErrorEnvelope>(value).ok()?;
    let error_type = envelope.error.error_type.or(envelope.error.code);
    let retryable = [error_type.as_deref(), envelope.error.message.as_deref()]
        .into_iter()
        .flatten()
        .any(|part| core_types::retry_signal::is_capacity_text(&part.to_ascii_lowercase()));
    Some(ApiError::StreamApi {
        error_type,
        message: envelope.error.message,
        body: payload.to_string(),
        retryable,
    })
}

#[must_use]
pub fn has_api_key(key: &str) -> bool {
    read_api_key(key).ok().flatten().is_some()
}

/// An API key named `key`: the environment ladder first, then zo's saved
/// key — the one order every OpenAI-compatible client and the credentials
/// that stand beside one (the Grok CLI's, for xAI) read it in.
pub(crate) fn read_api_key(key: &str) -> Result<Option<String>, ApiError> {
    Ok(read_env_non_empty(key)?.or_else(|| read_saved_api_key_non_empty(key)))
}

fn read_saved_api_key_non_empty(key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    crate::oauth_store::load_openai_compat_api_key(key)
        .ok()
        .flatten()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Whether a *custom* base URL is configured for `config` (its `base_url_env`
/// is set to a non-empty value). A custom endpoint on this machine or a private
/// network (`base_url_is_local`) is a self-hosted / proxy target that may
/// legitimately need no API key; one on a public host, like the official cloud
/// endpoint reached via the default base URL, needs one.
#[must_use]
pub fn has_custom_base_url(config: OpenAiCompatConfig) -> bool {
    read_env_non_empty(config.base_url_env)
        .ok()
        .flatten()
        .is_some()
}

/// Whether `base_url` is on this machine or a private network — the only hosts
/// a request may go to without a key. A public host is a cloud service, which
/// answers a key-less request with a 401 (t-67811).
pub(crate) fn base_url_is_local(base_url: &str) -> bool {
    judgment_provider::connections::router_base_is_local(base_url)
}

#[must_use]
pub fn read_base_url(config: OpenAiCompatConfig) -> String {
    std::env::var(config.base_url_env).unwrap_or_else(|_| config.default_base_url.to_string())
}

#[derive(Debug, Clone, Deserialize)]
struct ModelsListResponse {
    #[serde(default)]
    data: Vec<ModelListEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ModelListEntry {
    pub(super) id: String,
    #[serde(flatten)]
    pub(super) attributes: serde_json::Map<String, Value>,
}

/// List the model ids an OpenAI-compatible server advertises at
/// `GET {base_url}/models`, and remember what it says of each model.
///
/// # Errors
/// The request failed, or the server refused it.
pub async fn discover_models_with_bearer(
    base_url: &str,
    bearer: &str,
) -> Result<Vec<String>, ApiError> {
    let endpoint = format!("{}/models", base_url.trim_end_matches('/'));
    let response = super::shared_http_client()
        .get(&endpoint)
        .bearer_auth(bearer.trim())
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    let response = expect_success(response).await?;
    let body = response.json::<ModelsListResponse>().await?;
    super::custom_models::remember(base_url, &body.data);
    Ok(body.data.into_iter().map(|entry| entry.id).collect())
}

fn chat_completions_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    }
}

fn request_id_from_headers(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get(REQUEST_ID_HEADER)
        .or_else(|| headers.get(ALT_REQUEST_ID_HEADER))
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}

async fn expect_success(response: reqwest::Response) -> Result<reqwest::Response, ApiError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    let retry_after = super::retry_headers::retry_after(response.headers(), SystemTime::now());

    let body = response.text().await.unwrap_or_default();
    let parsed_error = serde_json::from_str::<ErrorEnvelope>(&body).ok();
    let retryable = is_retryable_status(status);

    Err(ApiError::Api {
        status,
        error_type: parsed_error
            .as_ref()
            .and_then(|error| error.error.error_type.clone()),
        message: parsed_error
            .as_ref()
            .and_then(|error| error.error.message.clone()),
        body,
        retryable,
        retry_after,
    })
}

const fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    // Match the Anthropic/OpenAI SDK `shouldRetry`: 408/409/429 plus every
    // server error (>= 500), so a 529 `overloaded_error` (and other 5xx the old
    // fixed whitelist omitted) is retried transparently instead of surfacing.
    let code = status.as_u16();
    matches!(code, 408 | 409 | 429) || code >= 500
}

fn normalize_finish_reason(value: &str) -> String {
    match value {
        "stop" => "end_turn",
        "tool_calls" => "tool_use",
        other => other,
    }
    .to_string()
}

trait StringExt {
    fn if_empty_then(self, fallback: String) -> String;
}

impl StringExt for String {
    fn if_empty_then(self, fallback: String) -> String {
        if self.is_empty() { fallback } else { self }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod person_turn_tests;
#[cfg(test)]
mod responses_tests;
