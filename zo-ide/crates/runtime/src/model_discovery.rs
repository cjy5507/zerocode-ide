//! Model discovery — what the connected providers say they serve today.
//!
//! The shipped catalog (`api`'s `model_context_windows.json`) is a photograph
//! of the lineup on the day this binary was built. Providers ship models
//! between builds, and every OAuth login can say what it may use today: the
//! ChatGPT backend lists the models a Codex login serves (the request Codex
//! makes to fill `models_cache.json`), Anthropic and Google answer a
//! `models` request, the Antigravity registry lists its tiers. This module
//! asks them, keeps one cache under the zo home, and turns the difference
//! into an override in the shipped catalog's own shape — new ids as identity
//! rows, and each family alias (`fable`, `opus`, `sol`, `gemini-flash`, …)
//! re-pointed at the newest release of its family — so nothing downstream
//! learns a second vocabulary.
//!
//! Three rules from t-3054 ("astra 모델이 갑자기 안 보임"), whose numbers sit
//! in the connection table below:
//!
//! - **Refresh on connect.** A session start and an opened `/model` picker
//!   ask again every source whose last answer is older than
//!   [`LIVE_TTL_SECS`], failed, or never came ([`due_sources`]). The OpenAI
//!   column is fetched live for the selected account and written back into
//!   that account's `models_cache.json` in Codex's own format — one file that
//!   Codex, the window's account sync and zo all read; when the live call
//!   fails, the freshest cache this machine has answers instead
//!   ([`freshest_codex_cache`]), and the report line says which and how old.
//!   The live request names the newest Codex version this machine holds — the
//!   selected cache's, any other Codex home's, the installed `codex`'s own —
//!   and never less than [`CODEX_CLIENT_VERSION_DEFAULT`]: the backend lists a
//!   new model only to a client that names the version it came with, and the
//!   selected cache repeats the version it was last answered under (t-17403).
//! - **A failed source keeps its rows** ([`carry_forward`]) — never an empty
//!   family for one transport error.
//! - **A selected model never vanishes** ([`keep_selected`]): a row the
//!   source stops listing while a session has it selected stays, stamped
//!   `unlisted_since`, for the picker to show dimmed with the reason, and is
//!   dropped only after [`UNLISTED_GRACE_SECS`] of never coming back.
//!
//! Precedence stays what the catalog bridge already defines: an operator
//! export first, then settings, then what was discovered, then the shipped
//! rows. Discovery never edits a row the shipped catalog carries; it only adds
//! ids the binary predates and moves aliases forward — except under a Google
//! (Antigravity) login, whose registry is the list a Gemini pick is made from
//! (t-71998: "agy에 없는 3.1 pro 모델 프리뷰 같은 하드코딩 모델이 선택되는 것
//! 같아"). There every release the registry serves is a row, a shipped one
//! included, sent under the registry's own tier ids; the Gemini aliases land
//! on its releases; a shipped id it serves under another name keeps going to
//! that release; and one it serves under no name, and the Google key's list
//! does not name, left the login ([`antigravity_reach_in`]). The shipped rows
//! still say what the registry does not — a window, a name — and a pick goes
//! where it went before: the login first, the key only for what only the
//! key's list names. `modelUpdatePolicy` in settings decides how far: `auto`
//! (default) publishes both, `notify` adds the ids but leaves aliases where
//! they are and reports what it would have moved, `pinned` publishes nothing
//! at all.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

// ---------------------------------------------------------------------------
// The connection table — every number of the "refresh on connect" rule.
// ---------------------------------------------------------------------------

/// How long one source's answer is trusted before a session start or an
/// opened `/model` picker asks it again (t-3054). Every live source shares
/// it: the ChatGPT backend, the Anthropic model list, the Antigravity
/// registry and the Google key list.
pub const LIVE_TTL_SECS: u64 = 60 * 60;
/// How long a selected row its source stopped listing stays — dimmed, with
/// the time it went unlisted — before it is dropped for never coming back.
pub const UNLISTED_GRACE_SECS: u64 = 7 * 24 * 60 * 60;
/// The floor of the Codex client version the live ChatGPT request names
/// (t-17403). The backend gates its list on the version a request names — a
/// model that came with Codex 0.159.0 is not listed to a client naming
/// 0.157.1 — so the request names the newest of what this machine's Codex
/// caches and installed `codex` say, and never less than this. It is what a
/// machine with no Codex cache and no `codex` asks at; raise it when a Codex
/// release brings models the catalog should not wait for a Codex cache to
/// learn.
pub const CODEX_CLIENT_VERSION_DEFAULT: &str = "0.159.2";
/// The program the installed Codex is asked through, and the word its own
/// `--version` line names it by (`codex-cli 0.159.2`) — one name for both, so
/// a banner that names some other program is not taken for its version.
const CODEX_PROGRAM: &str = "codex";
/// How long `codex --version` may take before it is taken to say nothing.
const CODEX_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// How much of what `codex --version` printed is read.
const CODEX_PROBE_OUTPUT_LIMIT: u64 = 4096;
/// Where the ChatGPT backend lists the models a Codex login may use — the
/// very request Codex makes to fill `models_cache.json`. It is Codex's
/// `/backend-api/codex/models`, not the plain `/backend-api/models`: that one
/// is the ChatGPT web picker (twenty rows such as `gpt-5-6-instant` and the
/// `-wm` variants, no `visibility`), and written back as Codex's cache it
/// blanked every OpenAI row the window lists (measured 2026-09-08).
pub const CHATGPT_MODELS_URL: &str = "https://chatgpt.com/backend-api/codex/models";
/// Codex's cache file inside a Codex home.
pub const CODEX_MODELS_CACHE_FILE: &str = "models_cache.json";
/// How many selected models the process remembers for the keep-selected rule.
const SELECTED_MEMORY: usize = 8;

/// Settings key holding the update policy (`auto` | `notify` | `pinned`).
pub const SETTINGS_POLICY_KEY: &str = "modelUpdatePolicy";
/// Settings key holding the refresh interval in hours (default one — the
/// connection table's [`LIVE_TTL_SECS`]).
pub const SETTINGS_TTL_KEY: &str = "modelDiscoveryTtlHours";
/// How long a source's answer is trusted when settings say nothing.
pub const DEFAULT_TTL_SECS: u64 = LIVE_TTL_SECS;
/// Settings key holding the session's model — the persisted selection the
/// keep-selected rule protects beside what the running session chose.
const SETTINGS_MODEL_KEY: &str = "model";
const CACHE_DIR: &str = "model-catalog";
const CACHE_FILE: &str = "discovered.json";
pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(6);
const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const ANTHROPIC_OAUTH_BETA: &str = "oauth-2025-04-20";
const GOOGLE_MODELS_URL: &str = "https://generativelanguage.googleapis.com/v1beta/models?pageSize=200";

/// The source keys, one per column of the report.
pub const OPENAI_SOURCE: &str = "chatgpt-backend";
/// What the OpenAI rows were called before the live source existed — a
/// previous cache still spells its rows this way and must carry forward.
const LEGACY_OPENAI_SOURCE: &str = "codex-cache";
pub const ANTHROPIC_SOURCE: &str = "anthropic-api";
pub const GOOGLE_API_SOURCE: &str = "google-api";
pub const ANTIGRAVITY_SOURCE: &str = "antigravity-registry";
pub const XAI_SOURCE: &str = "xai-api";
pub const KIMI_CODE_SOURCE: &str = "kimi-code";

/// One source of model lists: whose rows it answers, what its credential is
/// called, where it asks, and what it says when it cannot ask. Every source
/// is one row of [`SOURCES`] and nowhere else — the report order, the
/// connection rule, the fetchers and the words a report carries all read the
/// row, so a source cannot say "skipped" in one place and fail in another.
#[derive(Debug)]
pub struct Source {
    /// The catalog provider key of the rows it answers.
    pub provider: &'static str,
    /// The report's source key.
    pub key: &'static str,
    /// The credential as a failure names it: `<credential> credential present
    /// but not usable: <why>`.
    pub credential: &'static str,
    /// What a skip says when nothing is configured: `skipped: <absent>`.
    pub absent: &'static str,
    /// Where the source lists its models — the same function its fetcher
    /// asks, so the table and the request cannot name two endpoints.
    pub models_url: fn() -> String,
    /// Whether this process holds a credential for the source — configured,
    /// not necessarily usable. Offline and cheap (an environment variable, a
    /// file, a keychain item's existence), never a refresh: the connection
    /// rule asks it of a skip another process may have written (t-6248).
    pub configured: fn() -> bool,
    /// Ask the source, blocking.
    pub ask: fn() -> SourceAnswer,
    /// The answer is every model the login may use — so a shipped row of the
    /// provider it does not name was withdrawn ([`Withdrawn`]). A key list
    /// beside an OAuth route is not. The Antigravity registry is (t-71998):
    /// a shipped Gemini id it serves under no name, whose wire it does not
    /// serve either and the key list does not name, left the Google login
    /// ([`antigravity_reach_in`]).
    pub lists_every_model: bool,
    /// Refusals the endpoint spells for itself: a marker its body carries,
    /// and the words a report says instead of the raw body — xAI's
    /// `spending-limit` is an account without credits, not a bad key.
    pub refusals: &'static [(&'static str, &'static str)],
    /// The credential store this process reads the source's login from —
    /// [`SourceReport::credential_store`]. Offline and cheap, never a secret.
    pub store: fn() -> String,
}

impl Source {
    /// The report's words for a credential this source could not use:
    /// nothing configured is a skip, something configured that did not work
    /// is a failure — whose rows [`carry_forward`] keeps and whose report
    /// the next connection asks again (t-6248).
    #[must_use]
    pub fn miss(&self, miss: api::CredentialMiss) -> (String, Fault) {
        let fault = match miss {
            api::CredentialMiss::Absent => Fault::skipped(format!("skipped: {}", self.absent)),
            api::CredentialMiss::Unusable(why) => Fault::new(
                FailureKind::CredentialUnusable,
                format!("{} credential present but not usable: {why}", self.credential),
            ),
        };
        (self.key.to_string(), fault)
    }

    /// The report's words for an answer that is not a success: the row's own
    /// sentence when the body carries a marker it knows, else the status
    /// and the head of the body.
    #[must_use]
    pub fn refused(&self, status: &str, body: &str) -> String {
        self.refusals
            .iter()
            .find(|(marker, _)| body.contains(marker))
            .map_or_else(
                || format!("HTTP {status}: {}", body.chars().take(160).collect::<String>()),
                |(_, words)| format!("HTTP {status}: {words}"),
            )
    }
}

/// Every source, in report order.
pub const SOURCES: [Source; 6] = [
    Source {
        provider: "openai",
        key: OPENAI_SOURCE,
        credential: "ChatGPT",
        absent: "no ChatGPT login",
        models_url: chatgpt_models_url,
        configured: api::openai_login_configured,
        ask: openai_models,
        lists_every_model: true,
        refusals: &[],
        store: api::managed_account::codex_store_label,
    },
    Source {
        provider: "anthropic",
        key: ANTHROPIC_SOURCE,
        credential: "claude",
        absent: "no Anthropic credential",
        models_url: anthropic_models_url,
        configured: api::claude_credential_configured,
        ask: anthropic_models,
        lists_every_model: true,
        refusals: &[],
        store: api::claude_code_store_label,
    },
    Source {
        provider: "google",
        key: GOOGLE_API_SOURCE,
        credential: "Google API key",
        absent: "no Google API key (OAuth registries serve tiered ids)",
        models_url: google_models_url,
        configured: google_api_key_configured,
        ask: google_models,
        lists_every_model: false,
        refusals: &[],
        store: String::new,
    },
    Source {
        provider: "google",
        key: ANTIGRAVITY_SOURCE,
        credential: "Google (Antigravity)",
        absent: "no Google (Antigravity) login",
        models_url: api::Antigravity::model_source,
        configured: api::Antigravity::configured,
        ask: antigravity_models,
        lists_every_model: true,
        refusals: &[],
        store: String::new,
    },
    Source {
        provider: "xai",
        key: XAI_SOURCE,
        credential: "xAI",
        absent: "no xAI key or Grok CLI login",
        models_url: xai_models_url,
        configured: api::xai_credential_configured,
        ask: xai_models,
        lists_every_model: true,
        refusals: &[(
            "spending-limit",
            "no subscription or credits on this xAI account — add credits or a Grok subscription (the login itself was accepted)",
        )],
        store: api::grok_store_label,
    },
    Source {
        provider: "kimi",
        key: KIMI_CODE_SOURCE,
        credential: "Kimi Code",
        absent: "no Kimi Code login",
        models_url: api::kimi_code_models_url,
        configured: api::kimi_code_login_configured,
        ask: kimi_code_models,
        lists_every_model: true,
        refusals: &[],
        store: api::kimi_code_store_label,
    },
];

/// The row of [`SOURCES`] keyed `key`.
#[must_use]
pub fn source(key: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|source| source.key == key)
}

/// The row a fetcher belongs to. Every fetcher is named by its own row, so a
/// missing one is a table that lost a row, not a runtime condition.
fn row(key: &str) -> &'static Source {
    source(key).unwrap_or_else(|| unreachable!("{key} is a row of SOURCES"))
}
/// The report's word for rows that came from the provider just now.
pub const ORIGIN_LIVE: &str = "live";
/// The report's word for rows a failed refresh kept from the previous one.
pub const ORIGIN_PREVIOUS: &str = "previous";

/// How far discovery may move the live catalog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdatePolicy {
    /// New ids become selectable AND family aliases follow the newest release.
    #[default]
    Auto,
    /// New ids become selectable; aliases stay, and the moves are reported.
    Notify,
    /// Nothing discovered reaches the live catalog.
    Pinned,
}

impl UpdatePolicy {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" | "follow" => Some(Self::Auto),
            "notify" => Some(Self::Notify),
            "pinned" | "pin" | "off" => Some(Self::Pinned),
            _ => None,
        }
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Notify => "notify",
            Self::Pinned => "pinned",
        }
    }

    /// The policy the user's settings declare, `Auto` when they say nothing.
    #[must_use]
    pub fn load() -> Self {
        Self::load_from(&crate::default_config_home().join("settings.json"))
    }

    #[must_use]
    pub fn load_from(path: &Path) -> Self {
        settings_object(path)
            .get(SETTINGS_POLICY_KEY)
            .and_then(Value::as_str)
            .and_then(Self::parse)
            .unwrap_or_default()
    }
}

/// The refresh interval the settings declare, in seconds.
#[must_use]
pub fn ttl_secs() -> u64 {
    ttl_secs_from(&crate::default_config_home().join("settings.json"))
}

#[must_use]
pub fn ttl_secs_from(path: &Path) -> u64 {
    settings_object(path)
        .get(SETTINGS_TTL_KEY)
        .and_then(Value::as_f64)
        .filter(|hours| hours.is_finite() && *hours >= 0.0)
        .map_or(DEFAULT_TTL_SECS, |hours| {
            // Non-negative and finite by the filter, and capped at a year, so
            // the cast can neither truncate nor lose a sign.
            let secs = (hours * 3600.0).min(365.0 * 86_400.0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let secs = secs as u64;
            secs
        })
}

fn settings_object(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

/// One model a provider says it serves.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModel {
    /// Catalog provider key: `anthropic` | `openai` | `google`.
    pub provider: String,
    pub id: String,
    pub display_name: String,
    /// `frontier` | `balanced` | `fast` when the source states a lineup position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// Every reasoning-effort level the source declares (`low`…`ultra`), in the
    /// catalog's spelling. Empty when the source says nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_levels: Vec<String>,
    /// Priority-serving tiers the source declares (Codex `additional_speed_tiers`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speed_tiers: Vec<String>,
    /// The catalog capabilities the source states the model has, beside the ones
    /// its relative lends it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// Release date as a `YYYYMMDD` ordinal, `0` when the source has none.
    #[serde(default)]
    pub released: u64,
    /// The provider's own ordering (lower first) — Codex `priority`, list position.
    #[serde(default)]
    pub prominence: u32,
    /// Where the row came from (`codex-cache`, `anthropic-api`, `google-api`).
    #[serde(default)]
    pub source: String,
    /// The row is reachable only over an API key (a discovered Gemini id is
    /// not in the Antigravity OAuth registry, which serves tiered ids).
    #[serde(default)]
    pub api_key_only: bool,
    /// The wire id(s) the provider serves for this selection id, in the
    /// catalog's `wire` shape (`"id"` or `{"low","medium","high"}`), when the
    /// selection id is not itself on the wire — Antigravity's tiered Gemini
    /// ids fold back into one selection id per release. Only the registry
    /// gives one, and it rides into the catalog as that road's
    /// (`wire_route`): a Google API key's list names a model as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire: Option<Value>,
    /// Unix seconds since the source stopped listing this row while a session
    /// had it selected. A field, not a removal: the picker shows the row
    /// dimmed with this time, and the wire still decides whether it answers.
    /// Cleared the moment the source lists it again; the row is dropped after
    /// [`UNLISTED_GRACE_SECS`] of never coming back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlisted_since: Option<u64>,
}

impl DiscoveredModel {
    /// The top of the declared effort scale, when the source declared one.
    #[must_use]
    pub fn effort_ceiling(&self) -> Option<String> {
        self.effort_levels
            .iter()
            .filter_map(|level| api::parse_effort_level(level))
            .max_by_key(|level| api::effort_rank(*level))
            .map(|level| level.key().to_string())
    }
}

/// What one source answered on the last refresh.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceReport {
    pub provider: String,
    pub source: String,
    pub ok: bool,
    pub detail: String,
    pub count: usize,
    /// Unix seconds of the answer these rows came from — the source's own
    /// clock for the connection rule, not the catalog's. `0` when unknown.
    #[serde(default)]
    pub fetched_at: u64,
    /// Where the rows came from: [`ORIGIN_LIVE`], `cache:<codex home>`, or
    /// [`ORIGIN_PREVIOUS`] when a failed refresh kept last time's rows.
    #[serde(default)]
    pub origin: String,
    /// The credential store the process that wrote this report read the
    /// source's login from ([`Source::store`]): `keychain`,
    /// `<variable>:<folder>`, `home`, or empty when unknown or when the
    /// source has no per-account store. The window reads these values.
    #[serde(default)]
    pub credential_store: String,
    /// Why the source did not answer, as [`FailureKind::key`] spells it —
    /// made where the failure happened, never read from [`Self::detail`].
    /// Empty for a success and for a report written before the key existed,
    /// and then not written at all: the window reads "no key" as an older zo
    /// and checks the `skipped:` words itself, where an empty value would read
    /// as an unknown kind (t-77146).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub failure_kind: String,
    /// The status number of the response that failed it, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

impl SourceReport {
    /// Whether this source has to be asked again at a connection — never
    /// answered, failed last time, answered longer than `ttl_secs` ago, or
    /// skipped for a credential this process holds.
    ///
    /// A SKIP is an answer, not a failure: "no Google API key" is a fact
    /// about the machine that wrote it, dated like any other answer, and
    /// asking it again on every connection re-stamps the cache for nothing.
    /// Left as "due", a keyless source made every catalog publish spawn a
    /// refresh that rewrote `discovered.json` (33 a second under a status
    /// line that resolves an alias per paint, 2026-09-08). But the cache is
    /// shared, so the process reading a skip may hold the very credential the
    /// writer lacked — then the skip is not its answer, and `configured`
    /// (asked only of a skip) makes it due at once (t-6248). A failure is
    /// asked again at the next connection, as before.
    #[must_use]
    pub fn due(&self, now_secs: u64, ttl_secs: u64, configured: impl FnOnce() -> bool) -> bool {
        if self.fetched_at == 0 || now_secs.saturating_sub(self.fetched_at) >= ttl_secs {
            return true;
        }
        if self.ok {
            return false;
        }
        !self.skipped() || configured()
    }

    /// A source that was deliberately not asked — no key, no login.
    #[must_use]
    pub fn skipped(&self) -> bool {
        self.detail.starts_with("skipped:")
    }
}

/// A shipped model the provider's whole list no longer names (t-6248, C4):
/// `gpt-5.3-codex-spark` after Codex dropped it, answering "not supported
/// when using Codex with a ChatGPT account". The row stays — a selected
/// model never vanishes, and the wire decides — but the picker and `zo
/// models` say it left the list and when, automatic routing stops choosing
/// it, and a family alias that named it moves to the newest living release
/// of its family or says there is none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withdrawn {
    /// Catalog provider key.
    pub provider: String,
    /// The shipped canonical id.
    pub id: String,
    /// The source whose list omits it.
    pub source: String,
    /// Unix seconds of the first answer that omitted it.
    pub since: u64,
}

/// Everything the last refresh learned, as cached on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredCatalog {
    /// Unix seconds of the refresh that produced this.
    pub fetched_at: u64,
    #[serde(default)]
    pub reports: Vec<SourceReport>,
    #[serde(default)]
    pub models: Vec<DiscoveredModel>,
    /// Shipped rows the complete lists no longer name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withdrawn: Vec<Withdrawn>,
}

impl DiscoveredCatalog {
    /// Older than `ttl_secs`, or never fetched.
    #[must_use]
    pub fn stale(&self, now_secs: u64, ttl_secs: u64) -> bool {
        self.fetched_at == 0 || now_secs.saturating_sub(self.fetched_at) >= ttl_secs
    }
}

/// A family alias moved (or, under `notify`, a move that was withheld).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AliasUpdate {
    pub provider: String,
    pub alias: String,
    pub from: String,
    pub to: String,
}

/// The discovered difference, in the shipped catalog's shape.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    /// `{"models": […], "aliases": […]}` for the catalog bridge, or `None`
    /// when there is nothing to layer.
    pub json: Option<String>,
    /// Ids the shipped catalog does not carry, newest first per family.
    pub new_models: Vec<DiscoveredModel>,
    /// Aliases the overlay re-points (policy `auto`).
    pub alias_updates: Vec<AliasUpdate>,
    /// Moves withheld by policy `notify`, for the person to act on.
    pub alias_candidates: Vec<AliasUpdate>,
    /// Family aliases whose release left its provider's list with no living
    /// release of the family to follow (`to` is empty): the alias stays where
    /// it was — the wire decides — and the catalog says there is none.
    pub orphaned: Vec<AliasUpdate>,
}

#[must_use]
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// `<zo home>/cache/model-catalog/` — the discovery cache and, beside it,
/// the merged copy `zo models --refresh` leaves for audit.
#[must_use]
pub fn cache_dir() -> PathBuf {
    cache_home().join("cache").join(CACHE_DIR)
}

#[cfg(not(test))]
pub(crate) fn cache_home() -> PathBuf {
    crate::default_config_home()
}

/// A unit test that names no zo home of its own resolves the person's `~/.zo`
/// (what `conventional_config_home` names). It gets a directory of its process
/// instead: the person's last refresh neither reaches it nor is written over.
#[cfg(test)]
pub(crate) fn cache_home() -> PathBuf {
    let home = crate::default_config_home();
    if crate::conventional_config_home().as_deref() == Some(home.as_path()) {
        std::env::temp_dir().join(format!("zo-runtime-tests-{}", std::process::id()))
    } else {
        home
    }
}

/// `<zo home>/cache/model-catalog/discovered.json`.
#[must_use]
pub fn cache_path() -> PathBuf {
    cache_dir().join(CACHE_FILE)
}

#[must_use]
pub fn load_cached() -> Option<DiscoveredCatalog> {
    load_cached_from(&cache_path())
}

#[must_use]
pub fn load_cached_from(path: &Path) -> Option<DiscoveredCatalog> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save(catalog: &DiscoveredCatalog) -> io::Result<()> {
    save_to(&cache_path(), catalog)
}

/// Write the cache through a temporary file of its own and a rename, so a reader
/// never sees half a cache. The cache is shared by every zo process, and two of
/// them can refresh at once: each write gets a temporary name no other write
/// has (process id and sequence), and a failed write leaves none behind.
pub fn save_to(path: &Path, catalog: &impl Serialize) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the cache path names no file"))?;
    std::fs::create_dir_all(parent)?;
    let payload = serde_json::to_vec_pretty(catalog).map_err(io::Error::other)?;
    crate::secure_fs::write_atomic_owner_only_named_temp(
        parent,
        Path::new(name),
        &payload,
        crate::secure_fs::Durability::Published,
    )
}

static CURRENT: RwLock<Option<Arc<DiscoveredCatalog>>> = RwLock::new(None);
static LOADED: Once = Once::new();

/// The process's snapshot of the last refresh, read from disk once.
#[must_use]
pub fn current() -> Option<Arc<DiscoveredCatalog>> {
    LOADED.call_once(|| {
        if let Some(catalog) = load_cached() {
            *CURRENT.write().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(Arc::new(catalog));
        }
    });
    CURRENT
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Make a fresh refresh the process snapshot and write it to the cache.
pub fn install(catalog: DiscoveredCatalog) -> io::Result<()> {
    save(&catalog)?;
    LOADED.call_once(|| {});
    *CURRENT.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(catalog));
    Ok(())
}

/// What one source answered: its rows, where they came from and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answered {
    pub source: String,
    pub models: Vec<DiscoveredModel>,
    /// [`ORIGIN_LIVE`] or `cache:<codex home>`.
    pub origin: String,
    /// Unix seconds the rows date from: now for a live answer, the cache's
    /// own `fetched_at` for a cached one.
    pub fetched_at: u64,
    /// A caveat worth a report line beside a success — the live call that
    /// failed before the cache answered, a cache that could not be written.
    pub note: Option<String>,
}

/// The kind of a failed or skipped ask, as [`SourceReport::failure_kind`]
/// spells it. Decided where the failure happens — from the status number of
/// the response, the client's own error kind or the credential question —
/// and never read back out of a sentence, a URL or a folder name, which can
/// say anything (a Codex home called `timeout`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// Nothing is configured for the source: a skip.
    NoCredentials,
    /// A credential is there, and zo knows before it asks that it cannot be
    /// used (an expired session with nothing to renew it): sign in again.
    CredentialUnusable,
    /// HTTP 401.
    AuthRejected,
    /// HTTP 403.
    Forbidden,
    /// HTTP 404.
    NotFound,
    /// HTTP 429.
    RateLimited,
    /// HTTP 5xx.
    ServerError,
    /// The request never reached the server (connection refused, no route).
    Network,
    /// The request ran out of time.
    Timeout,
    /// Anything else — an answer of another status, a body that is not the
    /// list, an error the client does not classify.
    Unknown,
}

impl FailureKind {
    /// The report's word for the kind.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::NoCredentials => "no_credentials",
            Self::CredentialUnusable => "credential_unusable",
            Self::AuthRejected => "auth_rejected",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::RateLimited => "rate_limited",
            Self::ServerError => "server_error",
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::Unknown => "unknown",
        }
    }

    /// The kind of a request that got no response, by what the client says of
    /// its error: ran out of time, could not connect, or neither.
    #[must_use]
    pub const fn of_transport(timed_out: bool, connect_failed: bool) -> Self {
        if timed_out {
            Self::Timeout
        } else if connect_failed {
            Self::Network
        } else {
            Self::Unknown
        }
    }

    /// The kind of an HTTP response by its status number.
    #[must_use]
    pub const fn of_status(status: u16) -> Self {
        match status {
            401 => Self::AuthRejected,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            429 => Self::RateLimited,
            500..=599 => Self::ServerError,
            _ => Self::Unknown,
        }
    }
}

/// Why one source could not answer: the report's sentence, and the kind and
/// HTTP number made at the moment it failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The sentence a report line carries.
    pub detail: String,
    pub kind: FailureKind,
    /// The status number of the response, when there was one.
    pub http_status: Option<u16>,
}

impl Fault {
    /// A failure of `kind` that had no HTTP response.
    #[must_use]
    pub fn new(kind: FailureKind, detail: impl Into<String>) -> Self {
        Self { detail: detail.into(), kind, http_status: None }
    }

    /// A source nothing is configured for.
    #[must_use]
    pub fn skipped(detail: impl Into<String>) -> Self {
        Self::new(FailureKind::NoCredentials, detail)
    }

    /// A failure no kind of the table names.
    #[must_use]
    pub fn unknown(detail: impl Into<String>) -> Self {
        Self::new(FailureKind::Unknown, detail)
    }

    /// A response that was not a success: its status decides the kind.
    #[must_use]
    pub fn http(status: reqwest::StatusCode, detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            kind: FailureKind::of_status(status.as_u16()),
            http_status: Some(status.as_u16()),
        }
    }

    /// A transport error of the HTTP client: its own kind decides.
    #[must_use]
    pub fn transport(error: &reqwest::Error) -> Self {
        Self {
            detail: error.to_string(),
            kind: FailureKind::of_transport(error.is_timeout(), error.is_connect()),
            http_status: error.status().map(|status| status.as_u16()),
        }
    }

    /// An error of the provider client: the response it carries, else the
    /// transport error under it.
    #[must_use]
    pub fn api(error: &api::ApiError) -> Self {
        match error {
            api::ApiError::Api { status, .. } => Self::http(*status, error.to_string()),
            api::ApiError::Http(transport) => Self::transport(transport),
            api::ApiError::RetriesExhausted { last_error, .. } => Self { detail: error.to_string(), ..Self::api(last_error) },
            _ => Self::unknown(error.to_string()),
        }
    }
}

/// The body of a response whose status is already known. A response that
/// was not a success keeps its status when the body then breaks off or runs
/// out of time: the kind and the number are made the moment the status is
/// received, and the body only adds words (t-77146). The error of the
/// read alone would name neither — a cut body is a decode error that
/// carries no status. A success whose body fails has no failed status to
/// keep, so the client's own error stands.
async fn body_after(response: reqwest::Response, status: reqwest::StatusCode) -> Result<String, Fault> {
    match response.text().await {
        Ok(text) => Ok(text),
        Err(error) if !status.is_success() => Err(Fault::http(status, format!("HTTP {status}: {error}"))),
        Err(error) => Err(Fault::transport(&error)),
    }
}

/// Send `request`, naming the answer already held by its `etag` so an
/// unchanged one comes back as an empty `304`: the status, the body and the
/// etag of the answer.
pub(crate) async fn send_unless_current(
    mut request: reqwest::RequestBuilder,
    etag: Option<String>,
) -> Result<(reqwest::StatusCode, String, Option<String>), Fault> {
    if let Some(etag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let response = request.send().await.map_err(|error| Fault::transport(&error))?;
    let status = response.status();
    let answered_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let body = body_after(response, status).await?;
    Ok((status, body, answered_etag))
}

/// What one source answers: its rows, or its name and why not.
pub type SourceAnswer = Result<Answered, (String, Fault)>;

/// Ask every source, blocking. Meant for a background thread or `zo models
/// --refresh`; boot reads the cache instead.
#[must_use]
pub fn discover() -> DiscoveredCatalog {
    let previous = load_cached();
    let every: Vec<&'static str> = SOURCES.iter().map(|source| source.key).collect();
    refresh_under(previous.as_ref(), &every, now_secs(), &selected_models(), ask, store_of)
}

/// Ask only the sources whose last answer is older than `ttl_secs` (or
/// failed, or skipped for a credential this process holds), and carry the
/// others as they are — the connection rule, at a session start and when the
/// `/model` picker opens. `None` when nothing is due: there is no new answer
/// to write.
#[must_use]
pub fn discover_due(now_secs: u64, ttl_secs: u64) -> Option<DiscoveredCatalog> {
    let previous = load_cached();
    let due = due_sources(previous.as_ref(), now_secs, ttl_secs);
    (!due.is_empty()).then(|| refresh_under(previous.as_ref(), &due, now_secs, &selected_models(), ask, store_of))
}

/// The sources a connection at `now_secs` has to ask again: every source the
/// previous catalog has no successful answer for that is younger than
/// `ttl_secs` ([`SourceReport::due`], each row's own `configured` asked of a
/// skip). Empty when nothing is due — the cheap case, the common one.
#[must_use]
pub fn due_sources(previous: Option<&DiscoveredCatalog>, now_secs: u64, ttl_secs: u64) -> Vec<&'static str> {
    SOURCES
        .iter()
        .filter(|source| {
            previous
                .and_then(|catalog| catalog.reports.iter().find(|report| report.source == source.key))
                .is_none_or(|report| report.due(now_secs, ttl_secs, source.configured))
        })
        .map(|source| source.key)
        .collect()
}

/// [`refresh_under`] with every store unknown — the reports record none,
/// and no store's answer is kept over another's.
pub fn refresh_with(
    previous: Option<&DiscoveredCatalog>,
    due: &[&str],
    now_secs: u64,
    selected: &[String],
    fetch: impl Fn(&'static str) -> SourceAnswer,
) -> DiscoveredCatalog {
    refresh_under(previous, due, now_secs, selected, fetch, |_| String::new())
}

/// One refresh: the sources in `due` are asked through `fetch`, every other
/// source keeps the rows and report the previous catalog carried, a failed
/// source keeps last time's rows ([`carry_forward`]), and a selected model
/// the sources stopped listing stays as an unlisted row ([`keep_selected`]).
/// `store` names the credential store this process reads each source from
/// ([`Source::store`]); a failure or skip never replaces a success another
/// store answered (`answered_under_another_store`).
pub fn refresh_under(
    previous: Option<&DiscoveredCatalog>,
    due: &[&str],
    now_secs: u64,
    selected: &[String],
    fetch: impl Fn(&'static str) -> SourceAnswer,
    store: impl Fn(&'static str) -> String,
) -> DiscoveredCatalog {
    refresh_noting(previous, due, now_secs, selected, fetch, store, |line| eprintln!("{line}"))
}

/// [`refresh_under`] handing each stderr line to `note`, so a test reads
/// exactly what the process would have printed.
pub fn refresh_noting(
    previous: Option<&DiscoveredCatalog>,
    due: &[&str],
    now_secs: u64,
    selected: &[String],
    fetch: impl Fn(&'static str) -> SourceAnswer,
    store: impl Fn(&'static str) -> String,
    mut note: impl FnMut(&str),
) -> DiscoveredCatalog {
    let mut catalog = DiscoveredCatalog {
        fetched_at: now_secs,
        ..Default::default()
    };
    for Source { provider, key: source, .. } in &SOURCES {
        let (provider, source) = (*provider, *source);
        let last = previous.and_then(|catalog| catalog.reports.iter().find(|report| report.source == source));
        let keep = |catalog: &mut DiscoveredCatalog, report: &SourceReport| {
            catalog.reports.push(report.clone());
            if let Some(previous) = previous {
                catalog.models.extend(
                    previous
                        .models
                        .iter()
                        .filter(|model| model.source == source)
                        .cloned(),
                );
            }
        };
        if !due.contains(&source) {
            if let Some(report) = last {
                keep(&mut catalog, report);
                continue;
            }
        }
        let asked_under = store(source);
        match fetch(source) {
            Ok(answered) => {
                let count = answered.models.len();
                let detail = match answered.note {
                    Some(note) => format!("{count} model(s) · {note}"),
                    None => format!("{count} model(s)"),
                };
                catalog.reports.push(SourceReport {
                    provider: provider.to_string(),
                    source: answered.source,
                    ok: true,
                    detail,
                    count,
                    fetched_at: answered.fetched_at,
                    origin: answered.origin,
                    credential_store: asked_under,
                    failure_kind: String::new(),
                    http_status: None,
                });
                catalog.models.extend(answered.models);
            }
            Err((asked, fault)) => match last.filter(|last| answered_under_another_store(last, &asked_under)) {
                Some(last) => {
                    note(&format!(
                        "[zo] model discovery: {source}: kept the answer from {}; this process ({}) could not ask: {}",
                        store_variable(&last.credential_store),
                        store_variable(&asked_under),
                        failure_line(&fault),
                    ));
                    keep(&mut catalog, last);
                }
                None => catalog.reports.push(SourceReport {
                    provider: provider.to_string(),
                    source: asked,
                    ok: false,
                    detail: fault.detail,
                    count: 0,
                    fetched_at: now_secs,
                    origin: String::new(),
                    credential_store: asked_under,
                    failure_kind: fault.kind.key().to_string(),
                    http_status: fault.http_status,
                }),
            },
        }
    }
    let catalog = carry_forward(catalog, previous);
    let catalog = keep_selected(catalog, previous, selected, now_secs);
    withdraw_shipped(catalog, previous, now_secs)
}

/// What a failed ask says on stderr: its kind, and the HTTP status number
/// when the response had one — never the detail. A failed response repeats
/// whatever the provider echoes (a key, a bearer, a query token) in any
/// shape, so no masking can promise to catch every value; the line holds
/// only words [`FailureKind::key`] chose and a number the response carried
/// (t-76896, t-76984).
pub(crate) fn failure_line(fault: &Fault) -> String {
    match fault.http_status {
        Some(status) => format!("{} (HTTP {status})", fault.kind.key()),
        None => fault.kind.key().to_string(),
    }
}

/// A credential store's label as stderr may show it: the variable that named
/// it (`CLAUDE_CONFIG_DIR`), or `keychain` / `home` — never the folder after
/// the `:`, which holds the person's name. A label of any other shape is
/// `store`.
fn store_variable(store: &str) -> String {
    let name = store.split(':').next().unwrap_or("");
    let plain = !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if plain { name.to_string() } else { "store".to_string() }
}

/// Whether a failure or skip asked under `asking` leaves `last` standing:
/// `last` is a success another named store answered, so this process's miss
/// says nothing about that login. The window's own `zo models --json`, run
/// without a pane's account variables, cannot see the pane's Claude login —
/// and its refusal overwrote the panes' success in the shared cache, so
/// Settings said "not signed in" while every conversation worked (t-76621).
/// Either store unknown is the old rule: the miss is the answer.
fn answered_under_another_store(last: &SourceReport, asking: &str) -> bool {
    last.ok && !last.credential_store.is_empty() && !asking.is_empty() && last.credential_store != asking
}

/// The shipped rows each complete list ([`Source::lists_every_model`]) no
/// longer names. An answer — live, cached or carried unchanged — decides
/// afresh, keeping the date of the first omission; a failed source keeps
/// the marks it had, as it keeps its rows; a skipped one knows nothing and
/// marks nothing. The Antigravity registry withdraws only what the login
/// cannot reach at all: a shipped id it serves under another name, or one
/// the Google key's list names, stays (t-71998).
#[must_use]
pub fn withdraw_shipped(
    mut fresh: DiscoveredCatalog,
    previous: Option<&DiscoveredCatalog>,
    now_secs: u64,
) -> DiscoveredCatalog {
    let mut withdrawn = Vec::new();
    for source in SOURCES.iter().filter(|source| source.lists_every_model) {
        let Some(report) = fresh.reports.iter().find(|report| report.source == source.key) else {
            continue;
        };
        if report.ok {
            let listed: HashSet<String> = fresh
                .models
                .iter()
                .filter(|model| model.unlisted_since.is_none() && same_source(&model.source, source.key))
                .map(|model| model.id.to_ascii_lowercase())
                .collect();
            let answered_at = if report.fetched_at == 0 { now_secs } else { report.fetched_at };
            for id in shipped_canonicals(source.provider) {
                let reached = source.key == ANTIGRAVITY_SOURCE && registry_reach(&fresh.models, id) != Reach::Unserved;
                if listed.contains(&id.to_ascii_lowercase()) || reached {
                    continue;
                }
                let since = previous
                    .and_then(|previous| withdrawn_since_in(previous, id))
                    .unwrap_or(answered_at);
                withdrawn.push(Withdrawn {
                    provider: source.provider.to_string(),
                    id: id.to_string(),
                    source: source.key.to_string(),
                    since,
                });
            }
        } else if !report.skipped() {
            if let Some(previous) = previous {
                withdrawn.extend(previous.withdrawn.iter().filter(|row| row.source == source.key).cloned());
            }
        }
    }
    fresh.withdrawn = withdrawn;
    fresh
}

/// Every canonical id the shipped catalog carries for a provider key, once.
fn shipped_canonicals(provider: &str) -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = Vec::new();
    for entry in api::builtin_provider_catalog() {
        if provider_key(entry.provider) == Some(provider)
            && !ids.iter().any(|id| id.eq_ignore_ascii_case(entry.canonical_model_id))
        {
            ids.push(entry.canonical_model_id);
        }
    }
    ids
}

/// When `catalog` saw `id` leave its provider's list, if it is a withdrawn
/// shipped row.
#[must_use]
pub fn withdrawn_since_in(catalog: &DiscoveredCatalog, id: &str) -> Option<u64> {
    catalog
        .withdrawn
        .iter()
        .find(|row| row.id.eq_ignore_ascii_case(id))
        .map(|row| row.since)
}

/// [`withdrawn_since_in`] over the process snapshot — what automatic routing
/// reads before it chooses a model.
#[must_use]
pub fn withdrawn_since(id: &str) -> Option<u64> {
    let catalog = current()?;
    withdrawn_since_in(&catalog, id)
}

/// The real credential stores, by source key — each row's own.
fn store_of(source: &'static str) -> String {
    self::source(source).map_or_else(String::new, |row| (row.store)())
}

/// The real fetchers, by source key — each row's own.
fn ask(source: &'static str) -> SourceAnswer {
    match self::source(source) {
        Some(row) => (row.ask)(),
        None => Err((source.to_string(), Fault::unknown("skipped: unknown source"))),
    }
}

/// A source that FAILED this refresh keeps the rows it answered last time.
///
/// One transport error must not empty a provider's column: on 2026-09-04 a
/// single failed registry request made `gemini-3.8-flash` and its alias
/// vanish for the whole TTL, and the person read that as "the Gemini models
/// disappeared". A source that is deliberately `skipped:` (no key, no login)
/// keeps nothing — the rows it once served are no longer reachable — and a
/// source that answered replaces its rows as before. The report stays
/// `ok: false`, says how many rows it carried and dates them from the answer
/// they came from, so `zo models` still shows the failure instead of a quiet
/// success.
#[must_use]
pub fn carry_forward(
    mut fresh: DiscoveredCatalog,
    previous: Option<&DiscoveredCatalog>,
) -> DiscoveredCatalog {
    if let Some(previous) = previous {
        for report in &mut fresh.reports {
            if report.ok || report.detail.starts_with("skipped:") {
                continue;
            }
            let kept: Vec<DiscoveredModel> = previous
                .models
                .iter()
                .filter(|model| same_source(&model.source, &report.source))
                .cloned()
                .collect();
            if kept.is_empty() {
                continue;
            }
            report.count = kept.len();
            report.detail = format!(
                "{} · kept {} model(s) from the previous refresh",
                report.detail,
                kept.len()
            );
            if let Some(last) = previous.reports.iter().find(|last| last.source == report.source) {
                report.fetched_at = last.fetched_at;
            }
            report.origin = ORIGIN_PREVIOUS.to_string();
            fresh.models.extend(kept);
        }
    }
    drop_api_key_duplicates(&mut fresh.models);
    fresh
}

/// A row's source key names the report it belongs to — under the name it
/// was written with, or the OpenAI rows' name from before the live source.
fn same_source(row_source: &str, report_source: &str) -> bool {
    row_source == report_source || (report_source == OPENAI_SOURCE && row_source == LEGACY_OPENAI_SOURCE)
}

/// A selected model never vanishes because a list omitted it.
///
/// Every row the previous catalog carried for a `selected` id (the session's
/// model, the persisted one — matched on the id alone, case-insensitively)
/// that `fresh` no longer lists stays, stamped `unlisted_since` with the
/// first refresh that missed it; a row already stamped keeps its stamp and
/// stays whether or not it is still selected. A stamped row the source lists
/// again arrives unstamped, as any fresh row does. A stamped row nobody has
/// listed for [`UNLISTED_GRACE_SECS`] is dropped. An id that was never
/// selected is dropped the moment its source stops listing it, as before.
#[must_use]
pub fn keep_selected(
    mut fresh: DiscoveredCatalog,
    previous: Option<&DiscoveredCatalog>,
    selected: &[String],
    now_secs: u64,
) -> DiscoveredCatalog {
    if let Some(previous) = previous {
        let listed: HashSet<(String, String)> = fresh
            .models
            .iter()
            .map(|model| (model.provider.clone(), model.id.to_ascii_lowercase()))
            .collect();
        for model in &previous.models {
            let key = (model.provider.clone(), model.id.to_ascii_lowercase());
            if listed.contains(&key) {
                continue;
            }
            let wanted = model.unlisted_since.is_some()
                || selected.iter().any(|id| id.eq_ignore_ascii_case(&model.id));
            if !wanted {
                continue;
            }
            let mut kept = model.clone();
            kept.unlisted_since = Some(model.unlisted_since.unwrap_or(now_secs));
            fresh.models.push(kept);
        }
    }
    fresh.models.retain(|model| {
        model
            .unlisted_since
            .is_none_or(|since| now_secs.saturating_sub(since) < UNLISTED_GRACE_SECS)
    });
    fresh
}

static SELECTED: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Remember a model a session selected (its launch model, a `/model` choice),
/// so the next refresh keeps its row even when the source omits it.
pub fn note_selected(model: &str) {
    let model = model.trim();
    if model.is_empty() {
        return;
    }
    let mut selected = SELECTED.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    selected.retain(|known| !known.eq_ignore_ascii_case(model));
    selected.insert(0, model.to_string());
    selected.truncate(SELECTED_MEMORY);
}

/// The ids the keep-selected rule protects: what this process's sessions
/// selected, and the model settings persist — each as spelled and as its
/// alias resolves today.
#[must_use]
pub fn selected_models() -> Vec<String> {
    let mut ids: Vec<String> = SELECTED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(persisted) = settings_object(&crate::default_config_home().join("settings.json"))
        .get(SETTINGS_MODEL_KEY)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        ids.push(persisted.to_string());
    }
    let resolved: Vec<String> = ids.iter().map(|id| api::resolve_catalog_alias(id)).collect();
    ids.extend(resolved);
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.to_ascii_lowercase()));
    ids
}

/// When the provider's list stopped naming `id`, if the current catalog
/// carries it as an unlisted discovered row or a withdrawn shipped one —
/// what the picker dims.
#[must_use]
pub fn unlisted_since(id: &str) -> Option<u64> {
    let catalog = current()?;
    unlisted_since_in(&catalog, id)
}

/// [`unlisted_since`] in `catalog`.
#[must_use]
pub fn unlisted_since_in(catalog: &DiscoveredCatalog, id: &str) -> Option<u64> {
    catalog
        .models
        .iter()
        .find(|model| model.id.eq_ignore_ascii_case(id))
        .and_then(|model| model.unlisted_since)
        .or_else(|| withdrawn_since_in(catalog, id))
}

/// Whether the providers' lists decide which shipped rows a model list offers
/// (t-148834, the person: 「실제로 지금 쓸수있는 모델만 · 하드코딩 삭제」):
/// they do unless the person pinned the catalog (`modelUpdatePolicy:
/// pinned`) or discovery is off — then no list will come, and the shipped
/// rows are the list.
#[must_use]
pub fn lists_decide(policy: UpdatePolicy) -> bool {
    policy != UpdatePolicy::Pinned && !turned_off()
}

/// Whether this process may ask nobody: neither the providers for their
/// models nor the price lists ([`crate::price_feed`]).
#[must_use]
pub fn turned_off() -> bool {
    std::env::var_os("ZO_DISABLE_MODEL_DISCOVERY").is_some()
}

/// Whether `catalog` lists the shipped `id` of `kind` today: a source of its
/// provider answered with a row of that id and still lists it. `None` where
/// no list comes for the provider, whose shipped rows are then the only list
/// there is: no source lists it (xAI, Ollama), or a credential no source
/// asks with is what reaches it (t-148834: an `OpenAI` API key without a
/// ChatGPT login). A provider reached by no credential at all lists nothing.
#[must_use]
pub fn lists_shipped(catalog: &DiscoveredCatalog, kind: api::ProviderKind, id: &str) -> Option<bool> {
    lists_shipped_when(catalog, kind, id, || reached_without_a_source(kind))
}

/// [`lists_shipped`], asking `reached` only when no source of the provider
/// could ask — the credential probe is then the one question left.
fn lists_shipped_when(
    catalog: &DiscoveredCatalog, kind: api::ProviderKind, id: &str, reached: impl FnOnce() -> bool,
) -> Option<bool> {
    let provider = provider_key(kind)?;
    if no_source_can_ask(catalog, provider) && reached() {
        return None;
    }
    Some(catalog.models.iter().any(|model| {
        model.unlisted_since.is_none() && model.provider == provider && model.id.eq_ignore_ascii_case(id)
    }))
}

/// Whether `kind`'s provider's sources have answered — now, with the rows
/// they carry from an earlier answer, or each with no credential to ask
/// with. `Some(false)` is a list still to come; `None` a provider no source
/// lists.
#[must_use]
pub fn provider_answered(catalog: &DiscoveredCatalog, kind: api::ProviderKind) -> Option<bool> {
    let provider = provider_key(kind)?;
    Some(
        catalog.reports.iter().any(|report| report.ok && report.provider == provider)
            || catalog.models.iter().any(|model| model.provider == provider)
            || no_source_can_ask(catalog, provider),
    )
}

/// Every source of `provider` reported it had no credential to ask with —
/// by its kind, or, from an older zo that cached no kind, by its `skipped:`
/// words (t-149288).
fn no_source_can_ask(catalog: &DiscoveredCatalog, provider: &str) -> bool {
    let mut reports = catalog.reports.iter().filter(|report| report.provider == provider).peekable();
    reports.peek().is_some()
        && reports.all(|report| {
            report.failure_kind == FailureKind::NoCredentials.key()
                || (report.failure_kind.is_empty() && report.skipped())
        })
}

/// Whether a credential reaches `kind`'s provider when none of its sources
/// can ask a list: a usable provider other than Anthropic is reached by one
/// (an API key, a base URL). Anthropic counts as usable with no credential at
/// all, and its one source reads every Anthropic credential there is.
fn reached_without_a_source(kind: api::ProviderKind) -> bool {
    kind != api::ProviderKind::Anthropic && api::provider_usable_for_smart_inventory(kind)
}

/// One row per id: when the OAuth registry and the API-key list both name a
/// release, the registry row stays — it is the one the login can reach, and
/// it carries the wire map the API-key list has no notion of.
fn drop_api_key_duplicates(models: &mut Vec<DiscoveredModel>) {
    let reachable: HashSet<(String, String)> = models
        .iter()
        .filter(|model| !model.api_key_only)
        .map(|model| (model.provider.clone(), model.id.to_ascii_lowercase()))
        .collect();
    models.retain(|model| {
        !model.api_key_only
            || !reachable.contains(&(model.provider.clone(), model.id.to_ascii_lowercase()))
    });
}

// ---------------------------------------------------------------------------
// The Google login's list (t-71998)
// ---------------------------------------------------------------------------

/// How the Google (Antigravity) login reaches one Gemini id, by the lists
/// the last refresh holds — what the `/model` picker and the status line say
/// beside a pick that goes over the login. Asked of a Google id only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AntigravityReach {
    /// No list decides: no Google login, or a registry that never answered —
    /// the shipped catalog stands, as it did before there was a list.
    Unjudged,
    /// The registry serves it under this name.
    Listed,
    /// The registry serves the release it names under another name: every id
    /// its wire sends is that release's, and a pick lands on the release.
    Renamed(String),
    /// Only the Google key's list names it. The pick goes where it always
    /// went; nothing here stops it.
    KeyOnly,
    /// Nothing serves it — neither the registry, under any name, nor the
    /// key's list — since these unix seconds. The login cannot take it.
    Unserved { since: u64 },
}

/// What the Google (Antigravity) login's list is, as the last refresh left
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AntigravityList {
    /// No Google login here: a Gemini pick goes over the key, as before.
    NoLogin,
    /// The registry answered at these unix seconds.
    Read(u64),
    /// The last refresh could not read the registry: the list it read at
    /// these unix seconds stands — or, `None`, none was ever read and the
    /// shipped catalog stands.
    Unconfirmed(Option<u64>),
}

/// [`AntigravityReach`] without the date — what the rows alone say.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reach {
    Listed,
    Renamed(String),
    KeyOnly,
    Unserved,
}

/// How `id` is reached by the registry rows and the key's rows in `models`.
fn registry_reach(models: &[DiscoveredModel], id: &str) -> Reach {
    let releases = || {
        models
            .iter()
            .filter(|model| model.unlisted_since.is_none() && same_source(&model.source, ANTIGRAVITY_SOURCE))
    };
    if releases().any(|release| release.id.eq_ignore_ascii_case(id)) {
        return Reach::Listed;
    }
    // What the id is sent under: its own row's wire — a release the registry
    // stopped listing — else the shipped row's, else the id itself.
    let sent = models
        .iter()
        .find(|model| model.wire.is_some() && model.id.eq_ignore_ascii_case(id))
        .and_then(|model| model.wire.as_ref())
        .map(wire_ids)
        .or_else(|| shipped_row(id).and_then(|row| row.wire.clone()))
        .unwrap_or_else(|| vec![id.trim().to_ascii_lowercase()]);
    // The release that serves the most of what it sends — its own release
    // number first, when its ids are split across two releases.
    let owner = releases()
        .filter_map(|release| {
            let serves = release.wire.as_ref().map_or(0, |wire| {
                wire_ids(wire).iter().filter(|wire_id| sent.contains(*wire_id)).count()
            });
            (serves > 0).then_some((release, serves))
        })
        .max_by_key(|(release, serves)| (rank(&release.id) == rank(id), *serves));
    if let Some((release, _)) = owner {
        return Reach::Renamed(release.id.clone());
    }
    let keyed = models.iter().any(|model| {
        model.unlisted_since.is_none()
            && same_source(&model.source, GOOGLE_API_SOURCE)
            && model.id.eq_ignore_ascii_case(id)
    });
    if keyed {
        Reach::KeyOnly
    } else {
        Reach::Unserved
    }
}

/// Whether the registry's list decides the Google rows: it answered — now,
/// or kept from the last answer — or its withdrawals stand. A row kept only
/// because a session had it selected (`unlisted_since`) is no answer: after
/// a sign-out it is all that is left.
fn registry_decides(catalog: &DiscoveredCatalog) -> bool {
    catalog
        .models
        .iter()
        .any(|model| model.unlisted_since.is_none() && same_source(&model.source, ANTIGRAVITY_SOURCE))
        || catalog.withdrawn.iter().any(|row| row.source == ANTIGRAVITY_SOURCE)
}

/// The ids a catalog `wire` value names, lowercase.
fn wire_ids(wire: &Value) -> Vec<String> {
    match wire {
        Value::String(id) => vec![id.trim().to_ascii_lowercase()],
        Value::Object(rungs) => rungs
            .values()
            .filter_map(Value::as_str)
            .map(|id| id.trim().to_ascii_lowercase())
            .collect(),
        _ => Vec::new(),
    }
}

/// What one shipped catalog row states — read from the shipped bytes, never
/// the published catalog, which this module's own rows restate.
struct ShippedRow {
    provider: String,
    /// Its ids, lowercase.
    ids: Vec<String>,
    /// The ids its `wire` names, lowercase; `None` when it declares none.
    wire: Option<Vec<String>>,
    /// Whether it states a context window, a max output, a display name.
    window: bool,
    max_output: bool,
    name: bool,
}

fn shipped_rows() -> &'static [ShippedRow] {
    static ROWS: OnceLock<Vec<ShippedRow>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let document: Value = serde_json::from_str(api::builtin_model_catalog_json()).unwrap_or_default();
        document.get("models").and_then(Value::as_array).map_or_else(Vec::new, |rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(ShippedRow {
                        provider: row.get("provider")?.as_str()?.to_string(),
                        ids: row
                            .get("ids")?
                            .as_array()?
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|id| id.trim().to_ascii_lowercase())
                            .collect(),
                        wire: row.get("wire").map(wire_ids),
                        window: row.get("context_window").and_then(Value::as_u64).is_some_and(|window| window > 0),
                        max_output: row.get("max_output_tokens").and_then(Value::as_u64).is_some(),
                        name: row
                            .get("display_name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| !name.trim().is_empty()),
                    })
                })
                .collect()
        })
    })
}

/// The shipped row naming `id`.
fn shipped_row(id: &str) -> Option<&'static ShippedRow> {
    let lower = id.trim().to_ascii_lowercase();
    shipped_rows().iter().find(|row| row.ids.contains(&lower))
}

/// When `catalog`'s registry list was last read, else when the catalog was.
fn registry_read_at(catalog: &DiscoveredCatalog) -> u64 {
    catalog
        .reports
        .iter()
        .find(|report| report.source == ANTIGRAVITY_SOURCE)
        .map_or(catalog.fetched_at, |report| report.fetched_at)
}

/// How the Google (Antigravity) login reaches `id` by `catalog`'s lists.
#[must_use]
pub fn antigravity_reach_in(catalog: &DiscoveredCatalog, id: &str) -> AntigravityReach {
    if !registry_decides(catalog) {
        return AntigravityReach::Unjudged;
    }
    match registry_reach(&catalog.models, id) {
        Reach::Listed => AntigravityReach::Listed,
        Reach::Renamed(release) => AntigravityReach::Renamed(release),
        Reach::KeyOnly => AntigravityReach::KeyOnly,
        Reach::Unserved => AntigravityReach::Unserved {
            since: withdrawn_since_in(catalog, id)
                .or_else(|| {
                    catalog
                        .models
                        .iter()
                        .find(|model| model.id.eq_ignore_ascii_case(id))
                        .and_then(|model| model.unlisted_since)
                })
                .unwrap_or_else(|| registry_read_at(catalog)),
        },
    }
}

/// What the Google (Antigravity) login's list is in `catalog`. `login` is
/// asked only when the catalog holds no answer of the registry's own — none
/// yet, or a skip another process may have written without the login this
/// one holds (t-6248).
#[must_use]
pub fn antigravity_list_in(catalog: Option<&DiscoveredCatalog>, login: impl FnOnce() -> bool) -> AntigravityList {
    let report = catalog.and_then(|catalog| catalog.reports.iter().find(|report| report.source == ANTIGRAVITY_SOURCE));
    match report {
        Some(report) if report.ok => AntigravityList::Read(report.fetched_at),
        Some(report) if !report.skipped() => {
            AntigravityList::Unconfirmed((report.origin == ORIGIN_PREVIOUS).then_some(report.fetched_at))
        }
        _ => {
            if login() {
                AntigravityList::Unconfirmed(None)
            } else {
                AntigravityList::NoLogin
            }
        }
    }
}

/// [`antigravity_list_in`] over the process snapshot and this process's login.
#[must_use]
pub fn antigravity_list() -> AntigravityList {
    antigravity_list_in(current().as_deref(), api::Antigravity::configured)
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The Codex home the live answer is written back to and the token is read
/// from: whatever `api::managed_account::resolve_codex_home` names — the
/// account the channel switched to, the launch `CODEX_HOME`, or the window's
/// own managed home — then `$ZO_CODEX_HOME`, then `~/.codex`.
///
/// `$CODEX_HOME` is not read again here; the resolution table above already
/// holds that row, and asking twice is how two answers start to differ.
#[must_use]
pub fn codex_home() -> Option<PathBuf> {
    api::managed_account::codex_home()
        .map(PathBuf::from)
        .or_else(|| non_empty_env("ZO_CODEX_HOME").map(PathBuf::from))
        .or_else(|| non_empty_env("HOME").map(|home| PathBuf::from(home).join(".codex")))
}

/// Every Codex home this machine may hold a `models_cache.json` under, the
/// selected account's first: [`codex_home`], `~/.codex`, and the window's
/// shared runtime home (`api::managed_account::ide_codex_home`, which the
/// window syncs the selected account's cache into). De-duplicated, in that
/// order.
#[must_use]
pub fn codex_cache_paths() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    if let Some(home) = codex_home() {
        homes.push(home);
    }
    if let Some(home) = non_empty_env("HOME").map(PathBuf::from) {
        homes.push(home.join(".codex"));
    }
    if let Some(home) = api::managed_account::ide_codex_home() {
        homes.push(home);
    }
    let mut seen = HashSet::new();
    homes
        .into_iter()
        .filter(|home| seen.insert(home.clone()))
        .map(|home| home.join(CODEX_MODELS_CACHE_FILE))
        .collect()
}

/// One Codex `models_cache.json`, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexCache {
    pub path: PathBuf,
    /// Unix seconds parsed from the file's RFC 3339 `fetched_at`; `0` when
    /// the stamp is missing or unreadable, which sorts it last.
    pub fetched_at: u64,
    pub etag: Option<String>,
    pub client_version: Option<String>,
    /// The `{"models": […]}` document [`codex_cache_rows`] reads.
    pub document: Value,
}

impl CodexCache {
    /// The Codex version this cache's list was answered under, when the file
    /// names one that reads as a version.
    fn answered_under(&self) -> Option<ClientVersion> {
        self.client_version.as_deref().and_then(ClientVersion::parse)
    }
}

/// Read one Codex cache file. `Err` says why not — a missing file, bad JSON,
/// no `models` array.
pub fn read_codex_cache(path: &Path) -> Result<CodexCache, String> {
    let raw = std::fs::read_to_string(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => "not found".to_string(),
        _ => error.to_string(),
    })?;
    let document: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if !document.get("models").is_some_and(Value::is_array) {
        return Err("no models array".to_string());
    }
    let text = |key: &str| {
        document
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let fetched_at = text("fetched_at")
        .and_then(|stamp| core_types::date::unix_secs_from_rfc3339(&stamp))
        .and_then(|secs| u64::try_from(secs).ok())
        .unwrap_or(0);
    Ok(CodexCache {
        path: path.to_path_buf(),
        fetched_at,
        etag: text("etag"),
        client_version: text("client_version"),
        document,
    })
}

/// The newest readable cache among `paths` by its own `fetched_at` — the
/// fallback when the live call fails. Ties keep the earlier path (the
/// selected account's home comes first). `None` when none can be read.
#[must_use]
pub fn freshest_codex_cache(paths: &[PathBuf]) -> Option<CodexCache> {
    paths
        .iter()
        .filter_map(|path| read_codex_cache(path).ok())
        .fold(None, |best: Option<CodexCache>, cache| match best {
            Some(best) if best.fetched_at >= cache.fetched_at => Some(best),
            _ => Some(cache),
        })
}

/// The Codex home a cache path sits in, for the report's `cache:<home>`.
fn cache_origin(path: &Path) -> String {
    format!("cache:{}", path.parent().unwrap_or(path).display())
}

/// The OpenAI column: the ChatGPT backend live, else the freshest Codex
/// cache this machine has — with the live failure on the report line.
fn openai_models() -> SourceAnswer {
    openai_answer(chatgpt_backend_models(), codex_cache_models)
}

/// [`openai_models`] over the two answers it chooses between: the live one,
/// and — asked only when the live one failed — the cache's.
fn openai_answer(live: SourceAnswer, cache: impl FnOnce() -> SourceAnswer) -> SourceAnswer {
    match live {
        Ok(answer) => Ok(answer),
        Err((source, live)) => match cache() {
            Ok(mut cached) => {
                cached.note = Some(format!("live: {}", live.detail));
                Ok(cached)
            }
            Err((_, cache)) => {
                let detail = format!("live: {} · cache: {}", live.detail, cache.detail);
                let detail = if live.kind == FailureKind::NoCredentials && cache.kind == FailureKind::NoCredentials {
                    format!("skipped: {detail}")
                } else {
                    detail
                };
                // One sentence, but the kind and the status are the live
                // request's alone — the cache's miss is a folder, not a reply.
                Err((source, Fault { detail, ..live }))
            }
        },
    }
}

/// The freshest Codex cache on this machine, as rows.
fn codex_cache_models() -> SourceAnswer {
    codex_cache_models_from(&codex_cache_paths())
}

/// `codex_cache_models` over explicit cache paths.
pub fn codex_cache_models_from(paths: &[PathBuf]) -> SourceAnswer {
    let source = OPENAI_SOURCE.to_string();
    if paths.is_empty() {
        return Err((source, Fault::skipped("skipped: no Codex home")));
    }
    let Some(cache) = freshest_codex_cache(paths) else {
        let homes: Vec<String> = paths
            .iter()
            .map(|path| path.parent().unwrap_or(path).display().to_string())
            .collect();
        return Err((source, Fault::skipped(format!("skipped: no {CODEX_MODELS_CACHE_FILE} under {}", homes.join(", ")))));
    };
    Ok(Answered {
        models: codex_cache_rows(&cache.document, &source),
        source,
        origin: cache_origin(&cache.path),
        fetched_at: cache.fetched_at,
        note: None,
    })
}

// ---------------------------------------------------------------------------
// The version the request names (t-17403)
// ---------------------------------------------------------------------------

/// A Codex version as its three numbers. The backend gates its list on the
/// `client_version` a request names, so what matters is which of two versions
/// is newer — compared number by number, never as text (`0.99.0` is older
/// than `0.159.2`) — and a pre-release suffix is not read: Codex names its
/// own whole version, so `0.160.0-alpha.1` asks as `0.160.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct ClientVersion(u64, u64, u64);

impl ClientVersion {
    /// `0.159.2`, `v0.160.0` or `0.160.0-alpha.1`: three whole numbers, then
    /// at most a suffix. Two numbers, four, a word or nothing is not a version.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_start_matches(['v', 'V']);
        let mut parts = text.split(['-', '+']).next()?.split('.').map(whole_number);
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    /// The version `codex --version` printed: the first word of its first
    /// line that reads as one, on a line that names the program we called
    /// ([`CODEX_PROGRAM`], as in `codex-cli 0.159.2`). A wrapper's banner is
    /// not a Codex version.
    fn of_codex_output(output: &str) -> Option<Self> {
        let line = output.lines().map(str::trim).find(|line| !line.is_empty())?;
        if !line.to_ascii_lowercase().contains(CODEX_PROGRAM) {
            return None;
        }
        line.split_whitespace().find_map(Self::parse)
    }
}

impl std::fmt::Display for ClientVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Digits only, so a sign or a space is not a number.
fn whole_number(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// `<program> --version`, read as a Codex version: `None` when the program is
/// not there, does not succeed within `timeout`, or prints no version. What it
/// prints goes to an unnamed temp file rather than a pipe, so a program that
/// prints more than a pipe holds cannot pass for one that hangs; one still
/// running at the deadline is killed.
fn probe_codex_version(program: impl AsRef<OsStr>, timeout: Duration) -> Option<ClientVersion> {
    let mut printed = tempfile::tempfile().ok()?;
    let mut child = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::from(printed.try_clone().ok()?))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    printed.seek(SeekFrom::Start(0)).ok()?;
    let mut output = String::new();
    printed.take(CODEX_PROBE_OUTPUT_LIMIT).read_to_string(&mut output).ok()?;
    ClientVersion::of_codex_output(&output)
}

/// The Codex this machine has, by asking it: `codex --version` on `PATH` —
/// inside a window pane the window's own shim, which passes a version probe
/// straight through to the real one. Asked once per process, the answer (or
/// that there was none) kept for the `PATH` it was asked under, so a refresh
/// an hour does not start a process an hour.
fn installed_codex_version() -> Option<ClientVersion> {
    /// What `codex --version` said under one `PATH`.
    struct Said {
        path: Option<OsString>,
        version: Option<ClientVersion>,
    }
    static SAID: Mutex<Option<Said>> = Mutex::new(None);
    let path = std::env::var_os("PATH");
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = said.as_ref().filter(|known| known.path == path) {
        return known.version;
    }
    let version = probe_codex_version(CODEX_PROGRAM, CODEX_PROBE_TIMEOUT);
    *said = Some(Said { path, version });
    version
}

/// The `client_version` the live request names: the newest of what the
/// selected home's cache says, what any Codex cache in `cache_paths` says,
/// what the installed Codex says of itself, and [`CODEX_CLIENT_VERSION_DEFAULT`],
/// which is a floor. Each is a reason to believe the machine's Codex is at
/// least that new, and the backend lists a new model only to a client that
/// names the version it came with. The rule this replaced asked what the
/// selected cache said and stopped there — and that cache holds the version
/// it was last answered under, so it never moved.
fn client_version_to_ask(
    selected: Option<&CodexCache>,
    cache_paths: &[PathBuf],
    installed: Option<ClientVersion>,
) -> ClientVersion {
    ClientVersion::parse(CODEX_CLIENT_VERSION_DEFAULT)
        .into_iter()
        .chain(installed)
        .chain(selected.and_then(CodexCache::answered_under))
        .chain(
            cache_paths
                .iter()
                .filter_map(|path| read_codex_cache(path).ok())
                .filter_map(|cache| cache.answered_under()),
        )
        .max()
        .unwrap_or_default()
}

/// What the live ChatGPT request answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveModels {
    /// The `{"models": […]}` document — the cache's own shape.
    pub document: Value,
    pub etag: Option<String>,
    pub client_version: String,
    /// The backend said `304 Not Modified` to the cache's etag: `document`
    /// is the cache's, re-dated.
    pub not_modified: bool,
}

/// Where the ChatGPT backend lists a Codex login's models.
fn chatgpt_models_url() -> String {
    CHATGPT_MODELS_URL.to_string()
}

/// The live OpenAI source: the ChatGPT backend's model list for the selected
/// account, exactly as Codex asks for it, written back into that account's
/// `models_cache.json` so Codex, the window's sync and zo read one file.
fn chatgpt_backend_models() -> SourceAnswer {
    let source = OPENAI_SOURCE.to_string();
    let tokens = api::resolve_openai_oauth_explained().map_err(|miss| row(OPENAI_SOURCE).miss(miss))?;
    let Some(home) = codex_home() else {
        return Err((source, Fault::skipped("skipped: no Codex home")));
    };
    let path = home.join(CODEX_MODELS_CACHE_FILE);
    let cache = read_codex_cache(&path).ok();
    chatgpt_backend_models_at(&chatgpt_models_url(), &tokens, &path, cache.as_ref(), now_secs())
}

/// `chatgpt_backend_models` against an explicit endpoint and cache file.
/// The answer is written back only when `cache_path`'s home is this login's
/// (or nobody's): a bare-terminal zo with its own ChatGPT login must not
/// overwrite the person's `~/.codex` cache with another account's list.
///
/// The request names the newest Codex version this machine holds
/// (`client_version_to_ask`), which reads the Codex homes' caches and asks the
/// installed `codex` once — so what the machine has decides the answer, and a
/// test that calls this says what machine it runs on.
pub fn chatgpt_backend_models_at(
    url: &str,
    tokens: &core_types::OpenAiOAuthTokens,
    cache_path: &Path,
    cache: Option<&CodexCache>,
    now_secs: u64,
) -> SourceAnswer {
    let source = OPENAI_SOURCE.to_string();
    let client_version = client_version_to_ask(cache, &codex_cache_paths(), installed_codex_version());
    let answer = fetch_chatgpt_models(url, tokens, cache, &client_version.to_string())
        .map_err(|fault| (source.clone(), fault))?;
    let mut note = answer.not_modified.then(|| "304, the cache is current".to_string());
    let written = cache_write_allowed(cache_path, tokens)
        .and_then(|()| write_codex_cache(cache_path, &answer, SystemTime::now()).map_err(|error| error.to_string()));
    if let Err(error) = written {
        let refused = format!("{} not written: {error}", cache_path.display());
        note = Some(note.map_or(refused.clone(), |note| format!("{note} · {refused}")));
    }
    Ok(Answered {
        models: codex_cache_rows(&answer.document, &source),
        source,
        origin: ORIGIN_LIVE.to_string(),
        fetched_at: now_secs,
        note,
    })
}

/// `GET <url>?client_version=<v>` with the login's bearer, its
/// `chatgpt-account-id`, Codex's client fingerprint and — when `cache` holds
/// the list this version was answered with — `If-None-Match: <etag>`. `304`
/// keeps the cache's document; any other non-success status, a transport
/// failure or a body without a `models` array is the `Err` the caller falls
/// back on. Never logs the token.
///
/// An etag names one list, and a list is one version's: sent to another
/// version it lets the backend say "unchanged", and the old list stays under
/// the new version for good. So the cache's etag goes only when the cache
/// names the very version asked; a newer version asks for the list itself.
pub fn fetch_chatgpt_models(
    url: &str,
    tokens: &core_types::OpenAiOAuthTokens,
    cache: Option<&CodexCache>,
    client_version: &str,
) -> Result<LiveModels, Fault> {
    let asked = ClientVersion::parse(client_version);
    let etag = cache
        .filter(|cache| asked.is_some() && cache.answered_under() == asked)
        .and_then(|cache| cache.etag.clone());
    let client_version = client_version.to_string();
    let request_url = format!("{url}?client_version={client_version}");
    let access_token = tokens.access_token.clone();
    let account_id = tokens.account_id.clone();
    let etag_sent = etag.clone();
    let (status, body, answered_etag) = api::sync_bridge::run_blocking(async move {
        let client = api::sync_bridge::http_client().map_err(|error| Fault::transport(&error))?;
        let mut request = client
            .get(&request_url)
            .timeout(HTTP_TIMEOUT)
            .header("accept", "application/json")
            .header("originator", api::CHATGPT_ORIGINATOR)
            .header("user-agent", api::CHATGPT_USER_AGENT)
            .bearer_auth(access_token);
        if let Some(account_id) = account_id {
            request = request.header("chatgpt-account-id", account_id);
        }
        send_unless_current(request, etag_sent).await
    })?;
    if status == reqwest::StatusCode::NOT_MODIFIED {
        // Only an etag that was sent can have been answered "unchanged".
        let cache = cache
            .filter(|_| etag.is_some())
            .ok_or_else(|| Fault::http(status, "HTTP 304 without a cache to keep"))?;
        return Ok(LiveModels {
            document: json!({ "models": cache.document.get("models").cloned().unwrap_or_else(|| json!([])) }),
            etag: cache.etag.clone().or(answered_etag),
            client_version,
            not_modified: true,
        });
    }
    if !status.is_success() {
        return Err(Fault::http(status, format!("HTTP {status}: {}", body.chars().take(160).collect::<String>())));
    }
    let parsed: Value = serde_json::from_str(&body).map_err(|error| Fault::unknown(error.to_string()))?;
    let Some(models) = parsed.get("models").filter(|models| models.is_array()).cloned() else {
        return Err(Fault::unknown("no models array in the answer"));
    };
    if !is_codex_model_list(&models) {
        return Err(Fault::unknown(
            "the answer is not Codex's model list (rows without slug and visibility — \
             the ChatGPT web picker answers like that); nothing written",
        ));
    }
    Ok(LiveModels {
        document: json!({ "models": models }),
        etag: answered_etag,
        client_version,
        not_modified: false,
    })
}

/// Whether the login may write its model list into the Codex home holding
/// `cache_path`: yes when that home's `auth.json` is absent or names no
/// account, or names this login's account; no when it is someone else's —
/// the same refusal `codex_auth::save_at` makes for the tokens themselves.
/// Codex's list is rows that each name a `slug` and a `visibility`; anything
/// else (the web picker's rows, an empty array) is not a cache to write.
fn is_codex_model_list(models: &Value) -> bool {
    models.as_array().is_some_and(|rows| {
        !rows.is_empty()
            && rows.iter().all(|row| {
                row.get("slug").and_then(Value::as_str).is_some()
                    && row.get("visibility").and_then(Value::as_str).is_some()
            })
    })
}

fn cache_write_allowed(cache_path: &Path, tokens: &core_types::OpenAiOAuthTokens) -> Result<(), String> {
    let Some(home) = cache_path.parent() else {
        return Ok(());
    };
    let Ok(raw) = std::fs::read(home.join("auth.json")) else {
        return Ok(());
    };
    let held = serde_json::from_slice::<Value>(&raw)
        .ok()
        .and_then(|root| root.get("tokens")?.get("account_id")?.as_str().map(str::to_string));
    match (held, tokens.account_id.as_deref()) {
        (Some(held), Some(mine)) if held != mine => {
            Err("another account's Codex home".to_string())
        }
        _ => Ok(()),
    }
}

/// Codex's own file shape, field for field and in its order.
#[derive(Serialize)]
struct CodexCacheFile<'a> {
    fetched_at: String,
    etag: Option<&'a str>,
    client_version: &'a str,
    models: &'a Value,
}

/// Write a live answer into `path` in Codex's format — `fetched_at` as RFC
/// 3339 with microseconds, `etag`, `client_version`, `models` — through a
/// temp file and a rename, so a reader never sees half a cache.
pub fn write_codex_cache(path: &Path, answer: &LiveModels, now: SystemTime) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = CodexCacheFile {
        fetched_at: codex_stamp(now),
        etag: answer.etag.as_deref(),
        client_version: &answer.client_version,
        models: answer.document.get("models").unwrap_or(&Value::Null),
    };
    let payload = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, payload)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// `2026-09-07T08:25:08.756120Z` — the stamp Codex writes.
#[must_use]
pub fn codex_stamp(now: SystemTime) -> String {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let base = api::oauth_store::codex_auth::rfc3339_utc(since.as_secs());
    format!(
        "{}.{:06}Z",
        base.strip_suffix('Z').unwrap_or(&base),
        since.subsec_micros()
    )
}

/// Rows from a Codex `models_cache.json` document.
#[must_use]
pub fn codex_cache_rows(document: &Value, source: &str) -> Vec<DiscoveredModel> {
    let Some(models) = document.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (index, model) in models.iter().enumerate() {
        let Some(slug) = model.get("slug").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if slug.is_empty() {
            continue;
        }
        if model
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|visibility| !visibility.eq_ignore_ascii_case("list"))
        {
            continue;
        }
        let description = model
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let class = if description.contains("frontier") {
            Some("frontier")
        } else if description.contains("balanced") {
            Some("balanced")
        } else if description.contains("fast") || description.contains("affordable") {
            Some("fast")
        } else {
            None
        };
        let percent = model
            .get("effective_context_window_percent")
            .and_then(Value::as_u64)
            .filter(|percent| (1..=100).contains(percent))
            .unwrap_or(100);
        let context_window = model
            .get("context_window")
            .and_then(Value::as_u64)
            .map(|window| window.saturating_mul(percent) / 100)
            .filter(|window| *window > 0);
        let effort_levels = model
            .get("supported_reasoning_levels")
            .and_then(Value::as_array)
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(|level| level.get("effort").and_then(Value::as_str))
                    .filter_map(api::parse_effort_level)
                    .map(|level| level.key().to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let speed_tiers = model
            .get("additional_speed_tiers")
            .and_then(Value::as_array)
            .map(|tiers| {
                tiers
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|tier| tier.trim().to_ascii_lowercase())
                    .filter(|tier| !tier.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let prominence = model
            .get("priority")
            .and_then(Value::as_u64)
            .and_then(|priority| u32::try_from(priority).ok())
            .unwrap_or_else(|| u32::try_from(index).unwrap_or(u32::MAX));
        rows.push(DiscoveredModel {
            provider: "openai".to_string(),
            id: slug.to_string(),
            display_name: model
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(slug)
                .to_string(),
            class: class.map(str::to_string),
            context_window,
            max_output_tokens: model.get("max_output_tokens").and_then(Value::as_u64),
            effort_levels,
            speed_tiers,
            capabilities: Vec::new(),
            released: 0,
            prominence,
            source: source.to_string(),
            api_key_only: false,
            wire: None,
            unlisted_since: None,
        });
    }
    rows
}

/// The maker word the Anthropic API puts in front of every display name
/// (`Claude Opus 5`). The catalog shows the lineup name alone and the prompt
/// label adds the maker once, so it comes off here.
const ANTHROPIC_DISPLAY_PREFIX: &str = "Claude ";

/// Where the Anthropic API lists models — under `ANTHROPIC_BASE_URL` when a
/// gateway is configured, the public endpoint otherwise.
fn anthropic_models_url() -> String {
    let base = non_empty_env("ANTHROPIC_BASE_URL")
        .unwrap_or_else(|| ANTHROPIC_DEFAULT_BASE_URL.to_string());
    format!("{}/v1/models?limit=100", base.trim_end_matches('/'))
}

fn anthropic_models() -> SourceAnswer {
    let source = ANTHROPIC_SOURCE.to_string();
    let auth = api::resolve_claude_auth_fresh_explained()
        .map_err(|miss| row(ANTHROPIC_SOURCE).miss(miss))?
        .auth;
    let url = anthropic_models_url();
    let bearer = auth.bearer_token().is_some();
    let body = api::sync_bridge::run_blocking(async move {
        let client = api::sync_bridge::http_client().map_err(|error| Fault::transport(&error))?;
        let mut request = client
            .get(&url)
            .timeout(HTTP_TIMEOUT)
            .header("anthropic-version", api::DEFAULT_ANTHROPIC_VERSION)
            .header("accept", "application/json");
        if bearer {
            request = request.header("anthropic-beta", ANTHROPIC_OAUTH_BETA);
        }
        let response = auth
            .apply(request)
            .send()
            .await
            .map_err(|error| Fault::transport(&error))?;
        let status = response.status();
        let text = body_after(response, status).await?;
        if !status.is_success() {
            return Err(Fault::http(status, format!("HTTP {status}: {}", text.chars().take(160).collect::<String>())));
        }
        Ok(text)
    })
    .map_err(|fault| (source.clone(), fault))?;
    let parsed: Value = serde_json::from_str(&body).map_err(|error| (source.clone(), Fault::unknown(error.to_string())))?;
    Ok(live_answer(source, |source| anthropic_rows(&parsed, source)))
}

/// A source that answered just now.
fn live_answer(source: String, rows: impl FnOnce(&str) -> Vec<DiscoveredModel>) -> Answered {
    Answered {
        models: rows(&source),
        source,
        origin: ORIGIN_LIVE.to_string(),
        fetched_at: now_secs(),
        note: None,
    }
}

/// The catalog capabilities Anthropic's list can state, each with the thinking
/// type that proves it and what the list then says of that type. A model that
/// refuses `disabled` thinks on every request; one that takes it may still
/// think on a request that does not say, so that proves nothing.
const ANTHROPIC_THINKING: [(&str, &str, bool); 2] =
    [("adaptive_thinking", "adaptive", true), ("thinking_always_on", "disabled", false)];

/// Rows from an Anthropic `GET /v1/models` document.
#[must_use]
pub fn anthropic_rows(document: &Value, source: &str) -> Vec<DiscoveredModel> {
    let Some(data) = document.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let tokens = |model: &Value, limit: &str| model.get(limit).and_then(Value::as_u64).filter(|&count| count > 0);
    let mut rows = Vec::new();
    for (index, model) in data.iter().enumerate() {
        let Some(id) = model.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        rows.push(DiscoveredModel {
            provider: "anthropic".to_string(),
            id: id.to_string(),
            display_name: model
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || api::display_name_from_id(api::ProviderKind::Anthropic, id),
                    |name| name.strip_prefix(ANTHROPIC_DISPLAY_PREFIX).unwrap_or(name).to_string(),
                ),
            class: None,
            context_window: tokens(model, "max_input_tokens"),
            max_output_tokens: tokens(model, "max_tokens"),
            effort_levels: anthropic_effort_levels(model),
            speed_tiers: Vec::new(),
            capabilities: ANTHROPIC_THINKING
                .iter()
                .filter(|(_, kind, when)| {
                    model["capabilities"]["thinking"]["types"][*kind]["supported"] == *when
                })
                .map(|(capability, ..)| (*capability).to_string())
                .collect(),
            released: model
                .get("created_at")
                .and_then(Value::as_str)
                .map_or(0, date_ordinal),
            prominence: u32::try_from(index).unwrap_or(u32::MAX),
            source: source.to_string(),
            api_key_only: false,
            wire: None,
            unlisted_since: None,
        });
    }
    rows
}

/// The effort levels an Anthropic row states the model takes, lowest first.
fn anthropic_effort_levels(model: &Value) -> Vec<String> {
    let mut levels: Vec<_> = model
        .pointer("/capabilities/effort")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, level)| level["supported"] == true)
        .filter_map(|(name, _)| api::parse_effort_level(name))
        .collect();
    levels.sort_by_key(|level| api::effort_rank(*level));
    levels.iter().map(|level| level.key().to_string()).collect()
}

/// `2026-08-31T00:00:00Z` → `20260831`; anything else → `0`.
fn date_ordinal(stamp: &str) -> u64 {
    let digits: String = stamp
        .chars()
        .take(10)
        .filter(char::is_ascii_digit)
        .collect();
    if digits.len() == 8 {
        digits.parse().unwrap_or(0)
    } else {
        0
    }
}

/// The Google API key: the environment's, else the one zo's own store keeps.
/// A stored key that cannot be read is there all the same — a failure, not
/// a skip.
fn google_api_key() -> Result<String, api::CredentialMiss> {
    if let Some(key) = non_empty_env("GOOGLE_API_KEY").or_else(|| non_empty_env("GEMINI_API_KEY")) {
        return Ok(key);
    }
    match api::oauth_store::load_openai_compat_api_key("GOOGLE_API_KEY") {
        Ok(stored) => stored
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty())
            .ok_or(api::CredentialMiss::Absent),
        Err(error) => Err(api::CredentialMiss::Unusable(format!(
            "the saved Google API key could not be read ({error})"
        ))),
    }
}

/// Whether a Google API key is configured here — read, not asked.
fn google_api_key_configured() -> bool {
    !matches!(google_api_key(), Err(api::CredentialMiss::Absent))
}

fn google_models_url() -> String {
    GOOGLE_MODELS_URL.to_string()
}

fn google_models() -> SourceAnswer {
    let source = GOOGLE_API_SOURCE.to_string();
    let key = google_api_key().map_err(|miss| row(GOOGLE_API_SOURCE).miss(miss))?;
    let url = google_models_url();
    let body = api::sync_bridge::run_blocking(async move {
        let client = api::sync_bridge::http_client().map_err(|error| Fault::transport(&error))?;
        let response = client
            .get(&url)
            .timeout(HTTP_TIMEOUT)
            .header("x-goog-api-key", key)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|error| Fault::transport(&error))?;
        let status = response.status();
        let text = body_after(response, status).await?;
        if !status.is_success() {
            return Err(Fault::http(status, format!("HTTP {status}: {}", text.chars().take(160).collect::<String>())));
        }
        Ok(text)
    })
    .map_err(|fault| (source.clone(), fault))?;
    let parsed: Value = serde_json::from_str(&body).map_err(|error| (source.clone(), Fault::unknown(error.to_string())))?;
    Ok(live_answer(source, |source| google_rows(&parsed, source)))
}

const GOOGLE_EXCLUDED_TOKENS: &[&str] = &[
    "embedding",
    "aqa",
    "imagen",
    "veo",
    "tts",
    "audio",
    "image",
    "live",
    "robotics",
    "computer-use",
    "exp",
];

/// Rows from a Google `GET /v1beta/models` document: text generation Gemini
/// models only.
#[must_use]
pub fn google_rows(document: &Value, source: &str) -> Vec<DiscoveredModel> {
    let Some(models) = document.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (index, model) in models.iter().enumerate() {
        let Some(name) = model.get("name").and_then(Value::as_str) else {
            continue;
        };
        let id = name.trim().trim_start_matches("models/").to_string();
        let lower = id.to_ascii_lowercase();
        if !lower.starts_with("gemini-") {
            continue;
        }
        if GOOGLE_EXCLUDED_TOKENS.iter().any(|token| lower.contains(token)) {
            continue;
        }
        let generates = model
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
            .is_some_and(|methods| {
                methods
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|method| method == "generateContent")
            });
        if !generates {
            continue;
        }
        rows.push(DiscoveredModel {
            provider: "google".to_string(),
            id: id.clone(),
            display_name: model
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(&id)
                .to_string(),
            class: None,
            context_window: model.get("inputTokenLimit").and_then(Value::as_u64),
            max_output_tokens: model.get("outputTokenLimit").and_then(Value::as_u64),
            effort_levels: Vec::new(),
            speed_tiers: Vec::new(),
            capabilities: Vec::new(),
            released: 0,
            prominence: u32::try_from(index).unwrap_or(u32::MAX),
            source: source.to_string(),
            api_key_only: true,
            wire: None,
            unlisted_since: None,
        });
    }
    rows
}

/// Translate the CLI list into the existing catalog's release/effort fold.
/// The CLI is authoritative for ids even when the shipped table is older.
pub fn antigravity_cli_rows(cli: &api::Antigravity) -> Result<Vec<DiscoveredModel>, String> {
    let models: serde_json::Map<_, _> = cli.models()?.into_iter()
        .map(|(id, name)| (id, json!({"displayName": name}))).collect();
    let rows = antigravity_rows(&json!({"models": models}), ANTIGRAVITY_SOURCE);
    if rows.is_empty() {
        return Err(format!("{} listed no Gemini models", api::Antigravity::model_source()));
    }
    Ok(rows)
}

fn antigravity_models() -> SourceAnswer {
    let row = row(ANTIGRAVITY_SOURCE);
    if !(row.configured)() {
        return Err(row.miss(api::CredentialMiss::Absent));
    }
    let source = row.key.to_owned();
    let cli = api::Antigravity::resolve().map_err(|error| (source.clone(), Fault::api(&error)))?;
    let rows = antigravity_cli_rows(&cli).map_err(|error| (source.clone(), Fault::unknown(error)))?;
    Ok(live_answer(source, |_| rows))
}

/// Where xAI lists models — under `XAI_BASE_URL` when one is configured, the
/// same base the xAI client speaks to.
fn xai_models_url() -> String {
    format!("{}/models", api::read_xai_base_url().trim_end_matches('/'))
}

/// xAI's list, asked with the one xAI credential resolution the client uses —
/// the API key, else the Grok CLI's login (t-6248, C5).
fn xai_models() -> SourceAnswer {
    let row = row(XAI_SOURCE);
    let credential = api::resolve_xai_credential().map_err(|miss| row.miss(miss))?;
    bearer_models(row, credential.bearer)
}

/// Kimi Code's catalog, asked with the Kimi Code CLI's login — read, never
/// refreshed.
fn kimi_code_models() -> SourceAnswer {
    let row = row(KIMI_CODE_SOURCE);
    let session = api::kimi_code_session().map_err(|miss| row.miss(miss))?;
    bearer_models(row, session.bearer)
}

/// `GET <the row's list URL>` with a bearer, answered the OpenAI-compatible
/// way (`{"data": [{"id", "created"}]}`). A refusal says the row's own words
/// when it spells one ([`Source::refused`]); the bearer never reaches a
/// report line.
fn bearer_models(row: &'static Source, bearer: String) -> SourceAnswer {
    let url = (row.models_url)();
    let (status, body) = api::sync_bridge::run_blocking(async move {
        let client = api::sync_bridge::http_client().map_err(|error| Fault::transport(&error))?;
        let response = client
            .get(&url)
            .timeout(HTTP_TIMEOUT)
            .bearer_auth(bearer)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|error| Fault::transport(&error))?;
        let status = response.status();
        let text = body_after(response, status).await?;
        Ok::<_, Fault>((status, text))
    })
    .map_err(|fault| (row.key.to_string(), fault))?;
    if !status.is_success() {
        return Err((row.key.to_string(), Fault::http(status, row.refused(&status.to_string(), &body))));
    }
    let parsed: Value =
        serde_json::from_str(&body).map_err(|error| (row.key.to_string(), Fault::unknown(error.to_string())))?;
    Ok(live_answer(row.key.to_string(), |source| {
        openai_compatible_rows(&parsed, row.provider, source)
    }))
}

/// Rows from an OpenAI-compatible `GET /models` document for `provider`: every
/// `data[].id`, in the provider's order, dated from `created` (Unix seconds)
/// when it carries one.
#[must_use]
pub fn openai_compatible_rows(document: &Value, provider: &str, source: &str) -> Vec<DiscoveredModel> {
    let Some(data) = document.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (index, model) in data.iter().enumerate() {
        let Some(id) = model.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        rows.push(DiscoveredModel {
            provider: provider.to_string(),
            id: id.to_string(),
            display_name: model
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id)
                .to_string(),
            released: model
                .get("created")
                .and_then(Value::as_i64)
                .map_or(0, unix_date_ordinal),
            prominence: u32::try_from(index).unwrap_or(u32::MAX),
            source: source.to_string(),
            ..Default::default()
        });
    }
    rows
}

/// Unix seconds → `YYYYMMDD`; `0` for a time before 1970.
fn unix_date_ordinal(secs: i64) -> u64 {
    if secs < 0 {
        return 0;
    }
    let (year, month, day) = core_types::date::civil_from_unix_days(secs.div_euclid(86_400));
    u64::try_from(year)
        .ok()
        .map_or(0, |year| year * 10_000 + u64::from(month) * 100 + u64::from(day))
}

/// The reasoning-tier suffixes the Antigravity registry folds into a model id,
/// longest first so `-extra-low` is not read as `-low` and `-xhigh` not as
/// `-high`.
const ANTIGRAVITY_TIERS: [(&str, &str); 8] = [
    ("-extra-high", "xhigh"),
    ("-extra-low", "extra-low"),
    ("-tiered", "tiered"),
    ("-medium", "medium"),
    ("-xhigh", "xhigh"),
    ("-high", "high"),
    ("-low", "low"),
    ("-max", "max"),
];

/// A Gemini release may start with a name or a version. An agent id is
/// only a wire alias: its display label must name the release it serves.
fn is_gemini_release(id: &str) -> bool {
    !id.ends_with("-agent") && id.strip_prefix("gemini-").is_some_and(|rest| {
        rest.split(['-', '.']).all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric()))
    })
}

fn split_antigravity_tier(lower: &str) -> Option<(&'static str, String)> {
    ANTIGRAVITY_TIERS.iter().find_map(|(suffix, tier)| {
        lower
            .strip_suffix(suffix)
            .filter(|base| is_gemini_release(base))
            .map(|base| (*tier, base.to_string()))
    })
}

/// The tier labels a registry display name ends in, and the rung each names.
/// A label is the only place the registry spells the rung of an id that
/// carries none in itself: `gemini-pro-agent` is `Gemini 3.1 Pro (High)`.
const ANTIGRAVITY_TIER_LABELS: [(&str, &str); 7] = [
    ("Extra High", "xhigh"),
    ("Extra Low", "low"),
    ("XHigh", "xhigh"),
    ("Medium", "medium"),
    ("High", "high"),
    ("Low", "low"),
    ("Max", "max"),
];

/// The same case-insensitive suffix determines both the visible name and
/// the effort of a wire id with no tier of its own.
fn split_tier_label(name: &str) -> (&str, Option<&'static str>) {
    let trimmed = name.trim();
    let Some((base, suffix)) = trimmed.strip_suffix(')').and_then(|text| text.rsplit_once('(')) else {
        return (trimmed, None);
    };
    ANTIGRAVITY_TIER_LABELS.iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(suffix))
        .map_or((trimmed, None), |(_, rung)| (base.trim_end(), Some(*rung)))
}

/// A release id spelled from its registry name.
fn release_id_from_name(name: &str) -> Option<String> {
    let id = name.split_whitespace().collect::<Vec<_>>().join("-").to_ascii_lowercase();
    is_gemini_release(&id).then_some(id)
}

/// One release's tier rungs: `tier` → (wire id, its registry entry).
type TierIds<'a> = HashMap<&'static str, (String, &'a Value)>;

/// One release as the registry's entries fold into it: the rungs its tiered
/// ids name, and the rungs the labels of its untiered ids name.
struct Release<'a> {
    id: String,
    tiers: TierIds<'a>,
    labelled: TierIds<'a>,
}

impl<'a> Release<'a> {
    /// The release's place in `releases`, added when it is not there yet.
    fn at(releases: &mut Vec<Self>, id: String) -> usize {
        releases.iter().position(|release| release.id == id).unwrap_or_else(|| {
            releases.push(Self {
                id,
                tiers: HashMap::new(),
                labelled: HashMap::new(),
            });
            releases.len() - 1
        })
    }

    /// Every entry of the release, the strongest rung first — on one rung,
    /// the tiered id before the labelled one.
    fn entries(&self) -> impl Iterator<Item = &(String, &'a Value)> + '_ {
        ["max", "xhigh", "high", "tiered", "medium", "low", "extra-low"]
            .into_iter()
            .flat_map(|rung| self.tiers.get(rung).into_iter().chain(self.labelled.get(rung)))
    }

    /// The registry's name for the release, without a tier label.
    fn name(&self) -> Option<&str> {
        self.entries()
            .filter_map(|(_, entry)| entry.get("displayName").and_then(Value::as_str))
            .map(|name| split_tier_label(name).0)
            .find(|name| !name.is_empty())
    }

    /// The wire map an effort resolves through: the tiered ids' rungs, a
    /// labelled id where no tiered id names the rung, and the `-tiered` id
    /// alone for a release that publishes nothing else. Explicit tier ids
    /// win over a `-tiered` id when a release publishes both (they are the
    /// proven path); `-extra-low` is the low rung and `-low` then the medium.
    fn wire(&self) -> Option<Value> {
        let pick = |tier: &str| self.tiers.get(tier).map(|(wire, _)| wire.clone());
        let label = |rung: &str| self.labelled.get(rung).map(|(wire, _)| wire.clone());
        let rungs = [
            ("low", pick("extra-low").or_else(|| pick("low")).or_else(|| label("low"))),
            (
                "medium",
                pick("medium")
                    .or_else(|| pick("extra-low").and_then(|_| pick("low")))
                    .or_else(|| label("medium")),
            ),
            ("high", pick("high").or_else(|| label("high"))),
            ("xhigh", pick("xhigh").or_else(|| label("xhigh"))),
            ("max", pick("max").or_else(|| label("max"))),
        ];
        if rungs.iter().all(|(_, wire)| wire.is_none()) {
            return pick("tiered").map(Value::String);
        }
        Some(Value::Object(
            rungs
                .into_iter()
                .filter_map(|(rung, wire)| Some((rung.to_string(), Value::String(wire?))))
                .collect(),
        ))
    }
}

/// One registry release as a discovered row.
fn registry_row(id: String, display_name: String, entry: &Value, wire: Value, source: &str) -> DiscoveredModel {
    let effort_levels = wire
        .as_object()
        .map(|rungs| {
            ["low", "medium", "high", "xhigh", "max"]
                .into_iter()
                .filter(|rung| rungs.contains_key(*rung))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    DiscoveredModel {
        provider: "google".to_string(),
        id,
        display_name,
        class: None,
        context_window: entry.get("maxTokens").and_then(Value::as_u64),
        max_output_tokens: entry.get("maxOutputTokens").and_then(Value::as_u64),
        effort_levels,
        speed_tiers: Vec::new(),
        capabilities: Vec::new(),
        released: 0,
        prominence: 0,
        source: source.to_string(),
        api_key_only: false,
        wire: Some(wire),
        unlisted_since: None,
    }
}

/// Rows from an Antigravity `fetchAvailableModels` document — the Google
/// login's whole list (t-71998): the tiered Gemini ids folded back into one
/// selection id per release, each carrying the wire map the request path
/// resolves an effort through. An id with no tier of its own joins the
/// release its display label names, on the rung the label names
/// (`gemini-pro-agent`, `Gemini 3.1 Pro (High)`, is 3.1 Pro's high), or
/// founds that release when no tiered id did. A public, untiered Gemini id
/// stands on its own unless it is an alias for a shipped release.
#[must_use]
pub fn antigravity_rows(document: &Value, source: &str) -> Vec<DiscoveredModel> {
    let Some(models) = document.get("models").and_then(Value::as_object) else {
        return Vec::new();
    };
    let shipped = shipped_canonicals("google");
    let known = |id: &str| shipped.iter().any(|shipped| shipped.eq_ignore_ascii_case(id));
    let mut releases: Vec<Release<'_>> = Vec::new();
    let mut labelled = Vec::new();
    let mut own_names = Vec::new();
    for (wire_id, entry) in models {
        let foreign = entry
            .get("modelProvider")
            .and_then(Value::as_str)
            .is_some_and(|provider| provider != "MODEL_PROVIDER_GOOGLE");
        if foreign || entry.get("isInternal").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let lower = wire_id.to_ascii_lowercase();
        if lower.starts_with("chat_") || lower.starts_with("tab_") || lower.starts_with("rev") {
            continue;
        }
        let (name, label) = split_tier_label(entry.get("displayName").and_then(Value::as_str).unwrap_or_default());
        if let Some((tier, base)) = split_antigravity_tier(&lower) {
            let at = Release::at(&mut releases, base);
            releases[at].tiers.entry(tier).or_insert((wire_id.clone(), entry));
        } else if let Some(rung) = label {
            labelled.push((wire_id, entry, name, rung));
        } else if known(&lower) || (is_gemini_release(&lower)
            && !name.is_empty()
            && !release_id_from_name(name).is_some_and(|id| known(&id)))
        {
            own_names.push((wire_id, entry, name));
        }
    }
    for (wire_id, entry, name, rung) in labelled {
        let named = releases.iter().position(|release| release.name().is_some_and(|base| base.eq_ignore_ascii_case(name)));
        let Some(at) = named.or_else(|| release_id_from_name(name).map(|id| Release::at(&mut releases, id))) else {
            continue;
        };
        releases[at].labelled.entry(rung).or_insert((wire_id.clone(), entry));
    }
    let mut rows: Vec<DiscoveredModel> = releases
        .iter()
        .filter_map(|release| {
            let name = match release.name() {
                Some(name) => name.to_string(),
                // The registry also serves standalone `-tiered` ids without names.
                None if known(&release.id) || release.tiers.contains_key("tiered") => {
                    api::display_name_from_id(api::ProviderKind::Google, &release.id)
                }
                None => return None,
            };
            let wire = release.wire()?;
            let (_, entry) = release.entries().next()?;
            Some(registry_row(release.id.clone(), name, entry, wire, source))
        })
        .collect();
    for (wire_id, entry, name) in own_names {
        if rows.iter().any(|row| row.id.eq_ignore_ascii_case(wire_id)) {
            continue;
        }
        let name = if name.is_empty() {
            api::display_name_from_id(api::ProviderKind::Google, wire_id)
        } else {
            name.to_string()
        };
        rows.push(registry_row(wire_id.clone(), name, entry, json!(wire_id), source));
    }
    for (index, row) in rows.iter_mut().enumerate() {
        row.prominence = u32::try_from(index).unwrap_or(u32::MAX);
    }
    rows
}

// ---------------------------------------------------------------------------
// Families, ranks, and the overlay
// ---------------------------------------------------------------------------

/// The lineup family an id belongs to within its provider — the token a
/// family alias follows (`fable`, `opus`, `sol`, `astra`, `flash-lite`, …):
/// what its catalog row declares, else what the provider's id grammar spells
/// ([`api::family_from_id`]). `None` for a provider whose ids carry no lineup.
#[must_use]
pub fn family_key(provider: &str, id: &str) -> Option<String> {
    let kind = crate::model_catalog::CatalogProvider::from_key(provider)?.kind();
    api::declared_model_family(id).or_else(|| api::family_from_id(kind, id))
}

fn rank(id: &str) -> u32 {
    crate::model_inventory::release_rank_for_model(id)
}

fn provider_key(kind: api::ProviderKind) -> Option<&'static str> {
    match kind {
        api::ProviderKind::Anthropic => Some("anthropic"),
        api::ProviderKind::OpenAi => Some("openai"),
        api::ProviderKind::Google => Some("google"),
        api::ProviderKind::Xai | api::ProviderKind::Ollama => None,
    }
}

/// A discovered row's provider key as the shipped tables spell it.
fn shipped_provider(provider: &str) -> Option<&'static str> {
    provider_key(crate::model_catalog::CatalogProvider::from_key(provider)?.kind())
}

fn class_key(class: api::ModelClass) -> &'static str {
    match class {
        api::ModelClass::Frontier => "frontier",
        api::ModelClass::Balanced => "balanced",
        api::ModelClass::Fast => "fast",
    }
}

/// The shipped catalog's view of a provider: every id it names (aliases and
/// canonicals, lowercase), the head release of each family, and the newest
/// release the provider ships at all.
struct Shipped {
    ids: HashSet<String>,
    /// `(provider, family)` → the highest-ranked shipped canonical of that family.
    heads: HashMap<(&'static str, String), String>,
    /// provider → the highest release rank among its shipped canonicals. A
    /// discovered id from a family the catalog has no head for still has to
    /// clear this: a lineup the catalog retired (`gpt-5.5`, superseded by the
    /// 5.6 line) is not new because a cache still lists it.
    newest: HashMap<&'static str, u32>,
    /// provider → the canonical its shipped `<provider>-latest` pointer names:
    /// the prior for a family the catalog never saw. Read from the shipped
    /// catalog, never the live registry — the overlay repoints that pointer
    /// once published, and a prior that followed it would move under the
    /// next republish.
    pointers: HashMap<&'static str, String>,
}

fn shipped() -> Shipped {
    let mut ids = HashSet::new();
    let mut heads: HashMap<(&'static str, String), String> = HashMap::new();
    let mut newest: HashMap<&'static str, u32> = HashMap::new();
    let mut pointers: HashMap<&'static str, String> = HashMap::new();
    for entry in api::builtin_provider_catalog() {
        ids.insert(entry.alias.to_ascii_lowercase());
        ids.insert(entry.canonical_model_id.to_ascii_lowercase());
        let Some(provider) = provider_key(entry.provider) else {
            continue;
        };
        if entry.alias.to_ascii_lowercase().ends_with(PROVIDER_POINTER_SUFFIX) {
            pointers.insert(provider, entry.canonical_model_id.to_string());
        }
        let canonical_rank = rank(entry.canonical_model_id);
        newest
            .entry(provider)
            .and_modify(|best| *best = (*best).max(canonical_rank))
            .or_insert(canonical_rank);
        let Some(family) = family_key(provider, entry.canonical_model_id) else {
            continue;
        };
        let canonical = entry.canonical_model_id.to_string();
        heads
            .entry((provider, family))
            .and_modify(|head| {
                if rank(&canonical) > rank(head) {
                    head.clone_from(&canonical);
                }
            })
            .or_insert(canonical);
    }
    Shipped { ids, heads, newest, pointers }
}

/// Newer-first ordering key: version rank, then release date, then the
/// provider's own prominence (lower is more prominent).
fn recency(model: &DiscoveredModel) -> (u32, u64, std::cmp::Reverse<u32>) {
    (rank(&model.id), model.released, std::cmp::Reverse(model.prominence))
}

/// What a provider pointer naming `pointer_family` may move to: no release of
/// a family the shipped ladder (`demotes_to`) puts below it, however many
/// rungs down. A newer release down there is a smaller model, not a newer
/// default. `None` (a family alias, which stays inside its own family) admits
/// every release.
fn not_below_the_pointer(provider: &'static str, pointer_family: Option<&str>) -> impl Fn(&&DiscoveredModel) -> bool {
    let below = pointer_family.map(|family| families_below(provider, family)).unwrap_or_default();
    move |model| family_key(provider, &model.id).is_none_or(|own| !below.contains(&own))
}

/// Every family the shipped ladder (`demotes_to`) puts below `family`.
fn families_below(provider: &str, family: &str) -> HashSet<String> {
    let catalog = api::builtin_provider_catalog();
    let of_provider = |entry: &&api::ProviderCatalogEntry| provider_key(entry.provider) == Some(provider);
    let rung_below = |rung: &str| {
        let to = catalog
            .iter()
            .filter(of_provider)
            .filter(|entry| family_key(provider, entry.canonical_model_id).as_deref() == Some(rung))
            .find_map(|entry| entry.demotes_to)?;
        let alias = catalog.iter().filter(of_provider).find(|entry| entry.alias.eq_ignore_ascii_case(to))?;
        family_key(provider, alias.canonical_model_id)
    };
    let mut below = HashSet::new();
    let mut rung = rung_below(family);
    while let Some(next) = rung {
        if next == family || !below.insert(next.clone()) {
            break;
        }
        rung = rung_below(&next);
    }
    below
}

/// Ids the shipped catalog does not carry and that are at least as recent as
/// their family's shipped head — the rows worth showing and routing to.
#[must_use]
pub fn new_models(catalog: &DiscoveredCatalog) -> Vec<DiscoveredModel> {
    let shipped = shipped();
    let mut seen = HashSet::new();
    let mut rows: Vec<DiscoveredModel> = catalog
        .models
        .iter()
        .filter(|model| {
            let lower = model.id.to_ascii_lowercase();
            if shipped.ids.contains(&lower) || !seen.insert((model.provider.clone(), lower)) {
                return false;
            }
            let Some(family) = family_key(&model.provider, &model.id) else {
                return false;
            };
            let model_rank = rank(&model.id);
            if model_rank == 0 {
                return false;
            }
            let Some(provider) = shipped_provider(&model.provider) else {
                return false;
            };
            // Same family, same release number as the shipped head: the
            // same release under another name (`gemini-3.1-pro` beside the
            // shipped `gemini-3.1-pro-preview`, whose wire already reaches
            // it), not a new one. Only a higher number is news.
            match shipped.heads.get(&(provider, family)) {
                Some(head) => model_rank > rank(head),
                None => shipped
                    .newest
                    .get(provider)
                    .is_none_or(|best| model_rank >= *best),
            }
        })
        .cloned()
        .collect();
    rows.sort_by(|left, right| {
        left.provider
            .cmp(&right.provider)
            .then_with(|| recency(right).cmp(&recency(left)))
    });
    rows
}

/// The discovered rows a catalog lists beside the shipped ones: the news
/// ([`new_models`]), and under the Google login every release its registry
/// serves that the shipped catalog does not carry — the registry's own name
/// for a shipped release (`gemini-3.1-pro`) is no news, and still the name a
/// pick is made by (t-71998).
#[must_use]
pub fn listed_models(catalog: &DiscoveredCatalog) -> Vec<DiscoveredModel> {
    let mut rows = new_models(catalog);
    if registry_decides(catalog) {
        let shipped = shipped();
        for model in catalog.models.iter().filter(|model| same_source(&model.source, ANTIGRAVITY_SOURCE)) {
            let named = rows
                .iter()
                .any(|row| row.provider == model.provider && row.id.eq_ignore_ascii_case(&model.id));
            if !named && !shipped.ids.contains(&model.id.to_ascii_lowercase()) {
                rows.push(model.clone());
            }
        }
    }
    rows
}

/// The discovered difference under `policy`.
#[must_use]
pub fn overlay(catalog: &DiscoveredCatalog, policy: UpdatePolicy) -> Overlay {
    if policy == UpdatePolicy::Pinned {
        return Overlay::default();
    }
    let fresh = new_models(catalog);
    let shipped = shipped();
    let mut models = Vec::new();
    let mut aliases = Vec::new();
    for model in &fresh {
        push_release(&shipped, model, catalog.fetched_at, &mut models, &mut aliases);
    }

    // Under the Google login a Gemini alias lands only on a release the
    // registry serves (t-71998).
    let list = GoogleList::of(catalog);
    let targets: Vec<DiscoveredModel> = fresh.iter().filter(|model| list.admits(model)).cloned().collect();
    let mut moves = family_alias_moves(&targets, policy);
    let orphaned = follow_withdrawn_aliases(catalog, &fresh, &list, policy, &mut moves, &mut models, &mut aliases);
    restate_registry_rows(catalog, &list, &shipped, &mut models, &mut aliases);
    aliases.extend(moves.rows);
    let alias_updates = moves.updates;
    let alias_candidates = moves.candidates;

    let json = (!models.is_empty() || !aliases.is_empty())
        .then(|| serde_json::to_string(&json!({ "models": models, "aliases": aliases })).ok())
        .flatten();
    Overlay {
        json,
        new_models: fresh,
        alias_updates,
        alias_candidates,
        orphaned,
    }
}

/// The release that speaks for `model` where the provider was silent: the
/// newest of its family with a shipped row, from the family's alias `head` up
/// to `model`. The head alone can be a generation behind: `opus` names
/// `claude-opus-5`, and the API takes `claude-opus-5-6` as it takes
/// `claude-opus-5-5` (thinking stays on and is bound to the turns before it).
fn nearest_described(model: &DiscoveredModel, head: &str) -> String {
    let family = family_key(&model.provider, &model.id);
    let between = rank(head)..=rank(&model.id);
    shipped_rows()
        .iter()
        .filter(|row| row.provider == model.provider)
        .flat_map(|row| &row.ids)
        .filter(|id| between.contains(&rank(id)) && family_key(&model.provider, id) == family)
        .max_by_key(|id| rank(id))
        .cloned()
        .unwrap_or_else(|| head.to_string())
}

/// A release no shipped alias names, as its row and its own name.
fn push_release(
    shipped: &Shipped,
    model: &DiscoveredModel,
    fetched_at: u64,
    models: &mut Vec<Value>,
    aliases: &mut Vec<Value>,
) {
    let family = family_key(&model.provider, &model.id);
    let provider = shipped_provider(&model.provider);
    // No alias names the release, but the model catalog may still have its
    // row: then that row, not the family head's, states what the provider did
    // not. This row goes ahead of the shipped one, so a head's facts copied
    // here would stand in for the release's own (`claude-opus-5-5` lost
    // `thinking_block_binding` once `claude-opus-5` declared a capability).
    let own_row = api::shipped_catalog_describes(&model.id).then(|| model.id.clone());
    let head = own_row.or_else(|| {
        provider
            .zip(family.as_ref())
            .and_then(|(provider, family)| shipped.heads.get(&(provider, family.clone())))
            .map(|head| nearest_described(model, head))
    });
    let prior = head
        .clone()
        .or_else(|| provider.and_then(|provider| shipped.pointers.get(provider).cloned()));
    models.push(discovered_row(model, family.as_deref(), head.as_deref(), prior.as_deref(), fetched_at));
    aliases.push(json!({
        "alias": model.id,
        "canonical": model.id,
        "provider": model.provider,
    }));
}

/// Whether `models` already holds a row naming `id`.
fn published(models: &[Value], id: &str) -> bool {
    models.iter().any(|row| {
        row["ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().filter_map(Value::as_str).any(|named| named.eq_ignore_ascii_case(id)))
    })
}

/// The Google login's list as the overlay reads it (t-71998): once the
/// registry decides, a Gemini alias lands only on a release it serves, and
/// a Gemini alias whose release it does not serve under that name moves.
struct GoogleList<'a> {
    decides: bool,
    /// Every registry row, kept unlisted ones included.
    releases: Vec<&'a DiscoveredModel>,
}

impl<'a> GoogleList<'a> {
    fn of(catalog: &'a DiscoveredCatalog) -> Self {
        Self {
            decides: registry_decides(catalog),
            releases: catalog
                .models
                .iter()
                .filter(|model| same_source(&model.source, ANTIGRAVITY_SOURCE))
                .collect(),
        }
    }

    /// Whether an alias may land on `model`: any release of another
    /// provider, and a Gemini one the registry serves once it decides.
    fn admits(&self, model: &DiscoveredModel) -> bool {
        !self.decides
            || model.provider != row(ANTIGRAVITY_SOURCE).provider
            || (model.unlisted_since.is_none() && same_source(&model.source, ANTIGRAVITY_SOURCE))
    }

    /// Whether the registry decides and serves no release named `id` of
    /// `provider`'s.
    fn left(&self, provider: &str, id: &str) -> bool {
        self.decides
            && provider == row(ANTIGRAVITY_SOURCE).provider
            && !self
                .releases
                .iter()
                .any(|release| release.unlisted_since.is_none() && release.id.eq_ignore_ascii_case(id))
    }
}

/// Under the Google login every release the registry serves is a row, sent
/// under the registry's own tier ids (t-71998): one the shipped catalog does
/// not carry gets its row and its own name, as news does; a shipped one
/// gets the registry's wire, and its name and window where the shipped row
/// states none; and a shipped id the registry serves under another name is
/// sent as that release is, so no rung of it falls on an id the registry
/// does not serve.
fn restate_registry_rows(
    catalog: &DiscoveredCatalog,
    list: &GoogleList<'_>,
    shipped: &Shipped,
    models: &mut Vec<Value>,
    aliases: &mut Vec<Value>,
) {
    if !list.decides {
        return;
    }
    for release in &list.releases {
        if published(models, &release.id) {
            continue;
        }
        if shipped.ids.contains(&release.id.to_ascii_lowercase()) {
            models.push(registry_wire_row(release, &release.id, catalog.fetched_at));
        } else {
            push_release(shipped, release, catalog.fetched_at, models, aliases);
        }
    }
    for id in shipped_canonicals(row(ANTIGRAVITY_SOURCE).provider) {
        let Reach::Renamed(to) = registry_reach(&catalog.models, id) else {
            continue;
        };
        if published(models, id) {
            continue;
        }
        if let Some(release) = list.releases.iter().find(|release| release.id.eq_ignore_ascii_case(&to)) {
            models.push(registry_wire_row(release, id, catalog.fetched_at));
        }
    }
}

/// A wire map the registry gave, on a catalog row, with the road it is for
/// (t-72047): the registry's ids are the Antigravity road's. A Google API key's
/// own list (`google_rows`) names a model as it is, so it gives no wire, and
/// the request over that key takes the selection id.
fn insert_registry_wire(row: &mut Map<String, Value>, wire: &Value) {
    row.insert("wire".to_string(), wire.clone());
    row.insert("wire_route".to_string(), json!(api::WireRoute::Antigravity.key()));
}

/// The registry's word on a shipped `id` it serves: the wire `release` is
/// sent under — and, when `id` is that release, the name and window the
/// registry states where the shipped row states none.
fn registry_wire_row(release: &DiscoveredModel, id: &str, fetched_at: u64) -> Value {
    let mut row = Map::new();
    row.insert("provider".to_string(), json!(release.provider));
    row.insert("ids".to_string(), json!([id]));
    if let Some(wire) = &release.wire {
        insert_registry_wire(&mut row, wire);
    }
    if release.id.eq_ignore_ascii_case(id) {
        let stated = shipped_row(id);
        if let Some(window) = release.context_window.filter(|_| !stated.is_some_and(|row| row.window)) {
            row.insert("context_window".to_string(), json!(window));
        }
        if let Some(max_output) = release.max_output_tokens.filter(|_| !stated.is_some_and(|row| row.max_output)) {
            row.insert("max_output_tokens".to_string(), json!(max_output));
        }
        if !stated.is_some_and(|row| row.name) {
            row.insert("display_name".to_string(), json!(release.display_name));
        }
    }
    row.insert(
        "source".to_string(),
        json!(format!(
            "discovered via {} at {fetched_at}; the registry serves {id} as {}",
            release.source, release.id
        )),
    );
    Value::Object(row)
}

/// Every alias that names a withdrawn shipped release ([`Withdrawn`]) — or,
/// under the Google login, a Gemini release the registry does not serve
/// under that name (t-71998) — and no release itself (a versioned name that
/// names its own release is a pin, and stays; `gemini-3.5-pro`, naming
/// `gemini-3.1-pro-preview`, is its family's): a family alias follows the
/// newest release of its family the lists still name, a provider pointer the
/// newest of its provider short of a rung below its own family — older or
/// newer, the living one is the answer — unless a newer release already
/// moved it. One with nothing to follow is returned, for the catalog to say
/// so. A target the shipped catalog does not carry and that is not news
/// (`fresh`) gets its row here, so the alias does not name an id nothing
/// describes.
fn follow_withdrawn_aliases(
    catalog: &DiscoveredCatalog,
    fresh: &[DiscoveredModel],
    list: &GoogleList<'_>,
    policy: UpdatePolicy,
    moves: &mut AliasMoves,
    models: &mut Vec<Value>,
    aliases: &mut Vec<Value>,
) -> Vec<AliasUpdate> {
    let shipped = shipped();
    let mut orphaned: Vec<AliasUpdate> = Vec::new();
    for entry in api::builtin_provider_catalog() {
        let Some(provider) = provider_key(entry.provider) else {
            continue;
        };
        let pin = rank(entry.alias) > 0 && rank(entry.alias) == rank(entry.canonical_model_id);
        let left = withdrawn_since_in(catalog, entry.canonical_model_id).is_some()
            || list.left(provider, entry.canonical_model_id);
        if pin || !left {
            continue;
        }
        let names_it = |update: &AliasUpdate| update.alias.eq_ignore_ascii_case(entry.alias);
        if moves.updates.iter().any(names_it)
            || moves.candidates.iter().any(names_it)
            || orphaned.iter().any(names_it)
        {
            continue;
        }
        let is_pointer = entry.alias.to_ascii_lowercase().ends_with(PROVIDER_POINTER_SUFFIX);
        let family = family_key(provider, entry.canonical_model_id);
        let living = catalog
            .models
            .iter()
            .filter(|model| model.provider == provider && model.unlisted_since.is_none())
            .filter(|model| withdrawn_since_in(catalog, &model.id).is_none() && list.admits(model))
            .filter(|model| is_pointer || family.is_some() && family_key(provider, &model.id) == family)
            .filter(not_below_the_pointer(provider, family.as_deref().filter(|_| is_pointer)))
            .max_by_key(|model| recency(model));
        let Some(living) = living else {
            orphaned.push(AliasUpdate {
                provider: provider.to_string(),
                alias: entry.alias.to_string(),
                from: entry.canonical_model_id.to_string(),
                to: String::new(),
            });
            continue;
        };
        let described = shipped.ids.contains(&living.id.to_ascii_lowercase())
            || fresh.iter().any(|model| model.id.eq_ignore_ascii_case(&living.id))
            || published(models, &living.id);
        if !described && policy == UpdatePolicy::Auto {
            push_release(&shipped, living, catalog.fetched_at, models, aliases);
        }
        moves.record(policy, entry.alias, provider, entry.canonical_model_id, living, Some(entry));
    }
    orphaned
}

/// One discovered release as a catalog row: what the source said, and — for
/// what it did not say — what its family head declares, or the provider's
/// shipped pointer for a family the catalog has never seen (`prior`). The
/// facts the rules read (`family`, `effort_levels`, `speed_tiers`,
/// `capabilities`) travel on the row, so a release the binary predates is as
/// capable as the source says without a rebuild.
fn discovered_row(
    model: &DiscoveredModel,
    family: Option<&str>,
    head: Option<&str>,
    prior: Option<&str>,
    fetched_at: u64,
) -> Value {
    // A family's shipped window and class are the best statement about a
    // release the provider did not describe: the GPT cap (user-directed
    // 258k) and Anthropic's 1M/258k split both live in the shipped rows, and
    // a list lowers them but never lifts them.
    let head_window = head.map(api::context_window_for_model);
    let context_window = match (model.context_window, head_window) {
        (Some(discovered), Some(head)) if matches!(model.provider.as_str(), "openai" | "anthropic") => {
            Some(discovered.min(head))
        }
        (Some(discovered), _) => Some(discovered),
        (None, head) => head,
    };
    let class = model
        .class
        .clone()
        .or_else(|| head.and_then(api::declared_model_class).map(|class| class_key(class).to_string()));
    let effort_levels = if model.effort_levels.is_empty() {
        prior
            .and_then(api::declared_effort_levels)
            .map(|levels| levels.iter().map(|level| level.key().to_string()).collect::<Vec<_>>())
            .unwrap_or_default()
    } else {
        model.effort_levels.clone()
    };
    let mut capabilities = prior.map(api::declared_capabilities).unwrap_or_default();
    for stated in &model.capabilities {
        if !capabilities.contains(stated) {
            capabilities.push(stated.clone());
        }
    }

    let mut row = Map::new();
    row.insert("provider".to_string(), json!(model.provider));
    row.insert("ids".to_string(), json!([model.id]));
    if let Some(window) = context_window {
        row.insert("context_window".to_string(), json!(window));
    }
    if let Some(max_output) = model.max_output_tokens {
        row.insert("max_output_tokens".to_string(), json!(max_output));
    }
    if let Some(class) = class {
        row.insert("class".to_string(), json!(class));
    }
    if let Some(wire) = &model.wire {
        insert_registry_wire(&mut row, wire);
    }
    if let Some(family) = family {
        row.insert("family".to_string(), json!(family));
    }
    row.insert("display_name".to_string(), json!(model.display_name));
    if !effort_levels.is_empty() {
        row.insert("effort_levels".to_string(), json!(effort_levels));
    }
    if !model.speed_tiers.is_empty() {
        row.insert("speed_tiers".to_string(), json!(model.speed_tiers));
    }
    if !capabilities.is_empty() {
        row.insert("capabilities".to_string(), json!(capabilities));
    }
    row.insert(
        "source".to_string(),
        json!(format!(
            "discovered via {} at {}{}",
            model.source,
            fetched_at,
            prior
                .map(|prior| format!("; undeclared facts inherited from {prior}"))
                .unwrap_or_default()
        )),
    );
    Value::Object(row)
}

/// Where the family aliases go once the discovered rows are known.
struct AliasMoves {
    /// Alias rows for the overlay (policy `auto` only).
    rows: Vec<Value>,
    updates: Vec<AliasUpdate>,
    candidates: Vec<AliasUpdate>,
}

/// A provider pointer (`openai-latest`, `claude-latest`): the alias that names
/// the provider's newest release, from any family but one the ladder
/// (`demotes_to`) puts below the family it names.
const PROVIDER_POINTER_SUFFIX: &str = "-latest";

/// The token a provider's family aliases may be spelled behind
/// (`claude-opus`, `gemini-flash`); OpenAI aliases are bare (`sol`).
fn alias_prefix(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("claude"),
        "google" => Some("gemini"),
        _ => None,
    }
}

/// Where the shipped aliases go once the discovered rows are known, and the
/// aliases a family the catalog has never seen is given — carried as override
/// rows under `auto`, reported under `notify`, ignored under `pinned`.
///
/// - A family alias (`fable`, `sol`, `gemini-flash`) follows the newest
///   discovered release of its family. It keeps its shipped duties
///   (`orchestration_rank`, `demotes_to`): a new release changes what the name
///   resolves to, not what the name is for.
/// - A provider pointer (`openai-latest`) follows the provider's newest
///   release across families, so a new generation heads the provider the day
///   it is discovered (GPT-6 astra after the 5.6 line) — never a release of a
///   family the ladder (`demotes_to`) puts below the one it names.
/// - A new family gets the aliases its provider's grammar gives every family:
///   the codename (`astra`), the prefixed spelling where the provider uses one
///   (`claude-nova`), and for OpenAI the versioned lineup name (`gpt-6`) that
///   pins the generation the way `gpt-5.6` does.
impl AliasMoves {
    /// One alias landing on `to`: an override row (with the duties it keeps)
    /// under `auto`, a candidate under `notify`, nothing under `pinned`.
    fn record(
        &mut self,
        policy: UpdatePolicy,
        alias: &str,
        provider: &str,
        from: &str,
        to: &DiscoveredModel,
        duties: Option<&api::ProviderCatalogEntry>,
    ) {
        let update = AliasUpdate {
            provider: provider.to_string(),
            alias: alias.to_string(),
            from: from.to_string(),
            to: to.id.clone(),
        };
        match policy {
            UpdatePolicy::Auto => {
                let mut row = Map::new();
                row.insert("alias".to_string(), json!(alias));
                row.insert("canonical".to_string(), json!(to.id));
                row.insert("provider".to_string(), json!(provider));
                if let Some(orchestration_rank) = duties.and_then(|entry| entry.orchestration_rank) {
                    row.insert("orchestration_rank".to_string(), json!(orchestration_rank));
                }
                if let Some(demotes_to) = duties.and_then(|entry| entry.demotes_to) {
                    row.insert("demotes_to".to_string(), json!(demotes_to));
                }
                self.rows.push(Value::Object(row));
                self.updates.push(update);
            }
            UpdatePolicy::Notify => self.candidates.push(update),
            UpdatePolicy::Pinned => {}
        }
    }
}

fn family_alias_moves(fresh: &[DiscoveredModel], policy: UpdatePolicy) -> AliasMoves {
    let mut moves = AliasMoves {
        rows: Vec::new(),
        updates: Vec::new(),
        candidates: Vec::new(),
    };
    let mut shipped_families: Vec<(&'static str, String)> = Vec::new();
    for entry in api::builtin_provider_catalog() {
        let Some(provider) = provider_key(entry.provider) else {
            continue;
        };
        let Some(family) = family_key(provider, entry.canonical_model_id) else {
            continue;
        };
        // A versioned name is a pin, not a family pointer: `gemini-3.6-flash`
        // must keep meaning 3.6 the day 3.7 appears, and `claude-opus-4-8`
        // stays 4.8. Only names with no release in them (`gemini-flash`,
        // `google-latest`, `fable`, `opus[1m]`) follow a newer release.
        if rank(entry.alias) > 0 {
            continue;
        }
        let bare = entry.alias.split('[').next().unwrap_or(entry.alias);
        if bare.eq_ignore_ascii_case(&family)
            || alias_prefix(provider).is_some_and(|prefix| bare.eq_ignore_ascii_case(&format!("{prefix}-{family}")))
        {
            shipped_families.push((provider, family.clone()));
        }
        let is_pointer = entry.alias.to_ascii_lowercase().ends_with(PROVIDER_POINTER_SUFFIX);
        let current_rank = rank(entry.canonical_model_id);
        let Some(newest) = fresh
            .iter()
            .filter(|model| model.provider == provider)
            .filter(|model| is_pointer || family_key(provider, &model.id).as_deref() == Some(family.as_str()))
            .filter(not_below_the_pointer(provider, is_pointer.then_some(family.as_str())))
            .max_by_key(|model| recency(model))
        else {
            continue;
        };
        if rank(&newest.id) <= current_rank || newest.id.eq_ignore_ascii_case(entry.canonical_model_id) {
            continue;
        }
        moves.record(policy, entry.alias, provider, entry.canonical_model_id, newest, Some(entry));
    }
    mint_new_family_aliases(fresh, &shipped_families, policy, &mut moves);
    moves
}

/// Families the shipped catalog has never named get one set of aliases each,
/// on the family's newest release: the codename, the provider's prefixed
/// spelling where it uses one, and for OpenAI the versioned lineup name.
fn mint_new_family_aliases(
    fresh: &[DiscoveredModel],
    shipped_families: &[(&'static str, String)],
    policy: UpdatePolicy,
    moves: &mut AliasMoves,
) {
    let mut minted: Vec<(String, String)> = Vec::new();
    for model in fresh {
        let Some(family) = family_key(&model.provider, &model.id) else {
            continue;
        };
        let provider = model.provider.as_str();
        // A codename-less id (`gpt-6`) keys on its lineup word, and that word
        // is the lineup's own alias (`gpt`), never a family to mint. Decided
        // by the id grammar, not the registry: once a minted alias is
        // published it is a registered OpenAI name, and a registry test would
        // stop minting it on the next publish — erasing it.
        let lineup_word = api::is_openai_lineup_word(&family);
        if lineup_word
            || shipped_families.iter().any(|(p, f)| *p == provider && f.eq_ignore_ascii_case(&family))
            || minted.iter().any(|(p, f)| p == provider && f.eq_ignore_ascii_case(&family))
        {
            continue;
        }
        let Some(newest) = fresh
            .iter()
            .filter(|candidate| candidate.provider == provider)
            .filter(|candidate| family_key(provider, &candidate.id).as_deref() == Some(family.as_str()))
            .max_by_key(|candidate| recency(candidate))
        else {
            continue;
        };
        minted.push((provider.to_string(), family.clone()));
        moves.record(policy, &family, provider, "", newest, None);
        if let Some(prefix) = alias_prefix(provider) {
            moves.record(policy, &format!("{prefix}-{family}"), provider, "", newest, None);
        }
        if provider == "openai" {
            // `gpt-6-astra` minus its codename is `gpt-6`, the versioned lineup
            // name; a codename-less id has nothing left to mint.
            let lower = newest.id.to_ascii_lowercase();
            let versioned = lower
                .split('-')
                .filter(|token| !token.eq_ignore_ascii_case(&family))
                .collect::<Vec<_>>()
                .join("-");
            if versioned != lower && rank(&versioned) > 0 {
                moves.record(policy, &versioned, provider, "", newest, None);
            }
        }
    }
}

/// `{"<id>": "<ceiling>"}` for the discovered ids that declare one, in the
/// shape `api::MODEL_EFFORT_CEILINGS_ENV` reads. Shipped ids are left to the
/// shipped rules.
#[must_use]
pub fn effort_ceilings_json(catalog: &DiscoveredCatalog, policy: UpdatePolicy) -> Option<String> {
    if policy == UpdatePolicy::Pinned {
        return None;
    }
    let mut ceilings = Map::new();
    for model in listed_models(catalog) {
        if let Some(ceiling) = model.effort_ceiling() {
            ceilings.insert(model.id.clone(), json!(ceiling));
        }
    }
    (!ceilings.is_empty())
        .then(|| serde_json::to_string(&Value::Object(ceilings)).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{
        anthropic_rows, antigravity_rows, codex_cache_rows, drop_api_key_duplicates,
        effort_ceilings_json, family_key, google_rows, new_models, overlay, DiscoveredCatalog,
        DiscoveredModel, UpdatePolicy,
    };
    use serde_json::{json, Value};
    use std::collections::{HashMap, HashSet};

    /// t-148834: a list decides a provider's shipped rows while one comes —
    /// none comes for a provider no source lists, nor for one a credential
    /// no source asks with reaches; one no credential reaches lists nothing;
    /// one that has not answered yet is a list still coming, and an answer
    /// names what it lists.
    #[test]
    fn a_list_decides_the_shipped_rows_while_one_comes() {
        use super::{lists_shipped, lists_shipped_when, provider_answered, FailureKind, SourceReport};
        use api::ProviderKind::{Anthropic, Google, OpenAi, Xai};
        let report = |provider: &str, source: &str, ok: bool, failure: Option<FailureKind>| SourceReport {
            provider: provider.to_string(),
            source: source.to_string(),
            ok,
            failure_kind: failure.map(|kind| kind.key().to_string()).unwrap_or_default(),
            ..SourceReport::default()
        };
        let none = DiscoveredCatalog::default();
        assert_eq!(provider_answered(&none, Anthropic), Some(false), "nothing asked yet: a list is coming");
        assert_eq!(lists_shipped(&none, Anthropic, "any"), Some(false));
        assert_eq!(provider_answered(&none, Xai), None, "no source lists xAI's shipped rows");

        let catalog = DiscoveredCatalog {
            reports: vec![
                report("openai", super::OPENAI_SOURCE, false, Some(FailureKind::NoCredentials)),
                report("google", super::GOOGLE_API_SOURCE, true, None),
                report("google", super::ANTIGRAVITY_SOURCE, false, Some(FailureKind::NoCredentials)),
                report("anthropic", super::ANTHROPIC_SOURCE, false, Some(FailureKind::Network)),
            ],
            models: vec![model("google", "gemini-listed", 0)],
            ..DiscoveredCatalog::default()
        };
        assert_eq!(lists_shipped_when(&catalog, OpenAi, "any", || true), None, "an API key no source asks with: no list comes");
        assert_eq!(lists_shipped_when(&catalog, OpenAi, "any", || false), Some(false), "no credential: nothing is listed");
        assert_eq!(provider_answered(&catalog, OpenAi), Some(true), "no source can ask: nothing is coming");
        assert_eq!(lists_shipped(&catalog, Google, "GEMINI-LISTED"), Some(true), "one source answered");
        assert_eq!(lists_shipped(&catalog, Google, "gemini-unnamed"), Some(false));
        assert_eq!(provider_answered(&catalog, Anthropic), Some(false), "a failed ask is a list still coming");
        let bare = DiscoveredCatalog {
            reports: vec![report("anthropic", super::ANTHROPIC_SOURCE, false, Some(FailureKind::NoCredentials))],
            ..DiscoveredCatalog::default()
        };
        assert_eq!(lists_shipped(&bare, Anthropic, "any"), Some(false), "no Anthropic credential: nothing is listed");
        assert_eq!(provider_answered(&bare, Anthropic), Some(true));
    }

    /// t-149288: a skip an older zo cached names no kind, only its `skipped:`
    /// words — it is no credential all the same, so an `OPENAI_API_KEY`
    /// alone still makes the shipped rows the list. A failure with no kind
    /// is not.
    #[test]
    fn a_skip_an_older_zo_cached_without_a_kind_is_no_credential() {
        use super::{lists_shipped_when, SourceReport};
        use api::ProviderKind::OpenAi;
        let cached = |detail: &str| DiscoveredCatalog {
            reports: vec![SourceReport {
                provider: "openai".to_string(),
                source: super::OPENAI_SOURCE.to_string(),
                ok: false,
                detail: detail.to_string(),
                ..SourceReport::default()
            }],
            ..DiscoveredCatalog::default()
        };
        let skipped = cached("skipped: no ChatGPT login");
        assert_eq!(lists_shipped_when(&skipped, OpenAi, "any", || true), None, "an old skip without a kind is no credential");
        let failed = cached("error sending request");
        assert_eq!(lists_shipped_when(&failed, OpenAi, "any", || true), Some(false), "a failure without a kind is a list still coming");
    }

    fn model(provider: &str, id: &str, released: u64) -> DiscoveredModel {
        DiscoveredModel {
            provider: provider.to_string(),
            id: id.to_string(),
            display_name: id.to_string(),
            released,
            source: "test".to_string(),
            ..Default::default()
        }
    }

    fn catalog(models: Vec<DiscoveredModel>) -> DiscoveredCatalog {
        DiscoveredCatalog {
            fetched_at: 1_700_000_000,
            reports: Vec::new(),
            models,
            withdrawn: Vec::new(),
        }
    }

    fn overlay_value(catalog: &DiscoveredCatalog, policy: UpdatePolicy) -> Value {
        serde_json::from_str(&overlay(catalog, policy).json.expect("an overlay")).unwrap()
    }

    /// `claude-opus-5-5` is newer than the `opus` head every shipped alias
    /// names, and the model catalog has its row: the discovered row, which
    /// goes ahead of that one, carries the release's own capabilities.
    #[test]
    fn a_release_with_its_own_catalog_row_keeps_that_rows_capabilities() {
        let catalog = catalog(vec![model("anthropic", "claude-opus-5-5", 20_260_921)]);

        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        let capabilities = value["models"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["ids"][0] == "claude-opus-5-5"))
            .map(|row| row["capabilities"].clone());

        assert!(capabilities.is_some_and(|declared| declared
            .as_array()
            .is_some_and(|facts| facts.contains(&json!("thinking_block_binding")))));
    }

    /// The `opus` and `sonnet` aliases name the generation before the newest
    /// one described. A release after that one is as it is; a release between
    /// the two never gets what came after it.
    #[test]
    fn a_new_release_inherits_from_its_nearest_described_relative() {
        let catalog = catalog(vec![
            model("anthropic", "claude-opus-5-6", 20_261_221),
            model("anthropic", "claude-opus-5-2", 20_260_801),
            model("anthropic", "claude-sonnet-5-6", 20_261_221),
        ]);
        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        for (release, relative) in [
            ("claude-opus-5-6", "claude-opus-5-5"),
            ("claude-opus-5-2", "claude-opus-5"),
            ("claude-sonnet-5-6", "claude-sonnet-5-5"),
        ] {
            let rows = value["models"].as_array().unwrap();
            let row = rows.iter().find(|row| row["ids"][0] == release).expect("the release's row");
            assert_eq!(row["capabilities"], json!(api::declared_capabilities(relative)), "{release}");
        }
    }

    /// What Anthropic's list says of a release is taken over what its relative
    /// would lend it, short of lifting the family's window, and what the list
    /// has no field for is still lent. The first model of a family nobody has
    /// described gets its thinking form from the list too.
    #[test]
    fn what_anthropics_list_states_of_a_release_goes_before_its_relatives_facts() {
        let yes = json!({"supported": true});
        let no = json!({"supported": false});
        let stated = |id: &str, disabled: &Value| {
            json!({
                "id": id, "created_at": "2027-02-01T00:00:00Z",
                "max_input_tokens": 2_000_000, "max_tokens": 192_000,
                "capabilities": {
                    "effort": {"supported": true, "max": yes, "low": yes, "high": yes, "medium": yes, "xhigh": no},
                    "thinking": {"supported": true, "types": {"adaptive": yes, "disabled": disabled, "enabled": no}},
                },
            })
        };
        let list = json!({"data": [stated("claude-haiku-7", &yes), stated("claude-nova-7", &no)]});
        let catalog = catalog(anthropic_rows(&list, "anthropic-api"));
        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        for (id, window, lent) in [("claude-haiku-7", 1_000_000, true), ("claude-nova-7", 2_000_000, false)] {
            let rows = value["models"].as_array().unwrap();
            let row = rows.iter().find(|row| row["ids"][0] == id).expect("the release's row");
            assert_eq!((&row["context_window"], &row["max_output_tokens"]), (&json!(window), &json!(192_000)), "{id}");
            assert_eq!(row["effort_levels"], json!(["low", "medium", "high", "max"]), "{id}");
            let has = |capability: &str| row["capabilities"].as_array().unwrap().contains(&json!(capability));
            assert!(has("adaptive_thinking") && has("thinking_always_on"), "{id}: {row}");
            assert_eq!(has("thinking_block_binding"), lent, "{id}: {row}");
        }
    }

    #[test]
    fn a_new_family_head_repoints_every_alias_of_that_family_under_auto() {
        let catalog = catalog(vec![
            model("anthropic", "claude-fable-5-2", 20_261_201),
            model("anthropic", "claude-fable-5-1", 20_260_901),
            model("anthropic", "claude-fable-5", 20_260_601),
            model("anthropic", "claude-3-5-sonnet-20241022", 20_241_022),
        ]);
        let result = overlay(&catalog, UpdatePolicy::Auto);
        let ids: Vec<&str> = result.new_models.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["claude-fable-5-2"], "shipped and stale ids stay out");
        let aliases: Vec<(String, String)> = result
            .alias_updates
            .iter()
            .map(|update| (update.alias.clone(), update.to.clone()))
            .collect();
        assert!(aliases.contains(&("fable".to_string(), "claude-fable-5-2".to_string())));
        assert!(aliases.contains(&("claude-fable".to_string(), "claude-fable-5-2".to_string())));
        assert!(
            !aliases.iter().any(|(alias, _)| alias == "opus"),
            "no newer opus was discovered, so opus stays"
        );
        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        let fable = value["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["alias"] == "fable")
            .expect("fable row");
        assert_eq!(fable["canonical"], "claude-fable-5-2");
        assert_eq!(fable["orchestration_rank"], 0, "the reserved rank travels with the alias");
        let row = value["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["ids"][0] == "claude-fable-5-2")
            .expect("model row");
        assert_eq!(row["context_window"], 1_000_000, "the family's shipped window is inherited");
        assert_eq!(row["class"], "frontier", "and so is its declared class");
    }

    /// The case that found the gap (t-47996): Opus, Sonnet and Haiku 5.5
    /// share a release number, so the release date handed `anthropic-latest`
    /// to Haiku 5.5, the last of the three out. A provider pointer never
    /// steps down the ladder (`demotes_to`) below the family it names — not
    /// for the same generation, and not for a newer one either.
    #[test]
    fn a_provider_pointer_never_steps_down_its_familys_ladder() {
        let mut opus = model("anthropic", "claude-opus-5-5", 20_260_921);
        opus.prominence = 2;
        let mut sonnet = model("anthropic", "claude-sonnet-5-5", 20_260_928);
        sonnet.prominence = 1;
        let haiku = model("anthropic", "claude-haiku-5-5", 20_261_007);
        let same_generation = catalog(vec![haiku.clone(), sonnet.clone(), opus.clone()]);
        let newer_below = catalog(vec![
            model("anthropic", "claude-haiku-6", 20_261_201),
            model("anthropic", "claude-sonnet-6", 20_261_115),
            haiku,
            sonnet,
            opus,
        ]);
        for (catalog, sonnet_head, haiku_head) in [
            (same_generation, "claude-sonnet-5-5", "claude-haiku-5-5"),
            (newer_below, "claude-sonnet-6", "claude-haiku-6"),
        ] {
            let moved: HashMap<String, String> = overlay(&catalog, UpdatePolicy::Auto)
                .alias_updates
                .into_iter()
                .map(|update| (update.alias, update.to))
                .collect();
            for (alias, to) in [
                ("anthropic-latest", "claude-opus-5-5"),
                ("claude-latest", "claude-opus-5-5"),
                ("opus", "claude-opus-5-5"),
                ("sonnet", sonnet_head),
                ("haiku", haiku_head),
            ] {
                assert_eq!(moved.get(alias).map(String::as_str), Some(to), "{alias}: {moved:?}");
            }
        }
    }

    /// The same ladder holds when the release a pointer names is withdrawn:
    /// it follows the living release of its own family, older if that is
    /// what lives, never the newest release a rung below.
    #[test]
    fn a_withdrawn_pointer_follows_its_own_ladder_not_the_newest_release() {
        let mut catalog = catalog(vec![
            model("anthropic", "claude-haiku-5-5", 20_261_007),
            model("anthropic", "claude-sonnet-5", 20_260_629),
            model("anthropic", "claude-opus-4-8", 20_260_528),
        ]);
        catalog.withdrawn.push(super::Withdrawn {
            provider: "anthropic".to_string(),
            id: "claude-opus-5".to_string(),
            source: super::ANTHROPIC_SOURCE.to_string(),
            since: 1_700_000_000,
        });
        let moved: HashMap<String, String> = overlay(&catalog, UpdatePolicy::Auto)
            .alias_updates
            .into_iter()
            .map(|update| (update.alias, update.to))
            .collect();
        assert_eq!(moved.get("opus").map(String::as_str), Some("claude-opus-4-8"), "{moved:?}");
        assert_eq!(moved.get("anthropic-latest").map(String::as_str), Some("claude-opus-4-8"), "{moved:?}");
    }

    #[test]
    fn notify_keeps_aliases_but_still_adds_the_ids() {
        let catalog = catalog(vec![model("anthropic", "claude-opus-5-1", 20_260_901)]);
        let result = overlay(&catalog, UpdatePolicy::Notify);
        assert_eq!(result.new_models.len(), 1);
        assert!(result.alias_updates.is_empty());
        assert!(result.alias_candidates.iter().any(|update| update.alias == "opus" && update.to == "claude-opus-5-1"));
        let value = overlay_value(&catalog, UpdatePolicy::Notify);
        assert!(value["aliases"].as_array().unwrap().iter().all(|row| row["alias"] == "claude-opus-5-1"));
    }

    #[test]
    fn pinned_publishes_nothing() {
        let catalog = catalog(vec![model("anthropic", "claude-opus-5-1", 20_260_901)]);
        let result = overlay(&catalog, UpdatePolicy::Pinned);
        assert!(result.json.is_none());
        assert!(result.new_models.is_empty());
        assert!(effort_ceilings_json(&catalog, UpdatePolicy::Pinned).is_none());
    }

    #[test]
    fn an_older_or_versionless_id_never_becomes_a_row() {
        let catalog = catalog(vec![
            model("openai", "gpt-reserve", 0),
            model("openai", "codex-auto-review", 0),
            // Retired lineups a cache still lists: no family head of their
            // own, and older than the newest shipped release.
            model("openai", "gpt-5.5", 0),
            model("openai", "gpt-5.4", 0),
            model("openai", "gpt-5.4-mini", 0),
            model("openai", "gpt-5.6-sol", 0),
            model("anthropic", "claude-opus-4-7", 20_260_301),
        ]);
        assert!(new_models(&catalog).is_empty());
        // A genuinely newer generic release still clears the bar.
        let newer = DiscoveredCatalog {
            fetched_at: 1_700_000_000,
            reports: Vec::new(),
            models: vec![model("openai", "gpt-6", 0)],
            withdrawn: Vec::new(),
        };
        assert_eq!(new_models(&newer).len(), 1);
    }

    #[test]
    fn a_newer_gpt_inherits_the_family_cap_and_its_declared_ceiling() {
        let document = json!({
            "models": [
                {"slug": "gpt-5.7-sol", "display_name": "GPT-5.7-Sol", "description": "Latest frontier agentic coding model.", "priority": 1, "visibility": "list", "context_window": 400_000, "effective_context_window_percent": 95, "supported_reasoning_levels": [{"effort": "low"}, {"effort": "ultra"}], "additional_speed_tiers": ["fast"]},
                {"slug": "gpt-5.7-hidden", "visibility": "hide", "priority": 9}
            ]
        });
        let rows = codex_cache_rows(&document, "codex-cache");
        assert_eq!(rows.len(), 1, "hidden rows stay hidden");
        assert_eq!(rows[0].class.as_deref(), Some("frontier"));
        assert_eq!(rows[0].effort_ceiling().as_deref(), Some("ultra"));
        assert_eq!(rows[0].speed_tiers, vec!["fast".to_string()]);
        assert_eq!(rows[0].context_window, Some(380_000));
        let catalog = catalog(rows);
        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        let row = &value["models"].as_array().unwrap()[0];
        assert_eq!(row["context_window"], 258_000, "the GPT family cap holds");
        assert!(value["aliases"].as_array().unwrap().iter().any(|row| row["alias"] == "sol" && row["canonical"] == "gpt-5.7-sol"));
        assert!(value["aliases"].as_array().unwrap().iter().any(|row| row["alias"] == "openai-latest" && row["canonical"] == "gpt-5.7-sol"));
        let ceilings: Value = serde_json::from_str(&effort_ceilings_json(&catalog, UpdatePolicy::Auto).unwrap()).unwrap();
        assert_eq!(ceilings["gpt-5.7-sol"], "ultra");
    }

    #[test]
    fn anthropic_and_google_documents_parse_to_rows() {
        let anthropic = json!({"data": [
            {"id": "claude-fable-5-1", "display_name": "Claude Fable 5.1", "created_at": "2026-09-01T00:00:00Z", "type": "model"},
            {"id": "", "display_name": "blank"}
        ]});
        let rows = anthropic_rows(&anthropic, "anthropic-api");
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].context_window, rows[0].max_output_tokens), (None, None));
        assert!(rows[0].effort_levels.is_empty() && rows[0].capabilities.is_empty(), "nothing stated");
        assert_eq!(rows[0].released, 20_260_901);
        // The API's maker word comes off: the catalog shows the lineup name
        // and the prompt label adds "Claude" once.
        assert_eq!(rows[0].display_name, "Fable 5.1");

        let google = json!({"models": [
            {"name": "models/gemini-3.7-flash", "displayName": "Gemini 3.7 Flash", "inputTokenLimit": 1_048_576, "outputTokenLimit": 65536, "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/gemini-embedding-2", "supportedGenerationMethods": ["embedContent"]},
            {"name": "models/gemini-3.7-flash-image", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/gemini-3.7-pro-exp-0901", "supportedGenerationMethods": ["generateContent"]}
        ]});
        let rows = google_rows(&google, "google-api");
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["gemini-3.7-flash"]);
        assert!(rows[0].api_key_only);
        let catalog = catalog(rows);
        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        assert!(value["aliases"].as_array().unwrap().iter().any(|row| row["alias"] == "gemini-flash" && row["canonical"] == "gemini-3.7-flash"));
        assert!(value["aliases"].as_array().unwrap().iter().any(|row| row["alias"] == "google-latest" && row["canonical"] == "gemini-3.7-flash"));
        assert!(!value["aliases"].as_array().unwrap().iter().any(|row| row["alias"] == "gemini-flash-lite"), "a flash release is not a flash-lite release");
        for pinned in ["gemini-3.6-flash", "gemini-3.5-flash", "gemini-3-flash", "gemini-3-flash-preview"] {
            assert!(
                !value["aliases"].as_array().unwrap().iter().any(|row| row["alias"] == pinned),
                "{pinned} names a release; it must not follow the family head"
            );
        }
    }

    #[test]
    fn the_same_release_number_under_another_name_is_not_a_new_model() {
        // The shipped pro head is a 3.1 (`gemini-3.1-pro-preview`); the
        // registry's folded `gemini-3.1-pro` is the same release, not news.
        let same = catalog(vec![model("google", "gemini-3.1-pro", 0)]);
        assert!(new_models(&same).is_empty());
        let newer = catalog(vec![model("google", "gemini-3.7-flash", 0)]);
        assert_eq!(new_models(&newer).len(), 1);
    }

    #[test]
    fn family_keys_follow_the_id_grammar() {
        assert_eq!(family_key("anthropic", "claude-opus-5-1").as_deref(), Some("opus"));
        assert_eq!(family_key("anthropic", "claude-fable-5[1m]").as_deref(), Some("fable"));
        assert_eq!(family_key("openai", "gpt-5.7-terra").as_deref(), Some("terra"));
        assert_eq!(family_key("openai", "gpt-6").as_deref(), Some("gpt"));
        assert_eq!(family_key("openai", "gpt-6-astra").as_deref(), Some("astra"));
        assert_eq!(family_key("openai", "gpt-5.3-codex-spark").as_deref(), Some("spark"));
        assert_eq!(family_key("google", "gemini-3.1-flash-lite").as_deref(), Some("flash-lite"));
        assert_eq!(family_key("google", "gemini-4-pro").as_deref(), Some("pro"));
        assert_eq!(family_key("xai", "grok-5"), None);
    }

    /// GPT-6 astra, the case that found the gap (t-2506): a release from a
    /// family the catalog has never seen must head the provider, get its
    /// own aliases, and carry the facts the rules read — without a rebuild.
    #[test]
    fn a_new_generation_heads_its_provider_and_mints_its_aliases() {
        let mut astra = model("openai", "gpt-6-astra", 0);
        astra.display_name = "GPT-6-Astra".to_string();
        astra.effort_levels = ["low", "medium", "high", "xhigh", "max", "ultra"]
            .map(str::to_string)
            .to_vec();
        astra.speed_tiers = vec!["fast".to_string()];
        astra.prominence = 1;
        let catalog = catalog(vec![astra, model("openai", "gpt-5.6-sol", 0)]);

        let result = overlay(&catalog, UpdatePolicy::Auto);
        let moved: Vec<(String, String)> = result
            .alias_updates
            .iter()
            .map(|update| (update.alias.clone(), update.to.clone()))
            .collect();
        for alias in ["openai-latest", "astra", "gpt-6"] {
            assert!(
                moved.contains(&(alias.to_string(), "gpt-6-astra".to_string())),
                "{alias} should point at astra: {moved:?}"
            );
        }
        assert!(!moved.iter().any(|(alias, _)| alias == "sol"), "sol is not astra's family");

        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        let row = value["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["ids"][0] == "gpt-6-astra")
            .expect("astra row");
        assert_eq!(row["family"], "astra");
        assert_eq!(row["display_name"], "GPT-6-Astra");
        assert_eq!(row["effort_levels"].as_array().unwrap().len(), 6);
        assert_eq!(row["speed_tiers"], json!(["fast"]));
        assert_eq!(
            row["capabilities"],
            json!(["imagegen"]),
            "a family the catalog never saw inherits the provider default's capabilities"
        );
        let pointer = value["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["alias"] == "openai-latest")
            .expect("pointer row");
        assert_eq!(pointer["orchestration_rank"], 1, "the pointer keeps its duty");
        assert_eq!(
            effort_ceilings_json(&catalog, UpdatePolicy::Auto).as_deref(),
            Some(r#"{"gpt-6-astra":"ultra"}"#)
        );

        // Under `notify` the same moves are offered, not applied.
        let withheld = overlay(&catalog, UpdatePolicy::Notify);
        assert!(withheld.alias_updates.is_empty());
        assert!(withheld.alias_candidates.iter().any(|update| update.alias == "astra"));
    }

    #[test]
    fn the_policy_and_ttl_read_from_settings() {
        let dir = std::env::temp_dir().join(format!("zo-discovery-policy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"modelUpdatePolicy": "notify", "modelDiscoveryTtlHours": 0.5}"#).unwrap();
        assert_eq!(UpdatePolicy::load_from(&path), UpdatePolicy::Notify);
        assert_eq!(super::ttl_secs_from(&path), 1800);
        std::fs::write(&path, r#"{"modelUpdatePolicy": "bogus"}"#).unwrap();
        assert_eq!(UpdatePolicy::load_from(&path), UpdatePolicy::Auto);
        assert_eq!(super::ttl_secs_from(&path), super::DEFAULT_TTL_SECS);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_cache_round_trips() {
        let dir = std::env::temp_dir().join(format!("zo-discovery-cache-{}", std::process::id()));
        let path = dir.join("nested").join("discovered.json");
        let catalog = catalog(vec![model("anthropic", "claude-fable-5-1", 20_260_901)]);
        super::save_to(&path, &catalog).unwrap();
        assert_eq!(super::load_cached_from(&path), Some(catalog.clone()));
        assert!(catalog.stale(catalog.fetched_at + 2 * super::DEFAULT_TTL_SECS, super::DEFAULT_TTL_SECS));
        assert!(!catalog.stale(catalog.fetched_at + super::DEFAULT_TTL_SECS / 2, super::DEFAULT_TTL_SECS));
        assert_eq!(super::DEFAULT_TTL_SECS, super::LIVE_TTL_SECS, "one table: the default TTL is the connection TTL");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Every file the cache's directory holds, by name.
    fn names_in(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The write used one fixed temporary name, `discovered.json.tmp`: two
    /// processes refreshing at once wrote the same file, and one's rename could
    /// publish the other's half. A write now names its own temporary file, so
    /// one left at the old name is neither used nor touched.
    #[test]
    fn a_save_does_not_use_the_one_fixed_temporary_name() {
        let dir = scratch("save-temp-name");
        let path = dir.join(super::CACHE_FILE);
        // Another process, mid-write, holds the old fixed name.
        let theirs = dir.join("discovered.json.tmp");
        std::fs::write(&theirs, b"{ half a cache").unwrap();
        let catalog = catalog(vec![model("anthropic", "claude-fable-5-1", 20_260_901)]);

        super::save_to(&path, &catalog).unwrap();

        assert_eq!(super::load_cached_from(&path), Some(catalog));
        assert_eq!(
            std::fs::read(&theirs).unwrap(),
            b"{ half a cache",
            "the save wrote into the file another process was writing"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Eight writers and a reader on one cache: the reader never sees a file
    /// that is not a whole cache, and no writer is turned away.
    #[cfg(unix)]
    #[test]
    fn concurrent_saves_never_show_a_reader_a_half_written_cache() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let dir = scratch("save-race");
        let path = dir.join(super::CACHE_FILE);
        // Big enough that a write is more than one `write` call.
        let models: Vec<DiscoveredModel> = (0..400)
            .map(|index| model("anthropic", &format!("claude-fable-5-{index}"), 20_260_901))
            .collect();
        super::save_to(&path, &catalog(models.clone())).unwrap();
        let done = AtomicBool::new(false);
        let unreadable = AtomicUsize::new(0);

        let refused = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..8_usize)
                .map(|writer| {
                    let (path, models) = (&path, &models);
                    scope.spawn(move || {
                        (0..60_usize)
                            .filter(|round| {
                                let mut rows = models.clone();
                                rows.truncate(200 + writer * 17 + round);
                                super::save_to(path, &catalog(rows)).is_err()
                            })
                            .count()
                    })
                })
                .collect();
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    if super::load_cached_from(&path).is_none() {
                        unreadable.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
            // Join every writer before `done` is set: a writer that panicked must
            // not leave the reader spinning for ever.
            let results: Vec<_> = writers
                .into_iter()
                .map(std::thread::ScopedJoinHandle::join)
                .collect();
            done.store(true, Ordering::Relaxed);
            results.into_iter().map(|result| result.unwrap_or(usize::MAX)).fold(0, usize::saturating_add)
        });

        assert_eq!(refused, 0, "a save was refused or panicked while others wrote the cache");
        assert_eq!(unreadable.load(Ordering::Relaxed), 0, "a reader met a cache that was not whole");
        assert_eq!(names_in(&dir), vec![super::CACHE_FILE.to_string()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A cache an older zo wrote with a plain `std::fs::write` (not owner-only)
    /// is replaced like any other: the secure write takes no exception to it.
    #[test]
    fn a_save_replaces_a_cache_an_older_zo_wrote_with_a_plain_write() {
        let dir = scratch("save-over-plain");
        let path = dir.join(super::CACHE_FILE);
        std::fs::write(&path, b"{}").unwrap();
        let catalog = catalog(vec![model("anthropic", "claude-fable-5-1", 20_260_901)]);

        super::save_to(&path, &catalog).unwrap();

        assert_eq!(super::load_cached_from(&path), Some(catalog));
        assert_eq!(names_in(&dir), vec![super::CACHE_FILE.to_string()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A save that cannot finish leaves no temporary file, and the cache it
    /// meant to replace is as it was.
    #[test]
    fn a_save_that_fails_leaves_no_temporary_file() {
        let dir = scratch("save-fails");
        let path = dir.join(super::CACHE_FILE);
        // A directory where the cache belongs: the final rename cannot succeed.
        std::fs::create_dir(&path).unwrap();

        let error = super::save_to(&path, &catalog(Vec::new()));

        assert!(error.is_err(), "a directory is no cache to replace");
        assert_eq!(names_in(&dir), vec![super::CACHE_FILE.to_string()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The cache stays readable by its owner only, as every secure write of
    /// zo's state is, and the temporary name is gone once the write is done.
    #[cfg(unix)]
    #[test]
    fn a_saved_cache_is_owner_only_and_leaves_no_temporary_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = scratch("save-mode");
        let path = dir.join(super::CACHE_FILE);

        super::save_to(&path, &catalog(Vec::new())).unwrap();
        super::save_to(&path, &catalog(Vec::new())).unwrap();

        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(names_in(&dir), vec![super::CACHE_FILE.to_string()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn codex_cache_document(stamp: &str, etag: Option<&str>, version: &str, slugs: &[&str]) -> String {
        let models: Vec<Value> = slugs
            .iter()
            .enumerate()
            .map(|(index, slug)| {
                json!({
                    "slug": slug,
                    "display_name": slug.to_ascii_uppercase(),
                    "description": "Our most capable model for complex, demanding work.",
                    "supported_reasoning_levels": [{"effort": "low"}, {"effort": "ultra"}],
                    "visibility": "list",
                    "priority": index + 1,
                    "context_window": 400_000,
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "fetched_at": stamp,
            "etag": etag,
            "client_version": version,
            "models": models,
        }))
        .unwrap()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("zo-discovery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// (a) The fallback picks the newest cache by its OWN `fetched_at`, not
    /// by list order or mtime, and names the file it chose; a file that is
    /// not a cache is skipped, not fatal.
    #[test]
    fn the_freshest_codex_cache_is_picked_by_its_own_stamp_and_named() {
        let dir = scratch("freshest");
        let account = dir.join("account").join(super::CODEX_MODELS_CACHE_FILE);
        let personal = dir.join("personal").join(super::CODEX_MODELS_CACHE_FILE);
        let runtime = dir.join("runtime").join(super::CODEX_MODELS_CACHE_FILE);
        let broken = dir.join("broken").join(super::CODEX_MODELS_CACHE_FILE);
        for path in [&account, &personal, &runtime, &broken] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        // The account cache is the oldest (the 09-04 file that lost astra),
        // the personal one is the newest, the runtime one sits between.
        std::fs::write(&account, codex_cache_document("2026-09-04T09:00:00.000000Z", None, "0.153.1", &["gpt-5.6-sol"])).unwrap();
        std::fs::write(&personal, codex_cache_document("2026-09-07T08:25:08.756120Z", Some("W/\"a\""), "0.153.4", &["gpt-6-astra", "gpt-5.6-sol"])).unwrap();
        std::fs::write(&runtime, codex_cache_document("2026-09-05T00:00:00Z", None, "0.153.1", &["gpt-5.6-sol"])).unwrap();
        std::fs::write(&broken, "{not json").unwrap();

        let paths = vec![account.clone(), broken.clone(), runtime.clone(), personal.clone()];
        let freshest = super::freshest_codex_cache(&paths).expect("a readable cache");
        assert_eq!(freshest.path, personal, "the newest stamp wins wherever it sits in the list");
        assert_eq!(freshest.fetched_at, 1_788_769_508, "the stamp is read as unix seconds");
        assert_eq!(freshest.etag.as_deref(), Some("W/\"a\""));
        assert_eq!(freshest.client_version.as_deref(), Some("0.153.4"));

        let answer = super::codex_cache_models_from(&paths).expect("rows from the freshest cache");
        let ids: Vec<&str> = answer.models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-6-astra", "gpt-5.6-sol"]);
        assert_eq!(answer.origin, format!("cache:{}", personal.parent().unwrap().display()), "the report names the home");
        assert_eq!(answer.fetched_at, freshest.fetched_at, "and dates the rows from that file");
        assert!(answer.models.iter().all(|model| model.source == super::OPENAI_SOURCE));

        let (_, fault) = super::codex_cache_models_from(&[dir.join("absent").join("models_cache.json")])
            .expect_err("no cache anywhere is a skip, not rows");
        assert!(fault.detail.starts_with("skipped: no models_cache.json under "), "{}", fault.detail);
        assert_eq!(fault.kind, super::FailureKind::NoCredentials);
        assert!(super::freshest_codex_cache(&[]).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// One scripted answer: `(status line, extra headers, body)`.
    type ScriptedAnswer = (&'static str, Vec<(&'static str, &'static str)>, String);

    /// A one-connection-at-a-time HTTP server on a thread: it answers the
    /// script in order, and every request head it saw is handed back for
    /// the assertions.
    fn fake_backend(script: Vec<ScriptedAnswer>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let requests = script.len();
        let mut script = script.into_iter();
        fake_backend_by(requests, move |_head| script.next().expect("one scripted answer per request"))
    }

    /// [`fake_backend`] for a backend that reads the request it answers:
    /// `answer` is given each request head, in order, and says what comes
    /// back for it.
    fn fake_backend_by(
        requests: usize,
        mut answer: impl FnMut(&str) -> ScriptedAnswer + Send + 'static,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::fmt::Write as _;
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/backend-api/codex/models", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for _ in 0..requests {
                let (mut socket, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let (status, headers, body) = answer(&head);
                heads.push(head);
                let mut response = format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: {}\r\n", body.len());
                for (name, value) in &headers {
                    let _ = write!(response, "{name}: {value}\r\n");
                }
                response.push_str("\r\n");
                response.push_str(&body);
                socket.write_all(response.as_bytes()).unwrap();
                socket.flush().unwrap();
            }
            heads
        });
        (url, handle)
    }

    /// The live request asks Codex's own list, never the ChatGPT web picker's:
    /// the plain `/backend-api/models` answers 200 with twenty web-app rows
    /// (`gpt-5-6-instant`, `-wm` variants, no `visibility`), and written back
    /// as Codex's cache they blanked every OpenAI row the window lists
    /// (2026-09-08). An answer whose rows do not carry `slug` and
    /// `visibility` is not Codex's list — it is refused, nothing is written,
    /// and the source falls back like any other failure.
    #[test]
    fn the_web_pickers_catalog_is_refused_and_nothing_is_written() {
        assert!(
            super::CHATGPT_MODELS_URL.ends_with("/backend-api/codex/models"),
            "the live source must ask Codex's list: {}",
            super::CHATGPT_MODELS_URL
        );
        let dir = scratch("web-picker");
        let _machine = bare_machine(&dir);
        let cache_path = dir.join("account").join(super::CODEX_MODELS_CACHE_FILE);
        let tokens = core_types::OpenAiOAuthTokens {
            access_token: "secret-bearer".to_string(),
            refresh_token: None,
            expires_at: None,
            account_id: Some("acct_42".to_string()),
            scopes: Vec::new(),
        };
        let web_body = json!({
            "categories": [], "default_model_slug": "gpt-5-6", "model_picker_version": 3,
            "models": [
                {"slug": "gpt-5-6", "title": "GPT-5.6", "tags": ["default"]},
                {"slug": "gpt-5-6-instant", "title": "GPT-5.6 Instant", "tags": []},
                {"slug": "gpt-6-astra-wm", "title": "GPT-6 Astra", "tags": []}
            ]
        });
        let (url, backend) = fake_backend(vec![("200 OK", vec![], web_body.to_string())]);
        let (source, fault) = super::chatgpt_backend_models_at(&url, &tokens, &cache_path, None, 1_788_800_000)
            .expect_err("the web picker's catalog is not Codex's list");
        assert_eq!(source, super::OPENAI_SOURCE);
        assert!(fault.detail.contains("not Codex's model list"), "{}", fault.detail);
        assert_eq!((fault.kind, fault.http_status), (super::FailureKind::Unknown, None), "a 200 that is not the list");
        assert!(!cache_path.exists(), "nothing is written back from a refused answer");
        assert_eq!(backend.join().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// (b) The live source: parses the cache-shaped answer, sends the cache's
    /// etag and keeps the cache on 304, writes Codex's own format back, and
    /// falls back to the freshest cache when the backend refuses or is gone.
    #[test]
    fn the_live_chatgpt_source_parses_honours_the_etag_writes_codex_format_and_falls_back() {
        let dir = scratch("live");
        let _machine = bare_machine(&dir);
        let account_home = dir.join("account");
        let cache_path = account_home.join(super::CODEX_MODELS_CACHE_FILE);
        let tokens = core_types::OpenAiOAuthTokens {
            access_token: "secret-bearer".to_string(),
            refresh_token: None,
            expires_at: None,
            account_id: Some("acct_42".to_string()),
            scopes: Vec::new(),
        };
        let live_body = json!({"models": [
            {"slug": "gpt-6-astra", "display_name": "GPT-6-Astra", "description": "Our most capable model.", "visibility": "list", "priority": 1, "context_window": 400_000, "supported_reasoning_levels": [{"effort": "low"}, {"effort": "ultra"}]},
            {"slug": "gpt-5.6-sol", "display_name": "GPT-5.6-Sol", "visibility": "list", "priority": 2},
            {"slug": "gpt-5.6-hidden", "visibility": "hide", "priority": 3}
        ]})
        .to_string();
        let (url, server) = fake_backend(vec![
            ("200 OK", vec![("etag", "W/\"v1\""), ("content-type", "application/json")], live_body),
            ("304 Not Modified", vec![("etag", "W/\"v1\"")], String::new()),
            ("401 Unauthorized", vec![], "{\"detail\":\"expired\"}".to_string()),
        ]);

        // 1. No cache yet: a plain fetch, parsed with the cache parser, written back.
        let first = super::chatgpt_backend_models_at(&url, &tokens, &cache_path, None, 1_788_500_000)
            .expect("the live answer");
        let ids: Vec<&str> = first.models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-6-astra", "gpt-5.6-sol"], "hidden rows stay hidden, as in the cache parser");
        assert_eq!(first.origin, super::ORIGIN_LIVE);
        assert_eq!(first.fetched_at, 1_788_500_000);
        assert_eq!(first.note, None);
        let raw = std::fs::read_to_string(&cache_path).unwrap();
        let written: Value = serde_json::from_str(&raw).unwrap();
        let at = |key: &str| raw.find(&format!("\"{key}\":")).unwrap_or_else(|| panic!("{key} in {raw}"));
        assert!(
            at("fetched_at") < at("etag") && at("etag") < at("client_version") && at("client_version") < at("models"),
            "Codex's own field order, top to bottom: {}",
            raw.lines().take(4).collect::<Vec<_>>().join(" | ")
        );
        assert!(raw.starts_with("{\n  \"fetched_at\": \""), "pretty-printed with two spaces, as Codex writes it: {raw:.60}");
        assert_eq!(written["etag"], "W/\"v1\"");
        assert_eq!(written["client_version"], super::CODEX_CLIENT_VERSION_DEFAULT, "no cache named a version: the table's default");
        assert_eq!(written["models"].as_array().unwrap().len(), 3, "the answer is stored whole, hidden rows included");
        let stamp = written["fetched_at"].as_str().unwrap();
        assert!(stamp.len() == 27 && stamp.ends_with('Z') && stamp.as_bytes()[19] == b'.', "an RFC 3339 stamp with microseconds, as Codex writes it: {stamp}");
        assert!(core_types::date::unix_secs_from_rfc3339(stamp).is_some());
        assert!(!std::fs::read_dir(&account_home).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().contains(".tmp")), "the temp file is gone");
        let cache = super::read_codex_cache(&cache_path).unwrap();
        assert!(cache.fetched_at > 0);

        // 2. The cache carries the etag: the request says If-None-Match, 304 keeps it.
        let second = super::chatgpt_backend_models_at(&url, &tokens, &cache_path, Some(&cache), 1_788_503_600)
            .expect("304 is an answer");
        assert_eq!(second.models.len(), 2, "the cache's rows, re-dated");
        assert_eq!(second.fetched_at, 1_788_503_600);
        assert_eq!(second.note.as_deref(), Some("304, the cache is current"));
        let rewritten: Value = serde_json::from_str(&std::fs::read_to_string(&cache_path).unwrap()).unwrap();
        assert_eq!(rewritten["models"], written["models"], "a 304 keeps the models");
        assert_eq!(rewritten["etag"], "W/\"v1\"");
        assert_ne!(rewritten["fetched_at"], written["fetched_at"], "and re-dates the file so Codex trusts it too");

        // 3. 401: the live call fails and the freshest cache answers instead.
        let refreshed = super::read_codex_cache(&cache_path).unwrap();
        let (source, fault) = super::chatgpt_backend_models_at(&url, &tokens, &cache_path, Some(&refreshed), 1_788_507_200)
            .expect_err("401 is a failure of the live source");
        assert_eq!(source, super::OPENAI_SOURCE);
        assert!(fault.detail.starts_with("HTTP 401"), "{}", fault.detail);
        assert_eq!((fault.kind, fault.http_status), (super::FailureKind::AuthRejected, Some(401)));
        assert!(!fault.detail.contains("secret-bearer"), "the token never reaches a report line");
        let fallback = super::codex_cache_models_from(std::slice::from_ref(&cache_path)).expect("the cache we wrote");
        assert_eq!(fallback.origin, format!("cache:{}", account_home.display()));
        assert_eq!(fallback.models.len(), 2);

        let heads = server.join().unwrap();
        assert_eq!(heads.len(), 3);
        for head in &heads {
            let request_line = head.lines().next().unwrap();
            assert!(request_line.starts_with(&format!("GET /backend-api/codex/models?client_version={} HTTP/1.1", super::CODEX_CLIENT_VERSION_DEFAULT)), "{request_line}");
            let lower = head.to_ascii_lowercase();
            assert!(lower.contains("authorization: bearer secret-bearer"), "{head}");
            assert!(lower.contains("chatgpt-account-id: acct_42"), "{head}");
            assert!(lower.contains("originator: codex_cli_rs"), "{head}");
            assert!(lower.contains("user-agent: codex_cli_rs/"), "{head}");
        }
        assert!(!heads[0].to_ascii_lowercase().contains("if-none-match"), "no cache, no etag: {}", heads[0]);
        assert!(heads[1].to_ascii_lowercase().contains("if-none-match: w/\"v1\""), "{}", heads[1]);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// t-17403 — the version the live ChatGPT request names, read off the
    /// request line a fake backend saw. Unix only: the stub `codex` is a shell
    /// script. Every machine here is built in a scratch folder and put on the
    /// process environment under the env lock, so a test never sees the
    /// caches or the `codex` of whoever runs it.
    #[cfg(unix)]
    mod the_version_the_request_names {
        use super::{codex_cache_document, fake_backend_by, path_with, scratch, CredentialScope};
        use crate::model_discovery as discovery;
        use serde_json::{json, Value};
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};
        use std::time::{Duration, Instant};

        /// The model whose absence started this (2026-09-30: Codex 0.159.x
        /// listed `gpt-6.1-sol`, `zo models` did not). The backend lists it
        /// only to a client that names Codex 0.159.0 or newer.
        const NEW_MODEL: &str = "gpt-6.1-sol";
        const NEW_MODEL_SINCE: (u64, u64, u64) = (0, 159, 0);
        /// The backend's etag does not say which client asked. That is the
        /// worst case a request must be safe against: it answers `304` to
        /// every etag it ever gave, so an etag sent to another version keeps
        /// the old list under the new version.
        const ETAG: &str = "W/\"gated\"";
        const STAMP: &str = "2026-09-30T02:00:00.000000Z";
        const LISTED_BEFORE: [&str; 2] = ["gpt-6-astra", "gpt-6-sol"];
        /// The word every stand-in program these tests write answers at once,
        /// counting no call and starting nothing ([`warm`]).
        const WARM: &str = "warm";

        /// Run a stand-in program a test has just written, once, before the
        /// code under test does. macOS looks a new executable over the first
        /// time it runs — a tenth of a second on a quiet machine, past the
        /// probe's three seconds on a loaded one — so the probe's run would be
        /// that first run, and a version the stub prints would read as none.
        fn warm(program: &Path) {
            let _ = std::process::Command::new(program)
                .arg(WARM)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }

        /// `0.159.2` as three numbers; a request always names a whole version.
        fn numbers(version: &str) -> (u64, u64, u64) {
            let mut parts = version.split('.').map(|part| part.parse::<u64>().expect("a whole version"));
            (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
        }

        /// The `client_version` a request line carries.
        fn requested_version(head: &str) -> String {
            let request_line = head.lines().next().expect("a request line");
            request_line
                .split("client_version=")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .unwrap_or_else(|| panic!("no client_version in {request_line}"))
                .to_string()
        }

        /// The backend's list, with `NEW_MODEL` in it or not.
        fn list_body(with_new_model: bool) -> String {
            let mut slugs = LISTED_BEFORE.to_vec();
            if with_new_model {
                slugs.insert(0, NEW_MODEL);
            }
            let cache: Value = serde_json::from_str(&codex_cache_document(STAMP, None, "0.0.0", &slugs)).unwrap();
            json!({ "models": cache["models"] }).to_string()
        }

        /// The ChatGPT backend as t-17403 saw it: `NEW_MODEL` is in the list
        /// only for a client naming 0.159.0 or newer, and any etag is `304`.
        fn gated_backend() -> (String, std::thread::JoinHandle<Vec<String>>) {
            fake_backend_by(1, |head| {
                if head.lines().any(|line| line.to_ascii_lowercase().starts_with("if-none-match:")) {
                    return ("304 Not Modified", vec![("etag", ETAG)], String::new());
                }
                let listed = numbers(&requested_version(head)) >= NEW_MODEL_SINCE;
                ("200 OK", vec![("etag", ETAG), ("content-type", "application/json")], list_body(listed))
            })
        }

        /// What `codex --version` does on the machine.
        #[derive(Clone, Copy)]
        enum OnPath {
            /// There is no `codex` on `PATH`.
            Absent,
            /// It prints this line and succeeds.
            Prints(&'static str),
            /// It prints a line and fails: what it printed is not an answer.
            PrintsThenFails(&'static str),
            /// It never answers.
            Hangs,
        }

        /// One machine, as the request sees it.
        struct Machine {
            /// The selected Codex home's cache — `client_version`, and the etag
            /// the backend answers `304` to — or no cache file there.
            selected: Option<&'static str>,
            /// The `client_version` of the cache in the person's own `~/.codex`.
            personal: Option<&'static str>,
            codex: OnPath,
        }

        /// What one refresh did on a machine.
        struct Asked {
            /// The `client_version` on the request line.
            version: String,
            etag_sent: bool,
            /// How many models the answer lists.
            models: usize,
            lists_new_model: bool,
            /// The `client_version` the selected home's cache names afterwards.
            written: String,
            elapsed: Duration,
        }

        /// A machine built in a scratch folder, and its environment.
        struct Rig {
            name: String,
            dir: PathBuf,
            selected: PathBuf,
            calls: PathBuf,
            _scope: CredentialScope,
        }

        impl Rig {
            fn new(name: &str, machine: &Machine) -> Self {
                let dir = scratch(name);
                let account = dir.join("account");
                let personal = dir.join("home").join(".codex");
                let bin = dir.join("bin");
                for folder in [&account, &personal, &bin] {
                    std::fs::create_dir_all(folder).unwrap();
                }
                let cache = |home: &Path, etag: &str, version: &str| {
                    let document = codex_cache_document(STAMP, Some(etag), version, &LISTED_BEFORE);
                    std::fs::write(home.join(discovery::CODEX_MODELS_CACHE_FILE), document).unwrap();
                };
                if let Some(version) = machine.selected {
                    cache(&account, ETAG, version);
                }
                if let Some(version) = machine.personal {
                    cache(&personal, "W/\"personal\"", version);
                }
                let calls = dir.join("calls");
                Self::write_codex_stub(&bin, &calls, machine.codex);
                let path = path_with(&bin);
                let scope = CredentialScope::new(&[
                    ("HOME", Some(dir.join("home").as_path())),
                    ("CODEX_HOME", Some(account.as_path())),
                    ("ZO_CODEX_HOME", None),
                    ("ZO_DISABLE_EXTERNAL_CREDENTIALS", Some(Path::new("1"))),
                    ("PATH", Some(path.as_path())),
                ]);
                Self { name: name.to_string(), selected: account.join(discovery::CODEX_MODELS_CACHE_FILE), calls, dir, _scope: scope }
            }

            /// A `codex` in `bin` that counts its calls in `calls`.
            fn write_codex_stub(bin: &Path, calls: &Path, on_path: OnPath) {
                let count = format!("echo x >> '{}'", calls.display());
                let body = match on_path {
                    OnPath::Absent => return,
                    OnPath::Prints(line) => format!("{count}\necho '{line}'"),
                    OnPath::PrintsThenFails(line) => format!("{count}\necho '{line}'\nexit 1"),
                    OnPath::Hangs => format!("{count}\nexec sleep 20"),
                };
                let script = bin.join("codex");
                std::fs::write(&script, format!("#!/bin/sh\n[ \"$1\" = {WARM} ] && exit 0\n{body}\n")).unwrap();
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
                warm(&script);
            }

            /// One refresh of the OpenAI column against a fresh gated backend.
            fn ask(&self) -> Asked {
                let tokens = core_types::OpenAiOAuthTokens {
                    access_token: "secret-bearer".to_string(),
                    refresh_token: None,
                    expires_at: None,
                    account_id: Some("acct_42".to_string()),
                    scopes: Vec::new(),
                };
                let cache = discovery::read_codex_cache(&self.selected).ok();
                let (url, server) = gated_backend();
                let started = Instant::now();
                let answer =
                    discovery::chatgpt_backend_models_at(&url, &tokens, &self.selected, cache.as_ref(), 1_788_800_000)
                        .unwrap_or_else(|(source, fault)| panic!("{source}: {}", fault.detail));
                let elapsed = started.elapsed();
                let head = server.join().unwrap().remove(0);
                let written: Value = serde_json::from_str(&std::fs::read_to_string(&self.selected).unwrap()).unwrap();
                let asked = Asked {
                    version: requested_version(&head),
                    etag_sent: head.to_ascii_lowercase().contains("if-none-match"),
                    models: answer.models.len(),
                    lists_new_model: answer.models.iter().any(|model| model.id == NEW_MODEL),
                    written: written["client_version"].as_str().unwrap().to_string(),
                    elapsed,
                };
                // The receipt: what the request carried and what came back, per case.
                eprintln!(
                    "t-17403 [{}] client_version={} etag_sent={} models={} lists_{NEW_MODEL}={} cache_written_as={}",
                    self.name, asked.version, asked.etag_sent, asked.models, asked.lists_new_model, asked.written
                );
                asked
            }

            /// How many times the stub `codex` ran.
            fn codex_calls(&self) -> usize {
                std::fs::read_to_string(&self.calls).map_or(0, |text| text.lines().count())
            }
        }

        impl Drop for Rig {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }

        /// (a) The machine as it was measured on 2026-09-30: the window's runtime
        /// home — the selected one, the cache a pane's zo reads — at 0.157.1
        /// while Codex itself was at 0.159.x, and the person's own `~/.codex` at
        /// 0.159.1. The backend lists the new model to 0.159.0 and newer; the
        /// request kept naming 0.157.1, the selected cache's word rewritten
        /// with itself at every refresh, and got none. Both caches are behind
        /// the default, which is the newest of the three and what is asked.
        #[test]
        fn the_machine_as_it_was_measured_gets_the_new_model() {
            let measured = Machine { selected: Some("0.157.1"), personal: Some("0.159.1"), codex: OnPath::Absent };
            let asked = Rig::new("version-as-measured", &measured).ask();
            assert_eq!(asked.version, discovery::CODEX_CLIENT_VERSION_DEFAULT, "the request named the selected cache's 0.157.1");
            assert!(asked.lists_new_model, "the backend lists {NEW_MODEL} to 0.159.0 and newer");
            assert_eq!(asked.models, LISTED_BEFORE.len() + 1);
            assert_eq!(asked.written, discovery::CODEX_CLIENT_VERSION_DEFAULT, "the cache names the version that was sent");
        }

        /// (a) A cache in another Codex home that is ahead of the selected one
        /// — and of the default — names the version: the selected cache's word
        /// no longer stands alone.
        #[test]
        fn a_newer_cache_in_another_codex_home_names_the_version() {
            let behind = Machine { selected: Some("0.157.1"), personal: Some("0.201.0"), codex: OnPath::Absent };
            let asked = Rig::new("version-neighbour", &behind).ask();
            assert_eq!(asked.version, "0.201.0", "the request named the selected cache's version, not the newest");
            assert!(asked.lists_new_model, "the backend lists {NEW_MODEL} to 0.201.0");
            assert_eq!(asked.written, "0.201.0", "the cache names the version that was sent");
        }

        /// An older cache in another home never lowers it, and the cache
        /// written back never goes down.
        #[test]
        fn an_older_cache_in_another_codex_home_never_lowers_the_version() {
            let ahead = Machine { selected: Some("0.201.0"), personal: Some("0.157.1"), codex: OnPath::Absent };
            let asked = Rig::new("version-selected-ahead", &ahead).ask();
            assert_eq!(asked.version, "0.201.0", "an older cache elsewhere lowered the version");
            assert_eq!(asked.written, "0.201.0");
        }

        /// The default is a floor: a machine that only has an old cache asks
        /// at the default, and the default is not behind the version the new
        /// model came with.
        #[test]
        fn a_machine_that_only_has_an_old_cache_asks_at_the_floor() {
            let floor = discovery::CODEX_CLIENT_VERSION_DEFAULT;
            assert!(numbers(floor) >= NEW_MODEL_SINCE, "the floor {floor} is behind the version that lists {NEW_MODEL}");
            let old = Machine { selected: Some("0.157.1"), personal: None, codex: OnPath::Absent };
            let asked = Rig::new("version-floor", &old).ask();
            assert_eq!(asked.version, floor, "the request named the old cache's version, not the floor");
            assert!(asked.lists_new_model);
            assert_eq!(asked.written, floor);
        }

        /// (b) The installed Codex says its own version, whatever the caches
        /// hold; a pre-release suffix is not sent.
        #[test]
        fn the_installed_codex_names_its_own_version() {
            let stub = |line| Machine { selected: Some("0.157.1"), personal: None, codex: OnPath::Prints(line) };
            let asked = Rig::new("version-codex", &stub("codex-cli 0.210.3")).ask();
            assert_eq!(asked.version, "0.210.3", "the stub codex printed the newest version on the machine");
            assert!(asked.lists_new_model);
            let asked = Rig::new("version-codex-alpha", &stub("codex-cli 0.210.4-alpha.2")).ask();
            assert_eq!(asked.version, "0.210.4", "the whole version is sent, as Codex sends its own");
        }

        /// (b) No `codex`, a `codex` that fails and a `codex` that never
        /// answers all say nothing: the caches' newest is asked, and the
        /// refresh is not held up.
        #[test]
        fn a_codex_that_says_nothing_leaves_the_caches_newest_and_never_stalls_the_refresh() {
            for (name, codex) in [
                ("absent", OnPath::Absent),
                ("fails", OnPath::PrintsThenFails("codex-cli 0.999.0")),
                ("hangs", OnPath::Hangs),
            ] {
                let machine = Machine { selected: Some("0.157.1"), personal: Some("0.201.0"), codex };
                let asked = Rig::new(&format!("version-silent-{name}"), &machine).ask();
                assert_eq!(asked.version, "0.201.0", "{name}: the caches' newest, not the stub's line");
                assert!(asked.lists_new_model, "{name}");
                assert!(asked.elapsed < Duration::from_secs(10), "{name}: the refresh took {:?}", asked.elapsed);
            }
        }

        /// (c) Versions are numbers: as text 0.99.0 is newer than
        /// 0.201.0-alpha.1, as numbers it is not, and the suffix is not read.
        #[test]
        fn versions_compare_as_numbers_part_by_part_and_a_pre_release_suffix_is_ignored() {
            let machine = Machine { selected: Some("0.99.0"), personal: Some("0.201.0-alpha.1"), codex: OnPath::Absent };
            let asked = Rig::new("version-numbers", &machine).ask();
            assert_eq!(asked.version, "0.201.0");
        }

        /// (d) Nothing on the machine says a version: the default, as ever.
        #[test]
        fn a_machine_with_no_cache_and_no_codex_asks_at_the_default() {
            let bare = Machine { selected: None, personal: None, codex: OnPath::Absent };
            let asked = Rig::new("version-bare", &bare).ask();
            assert_eq!(asked.version, discovery::CODEX_CLIENT_VERSION_DEFAULT);
            assert_eq!(asked.written, discovery::CODEX_CLIENT_VERSION_DEFAULT);
        }

        /// The etag belongs to the list a version was answered with. Asking a
        /// newer version with the old version's etag lets the backend say
        /// "unchanged" — and the old list is kept under the new version for
        /// good. At the same version the etag still goes, and `304` still
        /// keeps the list.
        #[test]
        fn an_etag_goes_only_to_the_version_it_was_answered_under() {
            let moved = Machine { selected: Some("0.157.1"), personal: Some("0.201.0"), codex: OnPath::Absent };
            let asked = Rig::new("version-etag-moved", &moved).ask();
            assert_eq!(asked.version, "0.201.0");
            assert!(!asked.etag_sent, "the etag of the 0.157.1 list went with a 0.201.0 request");
            assert!(asked.lists_new_model, "the backend was not asked to say the old list is current");

            let same = Machine { selected: Some("0.201.0"), personal: None, codex: OnPath::Absent };
            let asked = Rig::new("version-etag-same", &same).ask();
            assert!(asked.etag_sent, "at the version its list was answered under, the etag goes");
            assert!(!asked.lists_new_model, "and the 304 keeps the cache's list");
        }

        /// `codex --version` is asked once per process, not at every refresh.
        #[test]
        fn codex_is_asked_once_per_process() {
            let machine =
                Machine { selected: Some("0.157.1"), personal: None, codex: OnPath::Prints("codex-cli 0.210.3") };
            let rig = Rig::new("version-once", &machine);
            assert_eq!(rig.ask().version, "0.210.3");
            assert_eq!(rig.ask().version, "0.210.3");
            assert_eq!(rig.codex_calls(), 1, "`codex --version` ran once for two refreshes");
        }

        /// The probe on its own, without the environment: what a `codex`
        /// prints is read from a file, so a program that prints more than a
        /// pipe holds is not taken for one that hangs; one that is absent,
        /// fails, prints no version or never answers says nothing, and the
        /// one that never answers is given up on at its deadline.
        #[test]
        fn the_probe_reads_what_codex_prints_and_gives_up_on_one_that_is_absent_fails_or_hangs() {
            let dir = scratch("version-probe");
            let stub = |name: &str, body: &str| -> PathBuf {
                let script = dir.join(name);
                std::fs::write(&script, format!("#!/bin/sh\n[ \"$1\" = {WARM} ] && exit 0\n{body}\n")).unwrap();
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
                warm(&script);
                script
            };
            let probe = |program: &Path, timeout: Duration| {
                discovery::probe_codex_version(program, timeout).map(|version| version.to_string())
            };
            let patient = Duration::from_secs(10);
            assert_eq!(probe(&stub("prints", "echo 'codex-cli 0.210.3'"), patient).as_deref(), Some("0.210.3"));
            assert_eq!(
                probe(&stub("prints-a-lot", "echo 'codex-cli 0.210.3'; head -c 300000 /dev/zero | tr '\\0' x"), patient)
                    .as_deref(),
                Some("0.210.3"),
                "three hundred thousand bytes fill a pipe; a file takes them"
            );
            assert_eq!(probe(&stub("fails", "echo 'codex-cli 0.999.0'; exit 1"), patient), None);
            assert_eq!(probe(&stub("no-version", "echo 'hello'"), patient), None);
            assert_eq!(probe(&dir.join("absent"), patient), None);
            let started = Instant::now();
            assert_eq!(probe(&stub("hangs", "exec sleep 20"), Duration::from_millis(300)), None);
            assert!(started.elapsed() < Duration::from_secs(5), "the probe waited for a codex that never answers");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// (c) A version is three numbers, compared part by part, and a
    /// pre-release suffix is not read.
    #[test]
    fn client_versions_are_numbers_compared_part_by_part() {
        let version = |text: &str| super::ClientVersion::parse(text).unwrap_or_else(|| panic!("{text:?} is a version"));
        assert!(version("0.99.0") < version("0.159.2"), "as text 0.99.0 would be the newer");
        assert!(version("0.159.2") < version("0.160.0"));
        assert!(version("0.159.9") < version("0.159.10"), "ten is more than nine");
        assert_eq!(version("0.160.0-alpha.1"), version("0.160.0"), "a pre-release suffix is not read");
        assert_eq!(version("v0.160.0+build.5"), version("0.160.0"));
        assert_eq!(version(" 0.159.2\n").to_string(), "0.159.2");
        for not_a_version in ["", "0", "0.159", "0.159.x", "0.159.2.1", "-0.1.2", "+0.1.2", "0..2", "codex-cli", "1.2.3 4"] {
            assert_eq!(super::ClientVersion::parse(not_a_version), None, "{not_a_version:?}");
        }
        assert!(
            super::ClientVersion::parse(super::CODEX_CLIENT_VERSION_DEFAULT).is_some(),
            "the floor reads as a version"
        );
    }

    /// `codex --version` says its version on a line that names codex; any
    /// other line — a wrapper's banner, a second line — is not it.
    #[test]
    fn the_line_codex_version_prints_is_read_for_its_version() {
        let read = |output: &str| super::ClientVersion::of_codex_output(output).map(|version| version.to_string());
        assert_eq!(read("codex-cli 0.159.2\n").as_deref(), Some("0.159.2"));
        assert_eq!(read("codex 0.160.0-alpha.1").as_deref(), Some("0.160.0"));
        assert_eq!(read("\n  OpenAI Codex v0.161.3 (build 7)\n").as_deref(), Some("0.161.3"));
        assert_eq!(read("codex-cli 0.159.2\ncodex-cli 9.9.9\n").as_deref(), Some("0.159.2"), "the first line answers");
        assert_eq!(read("node v22.4.0\n"), None, "a banner that does not name codex is not its version");
        assert_eq!(read("codex-cli\n"), None);
        assert_eq!(read(""), None);
    }

    /// The version asked is the newest of every place that names one — the
    /// selected cache, any cache in another Codex home, the installed Codex —
    /// and never less than the default. A file that is not a cache, a cache
    /// that names no version and a version that does not read name nothing.
    #[test]
    fn the_version_asked_is_the_newest_any_place_names_and_never_less_than_the_default() {
        let dir = scratch("version-choice");
        let floor = super::CODEX_CLIENT_VERSION_DEFAULT;
        let cache_with = |name: &str, version: &str| {
            let path = dir.join(name).join(super::CODEX_MODELS_CACHE_FILE);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, codex_cache_document("2026-09-30T00:00:00Z", None, version, &["gpt-6-astra"])).unwrap();
            path
        };
        let file_with = |name: &str, text: &str| {
            let path = dir.join(name).join(super::CODEX_MODELS_CACHE_FILE);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let asked = |selected: Option<&std::path::Path>, paths: &[std::path::PathBuf], installed: Option<&str>| {
            let selected = selected.and_then(|path| super::read_codex_cache(path).ok());
            let installed = installed.and_then(super::ClientVersion::parse);
            super::client_version_to_ask(selected.as_ref(), paths, installed).to_string()
        };

        assert_eq!(asked(None, &[], None), floor, "nothing names a version: the floor");
        let old = cache_with("old", "0.153.1");
        let older = cache_with("older", "0.99.0");
        assert_eq!(asked(Some(&old), &[old.clone(), older.clone()], None), floor, "caches behind the floor: the floor");

        // Numbers, not text: 0.99.0 is the greatest of these as text and the least as numbers.
        let ahead = cache_with("ahead", "0.400.1");
        let alpha = cache_with("alpha", "0.401.0-alpha.2");
        assert_eq!(asked(None, &[ahead.clone(), alpha.clone(), older.clone()], None), "0.401.0");
        assert_eq!(asked(None, &[older.clone(), alpha.clone(), ahead.clone()], None), "0.401.0", "wherever it sits");

        // The selected cache and the installed codex take part like the others.
        let selected = cache_with("selected", "0.500.0");
        assert_eq!(asked(Some(&selected), std::slice::from_ref(&ahead), None), "0.500.0");
        assert_eq!(asked(Some(&old), std::slice::from_ref(&ahead), Some("0.600.2")), "0.600.2");
        assert_eq!(asked(Some(&old), std::slice::from_ref(&ahead), Some("0.100.0")), "0.400.1", "an older codex lowers nothing");

        // What names nothing is not asked.
        let broken = file_with("broken", "{not json");
        let versionless = file_with("versionless", r#"{"models": []}"#);
        let unreadable = cache_with("unreadable", "soon");
        assert_eq!(asked(None, &[broken, versionless, unreadable, dir.join("absent").join("models_cache.json")], None), floor);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The write-back never lands in another account's Codex home: a home
    /// whose `auth.json` names a different account keeps its cache, one that
    /// names the same account (or none) takes it.
    #[test]
    fn the_cache_is_written_only_into_the_logins_own_codex_home() {
        let tokens = |account: Option<&str>| core_types::OpenAiOAuthTokens {
            access_token: "bearer".to_string(),
            refresh_token: None,
            expires_at: None,
            account_id: account.map(str::to_string),
            scopes: Vec::new(),
        };
        let dir = scratch("write-guard");
        let mine = dir.join("mine");
        let theirs = dir.join("theirs");
        let nobody = dir.join("nobody");
        let empty = dir.join("empty");
        for home in [&mine, &theirs, &nobody, &empty] {
            std::fs::create_dir_all(home).unwrap();
        }
        std::fs::write(mine.join("auth.json"), r#"{"tokens":{"account_id":"acct_1","access_token":"x"}}"#).unwrap();
        std::fs::write(theirs.join("auth.json"), r#"{"tokens":{"account_id":"acct_2","access_token":"x"}}"#).unwrap();
        std::fs::write(nobody.join("auth.json"), r#"{"OPENAI_API_KEY":"sk"}"#).unwrap();
        let cache = |home: &std::path::Path| home.join(super::CODEX_MODELS_CACHE_FILE);
        assert_eq!(super::cache_write_allowed(&cache(&mine), &tokens(Some("acct_1"))), Ok(()));
        assert_eq!(
            super::cache_write_allowed(&cache(&theirs), &tokens(Some("acct_1"))),
            Err("another account's Codex home".to_string())
        );
        assert_eq!(super::cache_write_allowed(&cache(&nobody), &tokens(Some("acct_1"))), Ok(()));
        assert_eq!(super::cache_write_allowed(&cache(&empty), &tokens(Some("acct_1"))), Ok(()));
        assert_eq!(super::cache_write_allowed(&cache(&theirs), &tokens(None)), Ok(()), "an unknown account is not someone else");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// (c) The connection rule, on an injected clock: a source answered
    /// within the TTL is not asked again; one older, failed or never asked
    /// is — and the ones not asked keep their rows and their report.
    #[test]
    fn a_connection_asks_only_the_sources_older_than_the_ttl() {
        use std::cell::RefCell;
        let ttl = super::LIVE_TTL_SECS;
        let now = 1_788_500_000;
        let report = |source: &str, ok: bool, fetched_at: u64| super::SourceReport {
            provider: "x".to_string(),
            source: source.to_string(),
            ok,
            detail: "1 model(s)".to_string(),
            count: 1,
            fetched_at,
            origin: super::ORIGIN_LIVE.to_string(),
            credential_store: String::new(),
            failure_kind: String::new(),
            http_status: None,
        };
        let row = |source: &str, id: &str| DiscoveredModel {
            provider: "openai".to_string(),
            id: id.to_string(),
            display_name: id.to_string(),
            source: source.to_string(),
            ..Default::default()
        };
        let previous = super::DiscoveredCatalog {
            fetched_at: now - 30 * 60,
            reports: vec![
                report(super::OPENAI_SOURCE, true, now - 30 * 60),
                report(super::ANTHROPIC_SOURCE, true, now - 2 * ttl),
                report(super::GOOGLE_API_SOURCE, false, now - 60),
            ],
            models: vec![row(super::OPENAI_SOURCE, "gpt-6-astra"), row(super::ANTHROPIC_SOURCE, "claude-fable-5-1")],
            withdrawn: Vec::new(),
        };
        assert_eq!(
            super::due_sources(Some(&previous), now, ttl),
            vec![
                super::ANTHROPIC_SOURCE,
                super::GOOGLE_API_SOURCE,
                super::ANTIGRAVITY_SOURCE,
                super::XAI_SOURCE,
                super::KIMI_CODE_SOURCE,
            ],
            "older than the TTL, failed, and never asked are due; the young one is not"
        );
        assert_eq!(super::due_sources(None, now, ttl).len(), super::SOURCES.len(), "no catalog: everything is due");
        assert!(super::due_sources(Some(&previous), now, 0).contains(&super::OPENAI_SOURCE), "a zero TTL asks every time");
        assert!(super::due_sources(Some(&previous), previous.fetched_at + ttl - 1, ttl).iter().all(|source| *source != super::OPENAI_SOURCE));

        let asked = RefCell::new(Vec::new());
        let due = super::due_sources(Some(&previous), now, ttl);
        let fetched = super::refresh_with(Some(&previous), &due, now, &[], |source| {
            asked.borrow_mut().push(source);
            match source {
                super::ANTHROPIC_SOURCE => Ok(super::Answered {
                    source: source.to_string(),
                    models: vec![row(source, "claude-fable-5-2")],
                    origin: super::ORIGIN_LIVE.to_string(),
                    fetched_at: now,
                    note: None,
                }),
                other => Err((other.to_string(), super::Fault::unknown("http error"))),
            }
        });
        assert_eq!(asked.into_inner(), due, "exactly the due sources were asked, in report order");
        let ids: Vec<&str> = fetched.models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-6-astra", "claude-fable-5-2"], "the young source kept its rows, the old one was replaced");
        let openai = fetched.reports.iter().find(|report| report.source == super::OPENAI_SOURCE).unwrap();
        assert_eq!(openai.fetched_at, now - 30 * 60, "a carried report keeps its own clock");
        assert!(openai.ok);
        let anthropic = fetched.reports.iter().find(|report| report.source == super::ANTHROPIC_SOURCE).unwrap();
        assert_eq!(anthropic.fetched_at, now);
        assert_eq!(fetched.reports.len(), super::SOURCES.len());
        assert_eq!(fetched.fetched_at, now);

        // A catalog younger than the TTL on every source asks nothing.
        let young = super::DiscoveredCatalog {
            fetched_at: now - 60,
            reports: super::SOURCES.iter().map(|source| report(source.key, true, now - 60)).collect(),
            models: Vec::new(),
            withdrawn: Vec::new(),
        };
        assert!(super::due_sources(Some(&young), now, ttl).is_empty());
    }

    /// (d) A selected model the source omits stays as an unlisted row with
    /// the time it went missing, comes back clean when listed again, and is
    /// dropped only after the grace period of never coming back.
    #[test]
    fn a_selected_model_the_source_omits_stays_unlisted_until_the_grace_ends() {
        let now = 1_788_500_000;
        let mut astra = model("openai", "gpt-6-astra", 0);
        astra.source = super::OPENAI_SOURCE.to_string();
        let mut sol = model("openai", "gpt-5.6-sol", 0);
        sol.source = super::OPENAI_SOURCE.to_string();
        let mut luna = model("openai", "gpt-5.6-luna", 0);
        luna.source = super::OPENAI_SOURCE.to_string();
        let previous = catalog(vec![astra.clone(), sol.clone(), luna.clone()]);
        let selected = vec!["GPT-6-Astra".to_string()];

        // The live list dropped astra and luna; only astra is selected.
        let fresh = catalog(vec![sol.clone()]);
        let kept = super::keep_selected(fresh, Some(&previous), &selected, now);
        let ids: Vec<(&str, Option<u64>)> = kept.models.iter().map(|model| (model.id.as_str(), model.unlisted_since)).collect();
        assert_eq!(ids, vec![("gpt-5.6-sol", None), ("gpt-6-astra", Some(now))], "the selected row stays, stamped; the unselected one is gone");

        // A day later, still missing: the stamp is the first miss, not the latest.
        let later = super::keep_selected(catalog(vec![sol.clone()]), Some(&kept), &[], now + 86_400);
        let astra_row = later.models.iter().find(|model| model.id == "gpt-6-astra").expect("still there, even unselected now");
        assert_eq!(astra_row.unlisted_since, Some(now));

        // Listed again: the fresh row is clean.
        let back = super::keep_selected(catalog(vec![sol.clone(), astra.clone()]), Some(&later), &selected, now + 2 * 86_400);
        let astra_row = back.models.iter().find(|model| model.id == "gpt-6-astra").unwrap();
        assert_eq!(astra_row.unlisted_since, None);
        assert_eq!(back.models.len(), 2);

        // Never back for the whole grace: dropped.
        let expiring = super::keep_selected(catalog(vec![sol.clone()]), Some(&kept), &selected, now + super::UNLISTED_GRACE_SECS - 1);
        assert!(expiring.models.iter().any(|model| model.id == "gpt-6-astra"), "one second inside the grace it stays");
        let expired = super::keep_selected(catalog(vec![sol.clone()]), Some(&kept), &selected, now + super::UNLISTED_GRACE_SECS);
        assert!(!expired.models.iter().any(|model| model.id == "gpt-6-astra"), "at the grace it goes");

        // The unlisted row still reaches the overlay — the picker shows it, the wire decides.
        let value = overlay_value(&kept, UpdatePolicy::Auto);
        assert!(value["models"].as_array().unwrap().iter().any(|row| row["ids"][0] == "gpt-6-astra"));
        assert_eq!(kept.models[1].source, super::OPENAI_SOURCE);
        // The stamp survives the cache file.
        let dir = scratch("unlisted");
        let path = dir.join("discovered.json");
        super::save_to(&path, &kept).unwrap();
        assert_eq!(super::load_cached_from(&path), Some(kept));
        let _ = std::fs::remove_dir_all(dir);

        // The selected registry: latest first, de-duplicated, capped.
        super::note_selected(" gpt-6-astra ");
        super::note_selected("GPT-6-ASTRA");
        let selected = super::selected_models();
        assert_eq!(selected.iter().filter(|id| id.eq_ignore_ascii_case("gpt-6-astra")).count(), 1);
        assert!(selected.iter().any(|id| id == "GPT-6-ASTRA"));
    }

    /// A keyless source answers "skipped" and that answer keeps for the TTL
    /// like any other — where nothing is configured; a source that FAILED is
    /// asked again at the very next connection; one never asked, or asked
    /// longer than the TTL ago, is due whatever it said. (2026-09-08:
    /// `google-api` skipped for want of a key was due on every publish, and
    /// every publish spawned a refresh.) A skip read by a process that holds
    /// the credential is due at once (t-6248), and `configured` is asked of a
    /// skip only — an answer or a failure never pays for the probe.
    #[test]
    fn a_skipped_source_is_due_at_the_ttl_and_a_failed_one_at_every_connection() {
        use std::cell::Cell;
        let report = |ok: bool, detail: &str, fetched_at: u64| super::SourceReport {
            provider: "google".to_string(),
            source: "google-api".to_string(),
            ok,
            detail: detail.to_string(),
            count: 0,
            fetched_at,
            origin: String::new(),
            credential_store: String::new(),
            failure_kind: String::new(),
            http_status: None,
        };
        let ttl = 3_600;
        let asked = Cell::new(0);
        let nothing_here = || {
            asked.set(asked.get() + 1);
            false
        };
        let held_here = || {
            asked.set(asked.get() + 1);
            true
        };
        let skipped = report(false, "skipped: no Google API key", 10_000);
        assert!(skipped.skipped());
        assert!(!skipped.due(10_000 + ttl - 1, ttl, nothing_here), "a fresh skip was asked again");
        assert!(skipped.due(10_000 + ttl, ttl, nothing_here), "a skip older than the TTL stands");
        assert!(skipped.due(10_001, ttl, held_here), "a skip this process could answer is due now");
        assert_eq!(asked.get(), 2, "the TTL decides before the probe does");
        let failed = report(false, "http error: error sending request", 10_000);
        assert!(!failed.skipped());
        assert!(failed.due(10_001, ttl, nothing_here), "a failure waits for no TTL");
        let answered = report(true, "5 model(s)", 10_000);
        assert!(!answered.due(10_000 + ttl - 1, ttl, held_here));
        assert!(answered.due(10_000 + ttl, ttl, nothing_here));
        assert!(report(true, "5 model(s)", 0).due(1, ttl, nothing_here), "never answered is due");
        assert_eq!(asked.get(), 2, "an answer and a failure never ask");
    }

    /// One failed registry request must not empty the Gemini column for a
    /// whole TTL (2026-09-04, "제미니 모델이 사라짐"). A source that failed
    /// keeps last time's rows and says so; a source that was skipped on
    /// purpose keeps nothing; a source that answered replaces its rows.
    #[test]
    fn a_failed_source_keeps_last_refreshs_rows_and_a_skipped_one_keeps_none() {
        let mut registry = model("google", "gemini-3.8-flash", 20_260_901);
        registry.source = "antigravity-registry".to_string();
        let mut keyed = model("google", "gemini-3.1-pro-preview", 20_260_701);
        keyed.source = "google-api".to_string();
        keyed.api_key_only = true;
        let mut old_openai = model("openai", "gpt-5.6-sol", 20_260_801);
        old_openai.source = "codex-cache".to_string();
        let previous = catalog(vec![registry.clone(), keyed.clone(), old_openai]);

        let mut new_openai = model("openai", "gpt-5.7-sol", 20_260_902);
        new_openai.source = "codex-cache".to_string();
        let report = |source: &str, ok: bool, detail: &str, count: usize| super::SourceReport {
            provider: if source == "codex-cache" { "openai" } else { "google" }.to_string(),
            source: source.to_string(),
            ok,
            detail: detail.to_string(),
            count,
            fetched_at: 0,
            origin: String::new(),
            credential_store: String::new(),
            failure_kind: String::new(),
            http_status: None,
        };
        let fresh = super::DiscoveredCatalog {
            fetched_at: previous.fetched_at + 60,
            reports: vec![
                report("codex-cache", true, "1 model(s)", 1),
                report("google-api", false, "skipped: no Google API key", 0),
                report("antigravity-registry", false, "http error: error sending request", 0),
            ],
            models: vec![new_openai.clone()],
            withdrawn: Vec::new(),
        };

        let merged = super::carry_forward(fresh, Some(&previous));
        let ids: Vec<&str> = merged.models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["gpt-5.7-sol", "gemini-3.8-flash"],
            "the failed registry keeps its row, the skipped key list keeps none, \
             and the answered source replaced its own"
        );
        let registry_report = merged
            .reports
            .iter()
            .find(|report| report.source == "antigravity-registry")
            .expect("the registry report");
        assert!(!registry_report.ok, "a carried row is not a success");
        assert_eq!(registry_report.count, 1);
        assert!(
            registry_report.detail.ends_with("kept 1 model(s) from the previous refresh"),
            "{}",
            registry_report.detail
        );
        let keyed_report = merged
            .reports
            .iter()
            .find(|report| report.source == "google-api")
            .expect("the key-list report");
        assert_eq!(keyed_report.count, 0);
        assert_eq!(keyed_report.detail, "skipped: no Google API key");

        // Without a previous catalog nothing changes.
        let alone = super::carry_forward(
            super::DiscoveredCatalog {
                fetched_at: 1,
                reports: vec![report("antigravity-registry", false, "http error", 0)],
                models: Vec::new(),
                withdrawn: Vec::new(),
            },
            None,
        );
        assert!(alone.models.is_empty());
    }

    /// A test that names no zo home of its own resolves the person's `~/.zo`,
    /// where their last refresh may hold withdrawn rows: read back, a shipped
    /// row turns retired under the test on that machine alone. Such a test
    /// neither reads that refresh nor writes over it.
    #[test]
    fn a_test_that_names_no_zo_home_neither_reads_nor_writes_the_persons_model_cache() {
        let person = scratch("person-home");
        let theirs = person.join(".zo").join("cache").join(super::CACHE_DIR);
        let withdrawn = super::Withdrawn {
            provider: "google".to_string(),
            id: "gemini-3.1-pro-preview".to_string(),
            source: super::ANTIGRAVITY_SOURCE.to_string(),
            since: 1_792_727_588,
        };
        let refresh = DiscoveredCatalog {
            fetched_at: 1_792_732_489,
            withdrawn: vec![withdrawn],
            ..DiscoveredCatalog::default()
        };
        super::save_to(&theirs.join(super::CACHE_FILE), &refresh).unwrap();
        let _scope = CredentialScope::new(&[
            ("HOME", Some(person.as_path())),
            ("ZO_HOME", None),
            ("ZO_CONFIG_HOME", None),
        ]);

        assert_eq!(
            super::load_cached()
                .and_then(|catalog| super::withdrawn_since_in(&catalog, "gemini-3.1-pro-preview")),
            None,
            "a test that names no zo home of its own read the person's model cache"
        );
        assert_ne!(
            super::cache_dir(),
            theirs,
            "a test that names no zo home of its own writes its refresh over the person's model cache"
        );
    }

    /// Sets every variable a credential lookup reads for the length of one
    /// test, under the process env lock, and puts each back on drop — a
    /// failing assertion must not hand the next test a redirected `HOME`.
    struct CredentialScope {
        _lock: std::sync::MutexGuard<'static, ()>,
        previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl CredentialScope {
        fn new(values: &[(&'static str, Option<&std::path::Path>)]) -> Self {
            let lock = crate::test_env_lock();
            let previous = values
                .iter()
                .map(|(key, _)| (*key, std::env::var_os(key)))
                .collect();
            for (key, value) in values {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
            api::managed_account::clear();
            Self { _lock: lock, previous }
        }
    }

    impl Drop for CredentialScope {
        fn drop(&mut self) {
            for (key, value) in &self.previous {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
            api::managed_account::clear();
        }
    }

    /// A store with nothing in it, the keychain switched off, no key in the
    /// environment, and the Anthropic endpoint pointed at a closed port — a
    /// resolution that got past the credential would fail loudly, not dial out.
    fn claude_scope(store: &std::path::Path, managed: Option<&std::path::Path>) -> CredentialScope {
        CredentialScope::new(&[
            ("HOME", Some(store)),
            ("ZO_HOME", Some(store)),
            ("ZO_CONFIG_HOME", Some(store)),
            ("CLAUDE_CONFIG_DIR", managed),
            // A pane's own credential folder outranks the config folder (t-11045).
            (api::managed_account::CLAUDE_SECURE_STORAGE_DIR_ENV, None),
            ("ZO_DISABLE_KEYCHAIN", Some(std::path::Path::new("1"))),
            ("ANTHROPIC_API_KEY", None),
            ("ANTHROPIC_AUTH_TOKEN", None),
            ("ANTHROPIC_BASE_URL", Some(std::path::Path::new("http://127.0.0.1:9"))),
        ])
    }

    /// `PATH` as a test wants it (t-17403): `dir` first, then the system's two
    /// folders, so `git` and `sh` stay reachable for the tests running beside
    /// this one while the machine's own `codex` (npm, brew) stays out of sight.
    fn path_with(dir: &std::path::Path) -> std::path::PathBuf {
        let system: &[&str] = if cfg!(unix) { &["/bin", "/usr/bin"] } else { &[] };
        let folders = std::iter::once(dir.to_path_buf()).chain(system.iter().map(std::path::PathBuf::from));
        std::env::join_paths(folders).map(std::path::PathBuf::from).expect("no separator in these folders")
    }

    /// The machine a ChatGPT-request test runs on (t-17403): `HOME` inside
    /// `dir`, no Codex home named, no window home, and no `codex` on `PATH`.
    /// The request asks this machine what Codex it has — the caches under its
    /// homes and `codex --version` — so a test that did not say would be
    /// answered by whichever machine it happens to run on.
    fn bare_machine(dir: &std::path::Path) -> CredentialScope {
        let empty = dir.join("no-codex-here");
        std::fs::create_dir_all(&empty).unwrap();
        let path = path_with(&empty);
        CredentialScope::new(&[
            ("HOME", Some(dir.join("home").as_path())),
            ("CODEX_HOME", None),
            ("ZO_CODEX_HOME", None),
            ("ZO_DISABLE_EXTERNAL_CREDENTIALS", Some(std::path::Path::new("1"))),
            ("PATH", Some(path.as_path())),
        ])
    }

    /// C1 (t-6248): a Claude login that is there but cannot be used — here
    /// the window's managed credentials file, its session expired and no
    /// refresh token left to renew it — is a FAILURE, not a skip. A failure
    /// keeps the rows the source answered last time (`carry_forward`) and is
    /// asked again at the next connection; only a machine with no Claude
    /// credential anywhere says "skipped". (2026-09-23: a zo whose Claude Code
    /// refresh token had been superseded wrote `skipped: no Anthropic
    /// credential` into the shared cache, and every zo on the machine lost
    /// Opus 5.5 for the hour.)
    #[test]
    fn a_claude_login_that_cannot_be_used_fails_and_only_no_login_at_all_skips() {
        let store = scratch("c1-store");
        let managed = scratch("c1-managed");
        std::fs::write(
            managed.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"expired-access-value","expiresAt":1000,"scopes":["user:inference"]}}"#,
        )
        .unwrap();
        let now = 1_790_000_000;
        let previous = DiscoveredCatalog {
            fetched_at: now - 7_200,
            reports: vec![super::SourceReport {
                provider: "anthropic".to_string(),
                source: super::ANTHROPIC_SOURCE.to_string(),
                ok: true,
                detail: "1 model(s)".to_string(),
                count: 1,
                fetched_at: now - 7_200,
                origin: super::ORIGIN_LIVE.to_string(),
                credential_store: String::new(),
                failure_kind: String::new(),
                http_status: None,
            }],
            models: vec![DiscoveredModel {
                provider: "anthropic".to_string(),
                id: "claude-opus-5-5".to_string(),
                display_name: "Opus 5.5".to_string(),
                source: super::ANTHROPIC_SOURCE.to_string(),
                ..Default::default()
            }],
            withdrawn: Vec::new(),
        };

        let unusable = {
            let _scope = claude_scope(&store, Some(&managed));
            super::anthropic_models().expect_err("a login that cannot be used lists nothing")
        };
        assert_eq!(unusable.0, super::ANTHROPIC_SOURCE);
        assert!(
            unusable.1.detail.starts_with("claude credential present but not usable: "),
            "a configured login that fails says so: {}",
            unusable.1.detail
        );
        assert_eq!(unusable.1.kind, super::FailureKind::CredentialUnusable);
        assert!(!unusable.1.detail.contains("expired-access-value"), "the token never reaches a report line");

        let refreshed = super::refresh_with(Some(&previous), &[super::ANTHROPIC_SOURCE], now, &[], |source| {
            match source {
                super::ANTHROPIC_SOURCE => Err(unusable.clone()),
                other => Err((other.to_string(), super::Fault::unknown("not asked in this test"))),
            }
        });
        let report = refreshed
            .reports
            .iter()
            .find(|report| report.source == super::ANTHROPIC_SOURCE)
            .expect("the anthropic report");
        assert!(!report.ok && !report.skipped(), "{}", report.detail);
        assert_eq!(report.origin, super::ORIGIN_PREVIOUS, "last time's rows answer for it");
        assert!(
            refreshed.models.iter().any(|model| model.id == "claude-opus-5-5"),
            "Opus 5.5 stays in the catalog while the login is being fixed"
        );
        assert!(report.due(now + 1, super::LIVE_TTL_SECS, || false), "and the next connection asks again");

        let absent = {
            let _scope = claude_scope(&store, None);
            super::anthropic_models().expect_err("no login lists nothing")
        };
        assert_eq!(absent.1.detail, "skipped: no Anthropic credential", "nothing configured is a skip");
        assert_eq!(absent.1.kind, super::FailureKind::NoCredentials);
        let _ = std::fs::remove_dir_all(store);
        let _ = std::fs::remove_dir_all(managed);
    }

    /// Every source skipped a minute ago — what a process with no credential
    /// at all leaves in the shared cache.
    fn skipped_everywhere(now: u64) -> DiscoveredCatalog {
        DiscoveredCatalog {
            fetched_at: now - 60,
            reports: super::SOURCES
                .iter()
                .map(|source| super::SourceReport {
                    provider: source.provider.to_string(),
                    source: source.key.to_string(),
                    ok: false,
                    detail: format!("skipped: {}", source.absent),
                    count: 0,
                    fetched_at: now - 60,
                    origin: String::new(),
                    credential_store: String::new(),
                    failure_kind: String::new(),
                    http_status: None,
                })
                .collect(),
            models: Vec::new(),
            withdrawn: Vec::new(),
        }
    }

    /// C2 (t-6248): a skip is an answer about the process that wrote it. A
    /// process that holds the credential right now does not wait out the
    /// TTL behind another one's "no credential" — its connection asks at
    /// once. A process that holds nothing still trusts the skip for the TTL,
    /// so the 2026-09-08 storm (a keyless source re-asked on every publish)
    /// stays shut.
    #[test]
    fn a_skipped_source_is_due_at_once_where_its_credential_is_configured_and_not_elsewhere() {
        let store = scratch("c2-store");
        let now = 1_790_000_000;
        let ttl = super::LIVE_TTL_SECS;
        let cache = skipped_everywhere(now);
        let quiet = |store: &std::path::Path, anthropic_key: Option<&std::path::Path>| {
            CredentialScope::new(&[
                ("HOME", Some(store)),
                ("ZO_HOME", Some(store)),
                ("ZO_CONFIG_HOME", Some(store)),
                ("CLAUDE_CONFIG_DIR", None),
                (api::managed_account::CLAUDE_SECURE_STORAGE_DIR_ENV, None),
                ("CODEX_HOME", None),
                ("ZO_CODEX_HOME", None),
                ("ZO_DISABLE_KEYCHAIN", Some(std::path::Path::new("1"))),
                ("ZO_DISABLE_EXTERNAL_CREDENTIALS", Some(std::path::Path::new("1"))),
                ("ANTHROPIC_API_KEY", anthropic_key),
                ("ANTHROPIC_AUTH_TOKEN", None),
                ("GOOGLE_API_KEY", None),
                ("GEMINI_API_KEY", None),
            ])
        };
        {
            let _scope = quiet(&store, None);
            assert!(
                super::due_sources(Some(&cache), now, ttl).is_empty(),
                "nothing configured here: every skip keeps for the TTL"
            );
            assert_eq!(
                super::due_sources(Some(&cache), now - 60 + ttl, ttl).len(),
                super::SOURCES.len(),
                "and is due once the TTL has passed, as any answer is"
            );
            super::save_to(&super::cache_path(), &cache).unwrap();
            assert!(
                super::discover_due(now, ttl).is_none(),
                "a connection with nothing due has no new answer to write"
            );
        }
        {
            let _scope = quiet(&store, Some(std::path::Path::new("sk-ant-configured-here")));
            assert_eq!(
                super::due_sources(Some(&cache), now, ttl),
                vec![super::ANTHROPIC_SOURCE],
                "this process holds an Anthropic key: that skip is due now, the others still keep"
            );
        }
        let _ = std::fs::remove_dir_all(store);
    }

    /// The store a window pane reads its Claude login from, and the one the
    /// window's own `zo models --json` read without the pane's variables
    /// (t-76621): the pane's login works, the machine's own does not.
    const PANE_STORE: &str = "CLAUDE_SECURESTORAGE_CONFIG_DIR:/accounts/pane";
    const WINDOW_STORE: &str = "keychain";

    /// One anthropic refresh at `now`: the anthropic column answers `answer`
    /// under `store`, every other source is skipped under no store.
    fn anthropic_refresh(
        previous: Option<&DiscoveredCatalog>,
        now: u64,
        store: &'static str,
        answer: &super::SourceAnswer,
    ) -> DiscoveredCatalog {
        super::refresh_under(
            previous,
            &[super::ANTHROPIC_SOURCE],
            now,
            &[],
            |source| {
                if source == super::ANTHROPIC_SOURCE {
                    answer.clone()
                } else {
                    Err((source.to_string(), super::Fault::skipped("skipped: not in this test")))
                }
            },
            |source| if source == super::ANTHROPIC_SOURCE { store.to_string() } else { String::new() },
        )
    }

    /// The pane's answer: one Opus row, live at `now`.
    fn opus_answer(now: u64) -> super::Answered {
        super::Answered {
            source: super::ANTHROPIC_SOURCE.to_string(),
            models: vec![DiscoveredModel {
                provider: "anthropic".to_string(),
                id: "claude-opus-5-5".to_string(),
                display_name: "Opus 5.5".to_string(),
                source: super::ANTHROPIC_SOURCE.to_string(),
                ..Default::default()
            }],
            origin: super::ORIGIN_LIVE.to_string(),
            fetched_at: now,
            note: None,
        }
    }

    /// The window's answer without the pane's variables: zo's saved copy,
    /// refused.
    fn refused_answer() -> super::SourceAnswer {
        Err((
            super::ANTHROPIC_SOURCE.to_string(),
            super::Fault::new(
                super::FailureKind::CredentialUnusable,
                "claude credential present but not usable: zo's saved Claude login is a copy of an earlier Claude Code sign-in",
            ),
        ))
    }

    fn anthropic_report(catalog: &DiscoveredCatalog) -> &super::SourceReport {
        catalog
            .reports
            .iter()
            .find(|report| report.source == super::ANTHROPIC_SOURCE)
            .expect("the anthropic report")
    }

    fn holds_opus(catalog: &DiscoveredCatalog) -> bool {
        catalog.models.iter().any(|model| model.id == "claude-opus-5-5")
    }

    /// (a) t-76621: a report says which credential store answered it — a
    /// success and a failure alike, and an unasked source carries the store
    /// it was answered under.
    #[test]
    fn a_report_records_the_credential_store_it_was_answered_under() {
        let now = 1_790_200_000;
        let pane = anthropic_refresh(None, now, PANE_STORE, &Ok(opus_answer(now)));
        assert_eq!(anthropic_report(&pane).credential_store, PANE_STORE);
        let failed = anthropic_refresh(None, now, WINDOW_STORE, &refused_answer());
        assert_eq!(anthropic_report(&failed).credential_store, WINDOW_STORE);
        let carried = super::refresh_under(
            Some(&pane),
            &[],
            now + 60,
            &[],
            |source| unreachable!("{source} is not due"),
            |_| WINDOW_STORE.to_string(),
        );
        assert_eq!(
            anthropic_report(&carried).credential_store,
            PANE_STORE,
            "a source nobody asked keeps the store that answered it"
        );
    }

    /// (b) t-76621: the window's process cannot see the pane's login; its
    /// failure must not overwrite the pane's success — the pane's report and
    /// rows stay exactly as they were.
    #[test]
    fn a_failure_under_another_store_keeps_the_success_and_rows_it_found() {
        let now = 1_790_200_000;
        let pane = anthropic_refresh(None, now - 60, PANE_STORE, &Ok(opus_answer(now - 60)));
        let window = anthropic_refresh(Some(&pane), now, WINDOW_STORE, &refused_answer());
        assert_eq!(anthropic_report(&window), anthropic_report(&pane), "the pane's report stands");
        assert!(holds_opus(&window), "and its rows with it");
        assert_eq!(
            window.models.iter().find(|model| model.id == "claude-opus-5-5").map(|model| model.source.as_str()),
            Some(super::ANTHROPIC_SOURCE)
        );
    }

    /// (c) t-76621: a skip written under another store is no answer about
    /// the pane's login either.
    #[test]
    fn a_skip_under_another_store_keeps_the_success_it_found() {
        let now = 1_790_200_000;
        let pane = anthropic_refresh(None, now - 60, PANE_STORE, &Ok(opus_answer(now - 60)));
        let skipped = Err((super::ANTHROPIC_SOURCE.to_string(), super::Fault::skipped("skipped: no Anthropic credential")));
        let window = anthropic_refresh(Some(&pane), now, WINDOW_STORE, &skipped);
        assert_eq!(anthropic_report(&window), anthropic_report(&pane), "the pane's report stands");
        assert!(holds_opus(&window), "and its rows with it");
    }

    /// (d) t-76621: under the same store — or where either side names none —
    /// a failure is this login's own answer: it reports the failure and
    /// carries last time's rows, and a skip keeps nothing, as before.
    #[test]
    fn a_failure_under_the_same_or_an_unknown_store_carries_its_rows_forward_as_before() {
        let now = 1_790_200_000;
        let pane = anthropic_refresh(None, now - 60, PANE_STORE, &Ok(opus_answer(now - 60)));
        let unknown = anthropic_refresh(None, now - 60, "", &Ok(opus_answer(now - 60)));
        for (previous, store) in [(&pane, PANE_STORE), (&pane, ""), (&unknown, WINDOW_STORE)] {
            let again = anthropic_refresh(Some(previous), now, store, &refused_answer());
            let report = anthropic_report(&again);
            assert!(!report.ok && !report.skipped(), "{store:?}: {}", report.detail);
            assert_eq!(report.origin, super::ORIGIN_PREVIOUS, "{store:?}: last time's rows answer for it");
            assert_eq!(report.credential_store, store, "the failure names the store it failed under");
            assert_eq!(report.fetched_at, now - 60, "dated from the answer the rows came from");
            assert!(holds_opus(&again), "{store:?}: the rows are carried");
        }
        let skipped = Err((super::ANTHROPIC_SOURCE.to_string(), super::Fault::skipped("skipped: no Anthropic credential")));
        let gone = anthropic_refresh(Some(&pane), now, PANE_STORE, &skipped);
        assert!(anthropic_report(&gone).skipped(), "a skip under the same store is the answer");
        assert!(!holds_opus(&gone), "and keeps nothing");
        let replaced = anthropic_refresh(Some(&pane), now, WINDOW_STORE, &Ok(opus_answer(now)));
        assert_eq!(anthropic_report(&replaced).credential_store, WINDOW_STORE, "a success replaces whoever answered");
        assert_eq!(anthropic_report(&replaced).fetched_at, now);
    }

    /// (e) t-76621: a cache written before the key existed still parses, its
    /// store unknown, and the key round-trips as `credential_store`.
    #[test]
    fn the_credential_store_key_is_optional_on_read_and_round_trips() {
        let old: super::SourceReport = serde_json::from_value(json!({
            "provider": "anthropic", "source": super::ANTHROPIC_SOURCE, "ok": true,
            "detail": "1 model(s)", "count": 1, "fetched_at": 1_790_000_000_u64, "origin": "live"
        }))
        .expect("an old report parses");
        assert_eq!(old.credential_store, "");
        let pane = super::SourceReport {
            credential_store: PANE_STORE.to_string(),
            ..old
        };
        let written = serde_json::to_value(&pane).expect("a report serializes");
        assert_eq!(written["credential_store"], json!(PANE_STORE));
        assert_eq!(serde_json::from_value::<super::SourceReport>(written).expect("and reads back"), pane);
    }

    /// t-76896, t-76984: the stderr line a kept answer prints holds the
    /// failure's kind, its HTTP number when the response had one, and the
    /// stores' variable names — nothing of the failure's own words. A short
    /// token, a token with no digit, a query token, a body over several
    /// lines and a bearer all stay out of the line, and the kind is the one
    /// the fault was made with, whatever its sentence says.
    #[test]
    fn the_stderr_line_of_a_kept_answer_names_the_kind_and_never_the_failures_words() {
        use super::{FailureKind, Fault};
        use reqwest::StatusCode;
        let now = 1_790_200_000;
        let pane_store = "CLAUDE_CONFIG_DIR:/Users/someone/accounts/pane";
        let window_store = "CODEX_HOME:/Users/someone/accounts/win\nsk-ant-oat01-Hh5Jr9Ds3Fg6Aq2Ew8Tz";
        let pane = anthropic_refresh(None, now - 60, "pane-store", &Ok(opus_answer(now - 60)));
        let pane = super::DiscoveredCatalog {
            reports: pane
                .reports
                .iter()
                .map(|report| super::SourceReport { credential_store: pane_store.to_string(), ..report.clone() })
                .collect(),
            ..pane
        };
        let cases: [(Fault, &[&str], &str); 9] = [
            (Fault::http(StatusCode::UNAUTHORIZED, "HTTP 401 Unauthorized: invalid key abc123"), &["abc123"], "auth_rejected (HTTP 401)"),
            (Fault::http(StatusCode::FORBIDDEN, "HTTP 403 Forbidden: key hunter2 may not list models"), &["hunter2"], "forbidden (HTTP 403)"),
            (Fault::http(StatusCode::TOO_MANY_REQUESTS, "HTTP 429 Too Many Requests: slow down, token qwertyuiop"), &["qwertyuiop"], "rate_limited (HTTP 429)"),
            (Fault::http(StatusCode::SERVICE_UNAVAILABLE, "HTTP 503 Service Unavailable:\r\nAuthorization: Bearer zzzz.yyyy\n\tx"), &["zzzz.yyyy", "Bearer"], "server_error (HTTP 503)"),
            (Fault::new(FailureKind::Network, "error sending request for url (https://api.example/v1/models?key=shorty&access_token=nodigitstokenvalue)"), &["shorty", "nodigitstokenvalue", "api.example"], "network"),
            (Fault::new(FailureKind::Timeout, "operation timed out after 30s while asking https://x/?token=tk"), &["tk", "https://x"], "timeout"),
            (Fault::new(FailureKind::CredentialUnusable, "claude credential present but not usable: the login of someone@example.com (secret pw9) is a copy"), &["someone@example.com", "pw9"], "credential_unusable"),
            (Fault::skipped("skipped: no Claude login\nsecret: s3"), &["s3", "no Claude login"], "no_credentials"),
            // The sentence says "HTTP 401" and "timed out"; the fault was made 404.
            (Fault::http(StatusCode::NOT_FOUND, "live: HTTP 401 · timed out · cache: skipped: no models_cache.json under /timeout/connect"), &["timed out", "/timeout"], "not_found (HTTP 404)"),
        ];
        for (fault, secrets, expected) in cases {
            let detail = fault.detail.clone();
            let mut notes = Vec::new();
            let window = super::refresh_noting(
                Some(&pane),
                &[super::ANTHROPIC_SOURCE],
                now,
                &[],
                |source| Err((source.to_string(), fault.clone())),
                |source| if source == super::ANTHROPIC_SOURCE { window_store.to_string() } else { String::new() },
                |line| notes.push(line.to_string()),
            );
            assert_eq!(anthropic_report(&window), anthropic_report(&pane), "the kept answer still stands: {detail:?}");
            let err = notes.join("\n");
            assert_eq!(notes.len(), 1, "one kept-answer line: {err:?}");
            assert!(!err.contains(['\n', '\r', '\t', '\u{1b}']), "no line break: {err:?}");
            for secret in secrets.iter().copied().chain(["sk-ant-oat01-Hh5Jr9Ds3Fg6Aq2Ew8Tz", "someone", "/accounts"]) {
                assert!(!err.contains(secret), "{secret} reached stderr: {err:?}");
            }
            assert!(err.ends_with(&format!("could not ask: {expected}")), "the kind {expected:?} ends the line: {err:?}");
            assert!(err.contains("CLAUDE_CONFIG_DIR") && err.contains("CODEX_HOME"), "both stores' variable names: {err:?}");
        }
    }

    /// t-76984: the kind of a request that got no response is the HTTP
    /// client's own word for its error — ran out of time is `timeout`, could
    /// not connect is `network`, anything else `unknown` — and a status
    /// number names the kind of a response. Both tables are decided without a
    /// socket or a clock (t-77146); the same classification on real client
    /// errors is the integration test `model_discovery_transport`.
    #[test]
    fn a_transport_error_is_classified_by_the_clients_error_kind() {
        use super::FailureKind;
        for (timed_out, connect_failed, kind) in [
            (true, false, "timeout"),
            (true, true, "timeout"),
            (false, true, "network"),
            (false, false, "unknown"),
        ] {
            assert_eq!(FailureKind::of_transport(timed_out, connect_failed).key(), kind, "timed out {timed_out}, connect failed {connect_failed}");
        }
        for (status, kind) in [(401, "auth_rejected"), (403, "forbidden"), (404, "not_found"), (429, "rate_limited"), (500, "server_error"), (599, "server_error"), (400, "unknown"), (418, "unknown"), (304, "unknown")] {
            assert_eq!(FailureKind::of_status(status).key(), kind, "HTTP {status}");
        }
    }

    /// t-76621: a failure stays due at every connection — one written under
    /// another store a second ago too, so the process whose login works
    /// answers at once.
    #[test]
    fn a_failure_written_under_another_store_is_due_at_once() {
        let now = 1_790_200_000;
        let failed = anthropic_refresh(None, now, WINDOW_STORE, &refused_answer());
        let report = anthropic_report(&failed);
        assert_eq!(report.credential_store, WINDOW_STORE);
        assert!(report.due(now, super::LIVE_TTL_SECS, || true), "due the same second it was written");
        assert!(report.due(now, super::LIVE_TTL_SECS, || false), "whatever this process holds");
    }

    // ---- t-76984: a failure's kind and HTTP number are made where it happens ----

    fn openai_tokens() -> core_types::OpenAiOAuthTokens {
        core_types::OpenAiOAuthTokens {
            access_token: "secret-bearer".to_string(),
            refresh_token: None,
            expires_at: None,
            account_id: Some("acct_42".to_string()),
            scopes: Vec::new(),
        }
    }

    /// One refresh of the `source` column that finds `answer`, over a
    /// previous catalog that skipped every source. Returns that source's
    /// report as the cache file writes it.
    fn report_json(source: &'static str, answer: &super::SourceAnswer, now: u64) -> Value {
        let refreshed = super::refresh_under(
            Some(&skipped_everywhere(now)),
            &[source],
            now,
            &[],
            |asked| if asked == source { answer.clone() } else { unreachable!("{asked} is not due") },
            |_| "home".to_string(),
        );
        let report = refreshed.reports.iter().find(|report| report.source == source).expect("the report");
        serde_json::to_value(report).expect("a report serializes")
    }

    /// The stderr lines of the same refresh when the previous catalog holds a
    /// success another store answered, so the kept-answer line is printed.
    fn openai_kept_lines(answer: &super::SourceAnswer, now: u64) -> Vec<String> {
        let mut previous = skipped_everywhere(now);
        let kept: super::SourceReport = serde_json::from_value(json!({
            "provider": "openai", "source": super::OPENAI_SOURCE, "ok": true, "detail": "1 model(s)",
            "count": 0, "fetched_at": now - 60, "origin": "live", "credential_store": "CODEX_HOME:/accounts/pane"
        }))
        .expect("a success report");
        previous.reports.iter_mut().filter(|report| report.source == super::OPENAI_SOURCE).for_each(|report| *report = kept.clone());
        let mut lines = Vec::new();
        super::refresh_noting(
            Some(&previous),
            &[super::OPENAI_SOURCE],
            now,
            &[],
            |source| if source == super::OPENAI_SOURCE { answer.clone() } else { unreachable!("{source} is not due") },
            |_| "home".to_string(),
            |line| lines.push(line.to_string()),
        );
        lines
    }

    /// t-76984: the kind and the HTTP number of a failure come from the
    /// response that failed — never from its words, its URL or the name of a
    /// folder. Every status the table names, asked of a local ChatGPT
    /// backend; the OpenAI column then joins that live failure with its
    /// cache's miss in one sentence that opens `live:` (the real shape), and
    /// the cache sits in a folder whose name holds `timeout` and `connect`.
    /// The report and the stderr line both keep the live request's kind.
    #[test]
    fn a_failed_response_names_its_kind_and_status_whatever_the_sentence_or_the_folder_says() {
        let now = 1_790_300_000;
        let table = [
            ("401 Unauthorized", "auth_rejected", 401_u64),
            ("403 Forbidden", "forbidden", 403),
            ("404 Not Found", "not_found", 404),
            ("429 Too Many Requests", "rate_limited", 429),
            ("500 Internal Server Error", "server_error", 500),
            ("503 Service Unavailable", "server_error", 503),
            ("418 I'm a teapot", "unknown", 418),
        ];
        for folder in ["account", "timeout-connect-home"] {
            for (status_line, kind, status) in table {
                let dir = scratch("kind-by-status");
                let _machine = bare_machine(&dir);
                let (url, backend) = fake_backend(vec![(
                    status_line,
                    vec![],
                    "connection timed out: could not connect to the key service".to_string(),
                )]);
                let cache_path = dir.join(folder).join(super::CODEX_MODELS_CACHE_FILE);
                let live = super::chatgpt_backend_models_at(&url, &openai_tokens(), &cache_path, None, now);
                backend.join().unwrap();
                let answer = super::openai_answer(live, || super::codex_cache_models_from(std::slice::from_ref(&cache_path)));
                let report = report_json(super::OPENAI_SOURCE, &answer, now);
                let scene = format!("{status_line} / {folder}: {}", report["detail"]);
                assert!(report["detail"].as_str().unwrap().starts_with("live: "), "the real shape: {scene}");
                assert_eq!(report["failure_kind"], json!(kind), "{scene}");
                assert_eq!(report["http_status"], json!(status), "{scene}");
                let lines = openai_kept_lines(&answer, now);
                assert_eq!(lines.len(), 1, "{scene}: {lines:?}");
                assert!(lines[0].contains(&format!("{kind} (HTTP {status})")), "{scene}: {}", lines[0]);
                assert!(!lines[0].contains("timeout") && !lines[0].contains("timed out"), "{scene}: {}", lines[0]);
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// A local backend that sends the head of `status_line` with a body
    /// length it never fulfils — 400 bytes promised, 8 sent — and closes, so
    /// the client has its status and then fails reading the body. No clock
    /// and no second connection is involved.
    fn cut_body_backend(status_line: &'static str) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/backend-api/codex/models", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            let response = format!("HTTP/1.1 {status_line}\r\nconnection: close\r\ncontent-length: 400\r\n\r\n{{\"error\"");
            socket.write_all(response.as_bytes()).unwrap();
            socket.flush().unwrap();
        });
        (url, handle)
    }

    /// t-77146: a response that failed keeps its status when its body then
    /// breaks off — the number and the kind are made where the status is
    /// received, and the body only adds words. A refused key (401) whose
    /// body is cut is still `auth_rejected (HTTP 401)`, in the report and on
    /// the stderr line; a success whose body is cut has no status to keep.
    #[test]
    fn a_body_that_breaks_off_after_a_failed_status_keeps_the_status() {
        let now = 1_790_300_000;
        for (status_line, kind, status) in [
            ("401 Unauthorized", "auth_rejected", 401_u16),
            ("403 Forbidden", "forbidden", 403),
            ("429 Too Many Requests", "rate_limited", 429),
            ("503 Service Unavailable", "server_error", 503),
            ("418 I'm a teapot", "unknown", 418),
        ] {
            let dir = scratch("cut-body");
            let _machine = bare_machine(&dir);
            let (url, backend) = cut_body_backend(status_line);
            let cache_path = dir.join("account").join(super::CODEX_MODELS_CACHE_FILE);
            let live = super::chatgpt_backend_models_at(&url, &openai_tokens(), &cache_path, None, now);
            backend.join().unwrap();
            let (_, fault) = live.clone().expect_err("a refused status is a failure");
            assert_eq!((fault.kind.key(), fault.http_status), (kind, Some(status)), "{status_line}: {}", fault.detail);
            assert!(!fault.detail.contains("secret-bearer"), "{status_line}: {}", fault.detail);
            let answer = super::openai_answer(live, || super::codex_cache_models_from(std::slice::from_ref(&cache_path)));
            let report = report_json(super::OPENAI_SOURCE, &answer, now);
            assert_eq!(report["failure_kind"], json!(kind), "{status_line}: {}", report["detail"]);
            assert_eq!(report["http_status"], json!(status), "{status_line}: {}", report["detail"]);
            let lines = openai_kept_lines(&answer, now);
            assert!(lines.len() == 1 && lines[0].contains(&format!("{kind} (HTTP {status})")), "{status_line}: {lines:?}");
            let _ = std::fs::remove_dir_all(dir);
        }
        let dir = scratch("cut-body-ok");
        let _machine = bare_machine(&dir);
        let (url, backend) = cut_body_backend("200 OK");
        let cache_path = dir.join("account").join(super::CODEX_MODELS_CACHE_FILE);
        let live = super::chatgpt_backend_models_at(&url, &openai_tokens(), &cache_path, None, now);
        backend.join().unwrap();
        let (_, fault) = live.expect_err("a success cut short is not an answer");
        assert_eq!(fault.http_status, None, "a 200 is not a failed status: {}", fault.detail);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// t-76984: a request that never got a response is `network` when it
    /// could not connect — no HTTP number — and a machine with no login at
    /// all is `no_credentials`, even when the cache it looked in sits in a
    /// folder named for a timeout. The live failure is handed in as the
    /// client would make it (t-77146): no port and no clock are involved.
    #[test]
    fn a_refused_connection_is_network_and_no_login_is_no_credentials() {
        let now = 1_790_300_000;
        let dir = scratch("kind-by-transport");
        let cache_path = dir.join("timeout-connect-home").join(super::CODEX_MODELS_CACHE_FILE);
        {
            let _machine = bare_machine(&dir);
            let live = Err((
                super::OPENAI_SOURCE.to_string(),
                super::Fault::new(super::FailureKind::of_transport(false, true), "error sending request for url (http://127.0.0.1:1/)"),
            ));
            let answer = super::openai_answer(live, || super::codex_cache_models_from(std::slice::from_ref(&cache_path)));
            let report = report_json(super::OPENAI_SOURCE, &answer, now);
            assert_eq!(report["failure_kind"], json!("network"), "{}", report["detail"]);
            assert!(report.get("http_status").is_none(), "no response, no number: {report}");
            let lines = openai_kept_lines(&answer, now);
            assert!(lines.len() == 1 && lines[0].contains("network") && !lines[0].contains("HTTP"), "{lines:?}");
        }
        {
            let _scope = nothing_configured(&dir);
            let answer = super::openai_answer(super::chatgpt_backend_models(), || {
                super::codex_cache_models_from(std::slice::from_ref(&cache_path))
            });
            let report = report_json(super::OPENAI_SOURCE, &answer, now);
            assert!(report["detail"].as_str().unwrap().starts_with("skipped: "), "{}", report["detail"]);
            assert_eq!(report["failure_kind"], json!("no_credentials"), "{}", report["detail"]);
            assert!(report.get("http_status").is_none(), "{report}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// t-76984: a login zo knows is unusable before it asks (an expired
    /// Claude session with nothing to renew it) is `credential_unusable` —
    /// the way back is to sign in again — while no login at all is
    /// `no_credentials`. Neither carries an HTTP number.
    #[test]
    fn an_unusable_login_is_credential_unusable_and_no_login_is_no_credentials() {
        let now = 1_790_300_000;
        let store = scratch("kind-by-login-store");
        let managed = scratch("kind-by-login-managed");
        std::fs::write(
            managed.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"expired-access-value","expiresAt":1000,"scopes":["user:inference"]}}"#,
        )
        .unwrap();
        let answer_of = |managed: Option<&std::path::Path>| {
            let _scope = claude_scope(&store, managed);
            super::anthropic_models()
        };
        let report = report_json(super::ANTHROPIC_SOURCE, &answer_of(Some(managed.as_path())), now);
        assert_eq!(report["failure_kind"], json!("credential_unusable"), "{}", report["detail"]);
        assert!(report.get("http_status").is_none(), "{report}");
        let report = report_json(super::ANTHROPIC_SOURCE, &answer_of(None), now);
        assert_eq!(report["failure_kind"], json!("no_credentials"), "{}", report["detail"]);
        let _ = std::fs::remove_dir_all(store);
        let _ = std::fs::remove_dir_all(managed);
    }

    /// t-76984: xAI spells its own refusal (`spending-limit`) in the row's
    /// words, and the status still comes from the response: 403 is
    /// `forbidden` whatever the sentence says.
    #[test]
    fn a_row_worded_refusal_keeps_the_kind_of_its_status() {
        let now = 1_790_300_000;
        let store = scratch("kind-by-row-words");
        let (url, server) = fake_backend(vec![(
            "403 Forbidden",
            vec![("content-type", "application/json")],
            XAI_SPENDING_LIMIT.to_string(),
        )]);
        let base = url.replace("/backend-api/codex/models", "/v1");
        let refused = {
            let _scope = nothing_configured(&store);
            std::env::set_var("XAI_BASE_URL", &base);
            std::env::set_var("XAI_API_KEY", "xai-test-key");
            super::xai_models()
        };
        server.join().unwrap();
        let report = report_json(super::XAI_SOURCE, &refused, now);
        assert!(report["detail"].as_str().unwrap().contains("no subscription or credits"), "{}", report["detail"]);
        assert_eq!(report["failure_kind"], json!("forbidden"), "{}", report["detail"]);
        assert_eq!(report["http_status"], json!(403), "{}", report["detail"]);
        let _ = std::fs::remove_dir_all(store);
    }

    /// t-76984: a cache written before the keys existed parses with no kind
    /// and no number and writes none back; both keys round-trip, and the
    /// number is left out when there is none.
    #[test]
    fn the_failure_keys_are_optional_on_read_and_round_trip() {
        let old: super::SourceReport = serde_json::from_value(json!({
            "provider": "openai", "source": super::OPENAI_SOURCE, "ok": false,
            "detail": "HTTP 401 Unauthorized", "count": 0, "fetched_at": 1_790_000_000_u64, "origin": ""
        }))
        .expect("an old report parses");
        let written = serde_json::to_value(&old).expect("a report serializes");
        assert!(written.get("failure_kind").is_none(), "no kind was ever written, so none is: {written}");
        assert!(written.get("http_status").is_none(), "{written}");
        let failed: super::SourceReport = serde_json::from_value(json!({
            "provider": "openai", "source": super::OPENAI_SOURCE, "ok": false,
            "detail": "HTTP 401 Unauthorized", "count": 0, "fetched_at": 1_790_000_000_u64, "origin": "",
            "failure_kind": "auth_rejected", "http_status": 401
        }))
        .expect("a new report parses");
        let written = serde_json::to_value(&failed).expect("a report serializes");
        assert_eq!(written["failure_kind"], json!("auth_rejected"));
        assert_eq!(written["http_status"], json!(401));
        assert_eq!(serde_json::from_value::<super::SourceReport>(written).expect("and reads back"), failed);
    }

    /// Codex's own model list on 2026-09-23 (the window's runtime home,
    /// `models_cache.json`, rows trimmed to what the parser reads): nine
    /// rows, seven listed — and no `gpt-5.3-codex-spark`.
    fn codex_list_20260923() -> Value {
        json!({"models": [
            {"slug": "gpt-6-astra", "display_name": "GPT-6-Astra", "visibility": "list", "priority": 1},
            {"slug": "gpt-6-sol", "display_name": "GPT-6-Sol", "visibility": "list", "priority": 2},
            {"slug": "gpt-6-luna", "display_name": "GPT-6-Luna", "visibility": "list", "priority": 3},
            {"slug": "gpt-reserve", "display_name": "GPT-Reserve", "visibility": "hide", "priority": 3},
            {"slug": "gpt-5.6-sol", "display_name": "GPT-5.6-Sol", "visibility": "list", "priority": 4},
            {"slug": "gpt-5.6-terra", "display_name": "GPT-5.6-Terra", "visibility": "list", "priority": 7},
            {"slug": "gpt-5.6-luna", "display_name": "GPT-5.6-Luna", "visibility": "list", "priority": 8},
            {"slug": "gpt-5.5", "display_name": "GPT-5.5", "visibility": "list", "priority": 12},
            {"slug": "codex-auto-review", "display_name": "Codex Auto Review", "visibility": "hide", "priority": 43}
        ]})
    }

    /// What the wire answered a session that asked for spark anyway
    /// (2026-09-23, an agent's failure record).
    const CODEX_SPARK_REFUSAL: &str = r#"api returned 400 Bad Request: {"detail":"The 'gpt-5.3-codex-spark' model is not supported when using Codex with a ChatGPT account."}"#;

    /// A refresh where the OpenAI column answers `document` at `now` and
    /// every other source is skipped.
    fn codex_refresh(previous: Option<&DiscoveredCatalog>, document: &Value, now: u64) -> DiscoveredCatalog {
        super::refresh_with(previous, &[super::OPENAI_SOURCE], now, &[], |source| {
            if source == super::OPENAI_SOURCE {
                Ok(super::Answered {
                    source: source.to_string(),
                    models: codex_cache_rows(document, source),
                    origin: super::ORIGIN_LIVE.to_string(),
                    fetched_at: now,
                    note: None,
                })
            } else {
                Err((source.to_string(), super::Fault::skipped("skipped: not in this test")))
            }
        })
    }

    /// C4 (t-6248): a shipped model the provider's whole list no longer
    /// names is marked withdrawn from the first answer that omitted it — the
    /// very model the wire refuses — and the family alias that pointed at it
    /// says there is no living release of the family, rather than going on
    /// naming a dead model.
    #[test]
    fn a_shipped_model_codexs_list_no_longer_names_is_withdrawn_and_its_alias_says_none() {
        let refused = CODEX_SPARK_REFUSAL.split('\'').nth(1).expect("the refused id");
        let now = 1_790_121_000;
        let codex = codex_list_20260923();
        let fresh = codex_refresh(None, &codex, now);
        let withdrawn: Vec<(&str, &str, u64)> = fresh
            .withdrawn
            .iter()
            .map(|row| (row.id.as_str(), row.source.as_str(), row.since))
            .collect();
        assert_eq!(
            withdrawn,
            vec![(refused, super::OPENAI_SOURCE, now)],
            "exactly the model the wire refuses, dated from the first list without it"
        );
        assert_eq!(super::withdrawn_since_in(&fresh, refused), Some(now));
        assert_eq!(super::withdrawn_since_in(&fresh, "gpt-5.6-sol"), None, "a listed model is not withdrawn");

        let later = codex_refresh(Some(&fresh), &codex, now + 3_600);
        assert_eq!(super::withdrawn_since_in(&later, refused), Some(now), "the first omission keeps its date");

        let overlay = overlay(&fresh, UpdatePolicy::Auto);
        let orphaned: Vec<(&str, &str)> = overlay
            .orphaned
            .iter()
            .map(|update| (update.alias.as_str(), update.from.as_str()))
            .collect();
        assert_eq!(orphaned, vec![("spark", refused)], "spark names no living release; the versioned id stays a pin");
        assert!(!overlay.alias_updates.iter().any(|update| update.alias == "spark"));

        // Listed again: the mark is gone.
        let mut back = codex.clone();
        back["models"]
            .as_array_mut()
            .unwrap()
            .push(json!({"slug": refused, "display_name": "GPT-5.3-Codex-Spark", "visibility": "list", "priority": 20}));
        let relisted = codex_refresh(Some(&later), &back, now + 7_200);
        assert_eq!(super::withdrawn_since_in(&relisted, refused), None);
    }

    /// C4, the rest of the rule: the alias follows the newest living release
    /// of its family — older than the one withdrawn, if that is what lives —
    /// with a row that describes it; a failed list keeps its marks as it
    /// keeps its rows; a skipped one knows nothing and marks nothing.
    #[test]
    fn a_withdrawn_releases_alias_follows_the_living_family_and_the_marks_follow_the_answers() {
        let now = 1_790_121_000;
        let mut codex = codex_list_20260923();
        codex["models"]
            .as_array_mut()
            .unwrap()
            .push(json!({"slug": "gpt-5.2-codex-spark", "display_name": "GPT-5.2-Codex-Spark", "visibility": "list", "priority": 30}));
        let fresh = codex_refresh(None, &codex, now);
        let overlay = overlay(&fresh, UpdatePolicy::Auto);
        assert!(overlay.orphaned.is_empty(), "a spark still lives: {:?}", overlay.orphaned);
        let spark = overlay
            .alias_updates
            .iter()
            .find(|update| update.alias == "spark")
            .expect("spark follows the living release");
        assert_eq!((spark.from.as_str(), spark.to.as_str()), ("gpt-5.3-codex-spark", "gpt-5.2-codex-spark"));
        let value: Value = serde_json::from_str(overlay.json.as_deref().expect("an overlay")).unwrap();
        assert!(
            value["models"].as_array().unwrap().iter().any(|row| row["ids"][0] == "gpt-5.2-codex-spark"),
            "the alias names an id a row describes"
        );
        let withheld = super::overlay(&fresh, UpdatePolicy::Notify);
        assert!(withheld.alias_candidates.iter().any(|update| update.alias == "spark"));
        assert!(super::overlay(&fresh, UpdatePolicy::Pinned).orphaned.is_empty());

        let failed = super::refresh_with(Some(&fresh), &[super::OPENAI_SOURCE], now + 60, &[], |source| {
            Err((source.to_string(), super::Fault::http(reqwest::StatusCode::BAD_GATEWAY, "HTTP 502 Bad Gateway")))
        });
        assert_eq!(
            super::withdrawn_since_in(&failed, "gpt-5.3-codex-spark"),
            Some(now),
            "a failed list keeps its marks"
        );
        let skipped = super::refresh_with(Some(&fresh), &[super::OPENAI_SOURCE], now + 120, &[], |source| {
            Err((source.to_string(), super::Fault::skipped("skipped: no ChatGPT login")))
        });
        assert!(skipped.withdrawn.is_empty(), "a skipped list knows nothing");
    }

    /// Nothing configured anywhere a source looks: an empty home, the
    /// keychain and every external store switched off, no key in the
    /// environment, every endpoint at its default.
    fn nothing_configured(store: &std::path::Path) -> CredentialScope {
        let on = Some(std::path::Path::new("1"));
        CredentialScope::new(&[
            ("HOME", Some(store)),
            ("ZO_HOME", Some(store)),
            ("ZO_CONFIG_HOME", Some(store)),
            ("CLAUDE_CONFIG_DIR", None),
            (api::managed_account::CLAUDE_SECURE_STORAGE_DIR_ENV, None),
            ("CODEX_HOME", None),
            ("ZO_CODEX_HOME", None),
            ("GROK_HOME", None),
            ("KIMI_CODE_HOME", None),
            ("ZO_DISABLE_KEYCHAIN", on),
            ("ZO_DISABLE_EXTERNAL_CREDENTIALS", on),
            ("ANTHROPIC_API_KEY", None),
            ("ANTHROPIC_AUTH_TOKEN", None),
            ("ANTHROPIC_BASE_URL", None),
            ("GOOGLE_API_KEY", None),
            ("GEMINI_API_KEY", None),
            ("CODE_ASSIST_ENDPOINT", None),
            ("XAI_API_KEY", None),
            ("XAI_BASE_URL", None),
            ("KIMI_CODE_BASE_URL", None),
        ])
    }

    /// C5 (t-6248), the table's contract: every source is one row — its
    /// credential question, the URL it lists models at, and the words it
    /// says — and the row's words are what its fetcher actually says. With
    /// nothing configured, every row answers "not configured" and every
    /// fetcher skips with exactly the row's words, without a request.
    #[test]
    fn every_source_is_one_row_of_credential_list_url_and_words() {
        let store = scratch("c5-contract");
        let _scope = nothing_configured(&store);
        let mut keys = HashSet::new();
        for row in &super::SOURCES {
            assert!(keys.insert(row.key), "{} is one row", row.key);
            assert!(!row.provider.is_empty() && !row.credential.is_empty() && !row.absent.is_empty(), "{row:?}");
            let url = (row.models_url)();
            if row.key == super::ANTIGRAVITY_SOURCE {
                assert_eq!(url, api::Antigravity::model_source());
            } else {
                assert!(url.starts_with("https://"), "{}: {url}", row.key);
            }
            assert!(url.to_ascii_lowercase().contains("models"), "{}: {url}", row.key);
            assert!(!(row.configured)(), "{}: nothing is configured here", row.key);
            let (key, fault) = (row.ask)().expect_err("no credential, no rows");
            assert_eq!(key, row.key);
            assert!(
                fault.detail.starts_with("skipped: ") && fault.detail.contains(row.absent),
                "{}: {}",
                row.key,
                fault.detail
            );
            assert_eq!((fault.kind, fault.http_status), (super::FailureKind::NoCredentials, None), "{}", row.key);
            for (marker, words) in row.refusals {
                assert!(!marker.is_empty() && !words.is_empty(), "{}", row.key);
            }
        }
        let providers: HashSet<&str> = super::SOURCES.iter().map(|row| row.provider).collect();
        for oauth in ["openai", "anthropic", "google", "xai", "kimi"] {
            assert!(providers.contains(oauth), "{oauth} logs in, so it has a row");
        }
        let _ = std::fs::remove_dir_all(store);
    }

    /// C5: xAI's own answer to a Grok login without credits, replayed —
    /// recorded once from `api.x.ai/v1/models` (2026-09-23, token not kept).
    /// The login was accepted; the account has no credits. The report says
    /// that in the row's words, as a failure the next connection asks again,
    /// and the request carried the bearer to `/v1/models`.
    const XAI_SPENDING_LIMIT: &str = r#"{"code":"personal-team-blocked:spending-limit","error":"You have run out of credits or need a Grok subscription. Add credits at https://grok.com/?_s=usage or upgrade at https://grok.com/supergrok."}"#;

    #[test]
    fn xais_spending_limit_is_said_as_no_subscription_and_a_listing_parses() {
        let store = scratch("c5-xai");
        let (url, server) = fake_backend(vec![
            ("403 Forbidden", vec![("content-type", "application/json")], XAI_SPENDING_LIMIT.to_string()),
            (
                "200 OK",
                vec![("content-type", "application/json")],
                json!({"object": "list", "data": [
                    {"id": "grok-4", "object": "model", "created": 1_752_019_200, "owned_by": "xai"},
                    {"id": "grok-code-fast-1", "object": "model", "created": 1_756_000_000, "owned_by": "xai"}
                ]})
                .to_string(),
            ),
        ]);
        let base = url.replace("/backend-api/codex/models", "/v1");
        let refused = {
            let _scope = nothing_configured(&store);
            std::env::set_var("XAI_BASE_URL", &base);
            std::env::set_var("XAI_API_KEY", "xai-test-key");
            assert!((super::row(super::XAI_SOURCE).configured)());
            let refused = super::xai_models().expect_err("no credits, no list");
            let listed = super::xai_models().expect("the listing");
            let ids: Vec<(&str, &str, u64)> = listed
                .models
                .iter()
                .map(|model| (model.provider.as_str(), model.id.as_str(), model.released))
                .collect();
            assert_eq!(
                ids,
                vec![("xai", "grok-4", 20_250_709), ("xai", "grok-code-fast-1", 20_250_824)],
                "rows in the provider's order, dated from `created`"
            );
            refused
        };
        assert_eq!(refused.0, super::XAI_SOURCE);
        assert!(
            refused.1.detail.starts_with("HTTP 403 Forbidden: no subscription or credits on this xAI account"),
            "{}",
            refused.1.detail
        );
        assert!(!refused.1.detail.contains("xai-test-key"), "the key never reaches a report line");
        let refreshed = super::refresh_with(None, &[super::XAI_SOURCE], 1_790_121_000, &[], |source| {
            if source == super::XAI_SOURCE {
                Err(refused.clone())
            } else {
                Err((source.to_string(), super::Fault::skipped("skipped: not in this test")))
            }
        });
        let report = refreshed
            .reports
            .iter()
            .find(|report| report.source == super::XAI_SOURCE)
            .expect("the xAI report");
        assert!(!report.ok && !report.skipped(), "{}", report.detail);
        assert!(report.due(1_790_121_001, super::LIVE_TTL_SECS, || false), "asked again at the next connection");
        let heads = server.join().unwrap();
        assert_eq!(heads.len(), 2);
        for head in &heads {
            assert!(head.starts_with("GET /v1/models HTTP/1.1"), "{head}");
            assert!(head.to_ascii_lowercase().contains("authorization: bearer xai-test-key"), "{head}");
        }
        let _ = std::fs::remove_dir_all(store);
    }

    /// C5: with no key, the Grok CLI's login is the xAI credential the list
    /// is asked with — the same resolution the xAI client uses; an expired
    /// one is a failure that names `grok login`, never a refresh.
    #[test]
    fn a_grok_cli_login_asks_xais_list_and_an_expired_one_fails_with_the_way_back() {
        let store = scratch("c5-grok");
        let grok_home = store.join("grok-home");
        std::fs::create_dir_all(&grok_home).unwrap();
        let (url, server) = fake_backend(vec![(
            "200 OK",
            vec![("content-type", "application/json")],
            json!({"data": [{"id": "grok-4", "created": 1_752_019_200}]}).to_string(),
        )]);
        let base = url.replace("/backend-api/codex/models", "/v1");
        {
            let _scope = nothing_configured(&store);
            std::env::remove_var("ZO_DISABLE_EXTERNAL_CREDENTIALS");
            std::env::set_var("GROK_HOME", &grok_home);
            std::env::set_var("XAI_BASE_URL", &base);
            assert!(!(super::row(super::XAI_SOURCE).configured)(), "no key and no Grok login yet");
            std::fs::write(
                grok_home.join("auth.json"),
                r#"{"https://auth.x.ai::acct-1":{"key":"grok-session-bearer","expires_at":"2099-01-01T00:00:00Z"}}"#,
            )
            .unwrap();
            assert!((super::row(super::XAI_SOURCE).configured)());
            let listed = super::xai_models().expect("the Grok login lists xAI's models");
            assert_eq!(listed.models.len(), 1);
            std::fs::write(
                grok_home.join("auth.json"),
                r#"{"https://auth.x.ai::acct-1":{"key":"grok-session-bearer","expires_at":"2020-01-01T00:00:00Z"}}"#,
            )
            .unwrap();
            let (_, fault) = super::xai_models().expect_err("an expired login lists nothing");
            assert!(fault.detail.starts_with("xAI credential present but not usable: "), "{}", fault.detail);
            assert!(fault.detail.contains("grok login"), "{}", fault.detail);
            assert_eq!(fault.kind, super::FailureKind::CredentialUnusable);
        }
        let heads = server.join().unwrap();
        assert_eq!(heads.len(), 1, "the expired login asked nothing");
        assert!(heads[0].to_ascii_lowercase().contains("authorization: bearer grok-session-bearer"), "{}", heads[0]);
        let _ = std::fs::remove_dir_all(store);
    }

    #[test]
    fn antigravity_rows_fold_tiered_ids_into_one_selection_id_with_its_wire_map() {
        let document = json!({"models": {
            "gemini-3.7-flash-tiered": {"maxTokens": 1_048_576, "maxOutputTokens": 65535, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.6-flash-high": {"displayName": "Gemini 3.6 Flash (High)", "maxTokens": 1_048_576, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.6-flash-low": {"displayName": "Gemini 3.6 Flash (Low)", "maxTokens": 1_048_576, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.6-flash-medium": {"displayName": "Gemini 3.6 Flash (Medium)", "maxTokens": 1_048_576, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.6-flash-tiered": {"maxTokens": 1_048_576, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.5-flash-extra-low": {"displayName": "Gemini 3.5 Flash (Low)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.5-flash-low": {"displayName": "Gemini 3.5 Flash (Medium)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3-flash-agent": {"displayName": "Gemini 3.5 Flash (High)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-pro-agent": {"displayName": "Gemini 3.1 Pro (High)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-2.5-flash": {"displayName": "Gemini 3.1 Flash Lite", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "claude-sonnet-4-6": {"displayName": "Claude Sonnet 4.6 (Thinking)", "modelProvider": "MODEL_PROVIDER_ANTHROPIC"},
            "chat_23310": {"modelProvider": "MODEL_PROVIDER_INTERNAL"}
        }});
        let rows = antigravity_rows(&document, "antigravity-registry");
        let by_id: HashMap<&str, &DiscoveredModel> = rows.iter().map(|row| (row.id.as_str(), row)).collect();
        let mut ids: Vec<&str> = by_id.keys().copied().collect();
        ids.sort_unstable();
        // `gemini-pro-agent` carries no tier of its own; its label names 3.1
        // Pro's high rung, and with no tiered 3.1 Pro id here it founds that
        // release (t-71998). The untiered id labelled as the shipped 3.1
        // Flash Lite is an alias, not a second release.
        assert_eq!(ids, vec!["gemini-3.1-pro", "gemini-3.5-flash", "gemini-3.6-flash", "gemini-3.7-flash"]);
        assert_eq!(by_id["gemini-3.1-pro"].wire, Some(json!({"high": "gemini-pro-agent"})));

        let flash37 = by_id["gemini-3.7-flash"];
        assert_eq!(flash37.wire, Some(json!("gemini-3.7-flash-tiered")), "only a -tiered id: fixed for every effort");
        assert_eq!(flash37.display_name, "Gemini 3.7 Flash", "no display name in the registry: spelled from the id");
        assert_eq!(flash37.context_window, Some(1_048_576));
        assert_eq!(flash37.max_output_tokens, Some(65_535));
        assert!(!flash37.api_key_only, "the login reaches it");

        let flash36 = by_id["gemini-3.6-flash"];
        assert_eq!(
            flash36.wire,
            Some(json!({"low": "gemini-3.6-flash-low", "medium": "gemini-3.6-flash-medium", "high": "gemini-3.6-flash-high"})),
            "explicit tiers win over the -tiered id"
        );
        assert_eq!(flash36.display_name, "Gemini 3.6 Flash");

        let flash35 = by_id["gemini-3.5-flash"];
        assert_eq!(
            flash35.wire,
            Some(json!({"low": "gemini-3.5-flash-extra-low", "medium": "gemini-3.5-flash-low", "high": "gemini-3-flash-agent"})),
            "extra-low is the low rung and low the medium; the high is the id the registry labels `Gemini 3.5 Flash (High)`"
        );
    }

    #[test]
    fn antigravity_lists_named_and_untiered_releases_with_their_exact_wire_ids() {
        let document = json!({"models": {
            "gemini-solstice": {"displayName": " Gemini Solstice ", "maxTokens": 65536, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-8-dawn": {"displayName": "Gemini 8 Dawn", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-aurora-low": {"displayName": "Gemini Aurora (Low)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-aurora-XHigh": {"displayName": "Gemini Aurora (XHigh)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-bright-agent": {"displayName": "Gemini Aurora (HIGH)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-night-agent": {"displayName": "Gemini Midnight Sky (XHigh)", "modelProvider": "MODEL_PROVIDER_GOOGLE"}
        }});
        let catalog = google_refresh(None, Ok(&document), None, 1_792_700_000);
        let listed = super::listed_models(&catalog);
        assert_eq!(listed.len(), 4);
        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        for id in ["gemini-solstice", "gemini-8-dawn", "gemini-aurora", "gemini-midnight-sky"] {
            assert!(listed.iter().any(|model| model.id == id), "{id}");
            assert_eq!(super::antigravity_reach_in(&catalog, id), super::AntigravityReach::Listed);
            assert_eq!(alias_target(&value, id).as_deref(), Some(id));
            assert_eq!(model_row(&value, id).unwrap()["wire_route"], "antigravity");
        }
        let fixed = model_row(&value, "gemini-solstice").unwrap();
        assert_eq!(fixed["display_name"], "Gemini Solstice");
        assert_eq!(fixed["context_window"], 65536);
        assert_eq!(fixed["wire"], "gemini-solstice");
        assert_eq!(model_row(&value, "gemini-8-dawn").unwrap()["wire"], "gemini-8-dawn");
        let tiered = model_row(&value, "gemini-aurora").unwrap();
        assert_eq!(tiered["family"], "aurora");
        assert_eq!(tiered["display_name"], "Gemini Aurora");
        assert_eq!(tiered["effort_levels"], json!(["low", "high", "xhigh"]));
        assert_eq!(tiered["wire"], json!({"low":"gemini-aurora-low", "high":"gemini-bright-agent", "xhigh":"gemini-aurora-XHigh"}));
        let labelled = model_row(&value, "gemini-midnight-sky").unwrap();
        assert_eq!(labelled["display_name"], "Gemini Midnight Sky");
        assert_eq!(labelled["wire"], json!({"xhigh":"gemini-night-agent"}));
        let ceilings: Value = serde_json::from_str(&effort_ceilings_json(&catalog, UpdatePolicy::Auto).unwrap()).unwrap();
        assert_eq!(ceilings["gemini-aurora"], "xhigh");
    }

    #[test]
    fn antigravity_tier_labels_ignore_case_but_preserve_other_parentheses() {
        for (label, rung) in [
            ("XHigh", "xhigh"), ("eXtra High", "xhigh"), ("HIGH", "high"), ("mEdium", "medium"),
            ("LOW", "low"), ("extra LOW", "low"), ("mAx", "max"),
        ] {
            let name = format!(" Gemini 8 Dawn ({label}) ");
            assert_eq!(super::split_tier_label(&name), ("Gemini 8 Dawn", Some(rung)));
        }
        let name = "Gemini Aurora (Preview)";
        assert_eq!(super::split_tier_label(name), (name, None));
    }

    #[test]
    fn antigravity_excludes_utility_internal_unnamed_and_unlabelled_agent_ids() {
        let document = json!({"models": {
            "gemini-hidden": {"displayName": "Gemini Hidden", "isInternal": true, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-hidden-high": {"displayName": "Gemini Hidden (High)", "isInternal": true},
            "gemini-foreign-high": {"displayName": "Gemini Foreign (High)", "modelProvider": "MODEL_PROVIDER_ANTHROPIC"},
            "gemini-unknown": {"modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-blank": {"displayName": "   ", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-unnamed-low": {"displayName": "", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-pro-agent": {"displayName": "Gemini Pro", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3-flash-agent": {"displayName": "Gemini 3 Flash", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "chat_12": {"displayName": "Gemini Chat (High)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "tab_34": {"displayName": "Gemini Tab (Low)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "rev5": {"displayName": "Gemini Revision (Medium)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.5-flash": {"modelProvider": "MODEL_PROVIDER_GOOGLE"}
        }});
        let rows = antigravity_rows(&document, super::ANTIGRAVITY_SOURCE);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].id, "gemini-3.5-flash");
        assert_eq!(rows[0].display_name, "Gemini 3.5 Flash");
    }

    #[test]
    fn a_registry_release_reaches_the_overlay_with_its_wire_map_and_moves_the_flash_alias() {
        let catalog = DiscoveredCatalog {
            fetched_at: 1,
            models: vec![DiscoveredModel {
                provider: "google".to_string(),
                id: "gemini-3.7-flash".to_string(),
                display_name: "Gemini 3.7 Flash".to_string(),
                context_window: Some(1_048_576),
                source: "antigravity-registry".to_string(),
                wire: Some(json!("gemini-3.7-flash-tiered")),
                ..Default::default()
            }],
            ..Default::default()
        };
        let overlay = overlay(&catalog, UpdatePolicy::Auto);
        let value: Value = serde_json::from_str(overlay.json.as_deref().expect("an overlay")).unwrap();
        let row = &value["models"][0];
        assert_eq!(row["ids"], json!(["gemini-3.7-flash"]));
        assert_eq!(row["wire"], json!("gemini-3.7-flash-tiered"), "the wire map rides into the catalog row");
        assert_eq!(row["context_window"], 1_048_576);
        let aliases = value["aliases"].as_array().unwrap();
        assert!(aliases.iter().any(|alias| alias["alias"] == "gemini-flash" && alias["canonical"] == "gemini-3.7-flash"));
    }

    #[test]
    fn antigravity_argon_folds_ranks_top_and_moves_google_latest_plus_family_aliases() {
        let document = json!({"models": {
            "gemini-4-argon-low": {
                "displayName": "Gemini 4 Argon (Low)",
                "maxTokens": 1_048_576,
                "maxOutputTokens": 65_536,
                "modelProvider": "MODEL_PROVIDER_GOOGLE"
            },
            "gemini-4-argon-medium": {
                "displayName": "Gemini 4 Argon (Medium)",
                "maxTokens": 1_048_576,
                "maxOutputTokens": 65_536,
                "modelProvider": "MODEL_PROVIDER_GOOGLE"
            },
            "gemini-4-argon-high": {
                "displayName": "Gemini 4 Argon (High)",
                "maxTokens": 1_048_576,
                "maxOutputTokens": 65_536,
                "modelProvider": "MODEL_PROVIDER_GOOGLE"
            },
            "gemini-3.8-flash-low": {
                "displayName": "Gemini 3.8 Flash (Low)",
                "maxTokens": 1_048_576,
                "maxOutputTokens": 65_536,
                "modelProvider": "MODEL_PROVIDER_GOOGLE"
            },
            "gemini-3.8-flash-high": {
                "displayName": "Gemini 3.8 Flash (High)",
                "maxTokens": 1_048_576,
                "maxOutputTokens": 65_536,
                "modelProvider": "MODEL_PROVIDER_GOOGLE"
            }
        }});
        let rows = antigravity_rows(&document, "antigravity-registry");
        let argon = rows
            .iter()
            .find(|row| row.id == "gemini-4-argon")
            .expect("gemini-4-argon folded from tiered serving ids");
        assert_eq!(argon.display_name, "Gemini 4 Argon");
        assert_eq!(argon.context_window, Some(1_048_576));
        assert_eq!(argon.max_output_tokens, Some(65_536));
        assert_eq!(argon.effort_levels, vec!["low", "medium", "high"]);
        assert_eq!(
            argon.wire,
            Some(json!({
                "low": "gemini-4-argon-low",
                "medium": "gemini-4-argon-medium",
                "high": "gemini-4-argon-high"
            }))
        );

        let catalog = DiscoveredCatalog {
            fetched_at: 1,
            models: rows,
            ..Default::default()
        };
        let overlay = overlay(&catalog, UpdatePolicy::Auto);
        let value: Value =
            serde_json::from_str(overlay.json.as_deref().expect("an overlay")).unwrap();
        let models = value["models"].as_array().unwrap();
        let argon_row = models
            .iter()
            .find(|row| row["ids"] == json!(["gemini-4-argon"]))
            .expect("gemini-4-argon reaches overlay");
        assert_eq!(argon_row["provider"], "google");
        assert_eq!(argon_row["context_window"], 1_048_576);
        assert_eq!(argon_row["effort_levels"], json!(["low", "medium", "high"]));

        let tiers = crate::classify_model_tiers(&crate::tier_descriptors_of(&[
            (api::ProviderKind::Google, "gemini-4-argon"),
            (api::ProviderKind::Google, "gemini-3.7-pro"),
            (api::ProviderKind::Google, "gemini-3.8-flash"),
        ]));
        let argon_tier = tiers
            .iter()
            .find(|tier| tier.id == "gemini-4-argon")
            .expect("gemini-4-argon classified");
        assert_eq!(argon_tier.band.key(), "top");

        let aliases = value["aliases"].as_array().unwrap();
        for expected in ["google-latest", "argon", "gemini-argon"] {
            assert!(
                aliases
                    .iter()
                    .any(|alias| alias["alias"] == expected && alias["canonical"] == "gemini-4-argon"),
                "missing alias {expected} -> gemini-4-argon in {aliases:?}"
            );
        }

        let extended = antigravity_rows(
            &json!({"models": {
                "gemini-4.2-argon-low": {"displayName": "Gemini 4.2 Argon (Low)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
                "gemini-4.2-argon-xhigh": {"displayName": "Gemini 4.2 Argon (Extra High)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
                "gemini-4.2-argon-max": {"displayName": "Gemini 4.2 Argon (Max)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
                "gemini-3.9-flash-tiered": {"displayName": "Gemini 3.9 Flash", "modelProvider": "MODEL_PROVIDER_GOOGLE"}
            }}),
            super::ANTIGRAVITY_SOURCE,
        );
        let extended_argon = extended.iter().find(|row| row.id == "gemini-4.2-argon").unwrap();
        assert_eq!(extended_argon.display_name, "Gemini 4.2 Argon");
        assert_eq!(extended_argon.effort_levels, vec!["low", "xhigh", "max"]);
        let tiered_only = extended.iter().find(|row| row.id == "gemini-3.9-flash").unwrap();
        assert!(tiered_only.effort_levels.is_empty(), "single -tiered wire inherits scale");
    }

    #[test]
    fn the_registry_row_outlives_the_api_key_row_for_the_same_release() {
        let mut models = vec![
            DiscoveredModel {
                provider: "google".to_string(),
                id: "gemini-3.7-flash".to_string(),
                source: "google-api".to_string(),
                api_key_only: true,
                ..Default::default()
            },
            DiscoveredModel {
                provider: "google".to_string(),
                id: "Gemini-3.7-Flash".to_string(),
                source: "antigravity-registry".to_string(),
                ..Default::default()
            },
            DiscoveredModel {
                provider: "google".to_string(),
                id: "gemini-3.7-pro".to_string(),
                source: "google-api".to_string(),
                api_key_only: true,
                ..Default::default()
            },
        ];
        drop_api_key_duplicates(&mut models);
        let sources: Vec<&str> = models.iter().map(|model| model.source.as_str()).collect();
        assert_eq!(sources, vec!["antigravity-registry", "google-api"]);
    }

    /// The Google login's list as a synthetic registry answers it (t-71998):
    /// no `gemini-3.1-pro-preview` — 3.1 Pro is served as `gemini-3.1-pro-low`
    /// and the agent id labelled its High — a Flash newer than the shipped
    /// one, the 3.5 Flash rungs, and a row of another provider's. Nothing
    /// serves the shipped `gemini-3.6-flash`, `gemini-3-flash` or
    /// `gemini-3.1-flash-lite`.
    fn registry_document() -> Value {
        json!({"models": {
            "gemini-3.1-pro-low": {"displayName": "Gemini 3.1 Pro (Low)", "maxTokens": 1_048_576, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-pro-agent": {"displayName": "Gemini 3.1 Pro (High)", "maxTokens": 1_048_576, "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.8-flash-low": {"displayName": "Gemini 3.8 Flash (Low)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.8-flash-medium": {"displayName": "Gemini 3.8 Flash (Medium)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.8-flash-high": {"displayName": "Gemini 3.8 Flash (High)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.5-flash-extra-low": {"displayName": "Gemini 3.5 Flash (Low)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3.5-flash-low": {"displayName": "Gemini 3.5 Flash (Medium)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "gemini-3-flash-agent": {"displayName": "Gemini 3.5 Flash (High)", "modelProvider": "MODEL_PROVIDER_GOOGLE"},
            "claude-sonnet-4-6": {"displayName": "Claude Sonnet 4.6 (Thinking)", "modelProvider": "MODEL_PROVIDER_ANTHROPIC"}
        }})
    }

    /// A Google key's list (synthetic): the shipped Pro's API name, and a
    /// Pro the registry does not serve at all.
    fn key_list() -> Vec<DiscoveredModel> {
        google_rows(
            &json!({"models": [
                {"name": "models/gemini-3.1-pro-preview", "displayName": "Gemini 3.1 Pro Preview", "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/gemini-3.7-pro-preview", "displayName": "Gemini 3.7 Pro Preview", "supportedGenerationMethods": ["generateContent"]}
            ]}),
            super::GOOGLE_API_SOURCE,
        )
    }

    /// One refresh at `now`: the registry answers `registry` (or says the
    /// `Err` words — a failure, or a `skipped:` for no login), the key's
    /// list answers `keyed` (or is skipped), every other source is skipped.
    fn google_refresh(
        previous: Option<&DiscoveredCatalog>,
        registry: Result<&Value, &str>,
        keyed: Option<&[DiscoveredModel]>,
        now: u64,
    ) -> DiscoveredCatalog {
        google_refresh_holding(previous, registry, keyed, &[], now)
    }

    /// [`google_refresh`] for a process whose sessions hold `selected`.
    fn google_refresh_holding(
        previous: Option<&DiscoveredCatalog>,
        registry: Result<&Value, &str>,
        keyed: Option<&[DiscoveredModel]>,
        selected: &[String],
        now: u64,
    ) -> DiscoveredCatalog {
        let every: Vec<&'static str> = super::SOURCES.iter().map(|source| source.key).collect();
        let answered = |source: &str, models: Vec<DiscoveredModel>| super::Answered {
            source: source.to_string(),
            models,
            origin: super::ORIGIN_LIVE.to_string(),
            fetched_at: now,
            note: None,
        };
        super::refresh_with(previous, &every, now, selected, |source| match (source, registry, keyed) {
            (super::ANTIGRAVITY_SOURCE, Ok(document), _) => Ok(answered(source, antigravity_rows(document, source))),
            (super::ANTIGRAVITY_SOURCE, Err(words), _) => {
                let fault = if words.starts_with("skipped:") { super::Fault::skipped(words) } else { super::Fault::unknown(words) };
                Err((source.to_string(), fault))
            }
            (super::GOOGLE_API_SOURCE, _, Some(rows)) => Ok(answered(source, rows.to_vec())),
            (other, _, _) => Err((other.to_string(), super::Fault::skipped("skipped: not asked in this test"))),
        })
    }

    fn alias_target(overlay: &Value, alias: &str) -> Option<String> {
        overlay["aliases"]
            .as_array()?
            .iter()
            .find(|row| row["alias"] == alias)
            .and_then(|row| row["canonical"].as_str())
            .map(str::to_string)
    }

    fn model_row<'v>(overlay: &'v Value, id: &str) -> Option<&'v Value> {
        overlay["models"].as_array()?.iter().find(|row| row["ids"][0] == id)
    }

    /// (c) Every rung the registry folds is an id it serves (t-71998): an id
    /// with no tier of its own joins the release its label names, so 3.1
    /// Pro's high is the agent id labelled `Gemini 3.1 Pro (High)`.
    #[test]
    fn every_rung_the_registry_folds_is_an_id_it_serves() {
        let document = registry_document();
        let rows = antigravity_rows(&document, super::ANTIGRAVITY_SOURCE);
        let pro = rows.iter().find(|row| row.id == "gemini-3.1-pro").expect("3.1 Pro is a release");
        assert_eq!(
            pro.wire,
            Some(json!({"low": "gemini-3.1-pro-low", "high": "gemini-pro-agent"})),
            "the agent id labelled High is 3.1 Pro's high rung"
        );
        assert_eq!(pro.display_name, "Gemini 3.1 Pro");
        let served: HashSet<&str> = document["models"].as_object().unwrap().keys().map(String::as_str).collect();
        for row in &rows {
            let sent: Vec<&str> = match row.wire.as_ref() {
                Some(Value::String(id)) => vec![id.as_str()],
                Some(Value::Object(rungs)) => rungs.values().filter_map(Value::as_str).collect(),
                other => panic!("{} carries no wire: {other:?}", row.id),
            };
            for id in sent {
                assert!(served.contains(id), "{} sends {id}, which the registry does not serve", row.id);
            }
        }
    }

    /// (t-72047) A wire map the registry gave is the registry's, and the catalog
    /// row it rides on says so: over a Google API key, whose own list names a
    /// model as it is, that row's wire is not sent. All three ways a row gets
    /// one carry the mark — a release the shipped catalog lacks, a shipped id
    /// the registry serves under another name, and a shipped release it
    /// restates under its own tiers.
    #[test]
    fn a_wire_map_the_registry_gave_rides_into_the_overlay_marked_as_the_registrys() {
        let now = 1_792_700_000;
        let catalog = google_refresh(None, Ok(&registry_document()), Some(key_list().as_slice()), now);
        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        let mut carrying = Vec::new();
        for row in value["models"].as_array().unwrap() {
            let id = row["ids"][0].as_str().unwrap_or_default().to_string();
            if row.get("wire").is_some() {
                assert_eq!(
                    row["wire_route"],
                    json!("antigravity"),
                    "{id} carries the registry's wire without saying whose it is"
                );
                carrying.push(id);
            } else {
                assert!(row.get("wire_route").is_none(), "{id} names a road for a wire it does not carry");
            }
        }
        for id in ["gemini-3.1-pro", "gemini-3.1-pro-preview", "gemini-3.5-flash", "gemini-3.8-flash"] {
            assert!(carrying.iter().any(|carried| carried == id), "{id} has no wire row in {carrying:?}");
        }
    }

    /// (t-72047) A Google API key's list names a model as the key serves it, so
    /// it gives no wire map and no road for one.
    #[test]
    fn a_google_keys_list_gives_no_wire_map() {
        let rows = key_list();
        assert!(!rows.is_empty());
        for row in &rows {
            assert!(row.api_key_only, "{} is the key's", row.id);
            assert_eq!(row.wire, None, "{} is named as the key's list names it", row.id);
        }
        let overlay = overlay(&catalog(rows), UpdatePolicy::Auto);
        if let Some(json) = overlay.json {
            let value: Value = serde_json::from_str(&json).unwrap();
            for row in value["models"].as_array().unwrap() {
                assert!(row.get("wire").is_none(), "{row}");
                assert!(row.get("wire_route").is_none(), "{row}");
            }
        }
    }

    /// (a)(b) Under the Google login the registry is the list (t-71998). The
    /// shipped `gemini-3.1-pro-preview`, which it does not name, is sent as
    /// the release it serves under another name and keeps a saved pick's
    /// name; the Gemini aliases and the demotion rung land on its releases;
    /// a shipped id nothing serves leaves the login.
    #[test]
    fn under_the_google_login_the_gemini_aliases_land_on_the_registrys_releases() {
        use super::AntigravityReach::{Listed, Renamed, Unserved};
        let now = 1_792_700_000;
        let catalog = google_refresh(None, Ok(&registry_document()), None, now);
        let reach = |id: &str| super::antigravity_reach_in(&catalog, id);
        assert_eq!(reach("gemini-3.1-pro-preview"), Renamed("gemini-3.1-pro".to_string()));
        assert_eq!(reach("gemini-3-pro-preview"), Renamed("gemini-3.1-pro".to_string()));
        assert_eq!(reach("gemini-3.1-pro"), Listed);
        assert_eq!(reach("gemini-3.5-flash"), Listed, "a shipped release the registry serves under its name");
        assert_eq!(reach("gemini-3-flash"), Unserved { since: now });
        assert_eq!(reach("gemini-3.6-flash"), Unserved { since: now });
        let withdrawn: Vec<(&str, &str)> =
            catalog.withdrawn.iter().map(|row| (row.id.as_str(), row.source.as_str())).collect();
        assert!(withdrawn.contains(&("gemini-3-flash", super::ANTIGRAVITY_SOURCE)), "{withdrawn:?}");
        assert!(
            !withdrawn.iter().any(|(id, _)| *id == "gemini-3.1-pro-preview"),
            "a renamed id is reached, not withdrawn: {withdrawn:?}"
        );

        let value = overlay_value(&catalog, UpdatePolicy::Auto);
        assert_eq!(alias_target(&value, "gemini-pro").as_deref(), Some("gemini-3.1-pro"));
        assert_eq!(alias_target(&value, "gemini-3.5-pro").as_deref(), Some("gemini-3.1-pro"));
        assert_eq!(alias_target(&value, "gemini-flash").as_deref(), Some("gemini-3.8-flash"));
        assert_eq!(alias_target(&value, "google-latest").as_deref(), Some("gemini-3.8-flash"));
        assert_eq!(alias_target(&value, "gemini-3.1-pro-preview"), None, "a saved pick keeps its name");
        let gemini_pro = value["aliases"].as_array().unwrap().iter().find(|row| row["alias"] == "gemini-pro").unwrap();
        assert_eq!(gemini_pro["demotes_to"], "gemini-flash", "the moved alias keeps its demotion rung");

        let pro_wire = json!({"low": "gemini-3.1-pro-low", "high": "gemini-pro-agent"});
        assert_eq!(model_row(&value, "gemini-3.1-pro").map(|row| &row["wire"]), Some(&pro_wire));
        assert_eq!(model_row(&value, "gemini-3.1-pro").map(|row| &row["display_name"]), Some(&json!("Gemini 3.1 Pro")));
        assert_eq!(
            model_row(&value, "gemini-3.1-pro-preview").map(|row| &row["wire"]),
            Some(&pro_wire),
            "a renamed id is sent as the release it names"
        );
        assert_eq!(
            model_row(&value, "gemini-3.5-flash").map(|row| &row["wire"]),
            Some(&json!({"low": "gemini-3.5-flash-extra-low", "medium": "gemini-3.5-flash-low", "high": "gemini-3-flash-agent"})),
            "a shipped release is sent under the registry's tiers"
        );
        assert!(model_row(&value, "gemini-3-flash").is_none(), "nothing restates an id nothing serves");
    }

    /// (d) A registry that cannot be read leaves the last list standing — its
    /// rows, its withdrawals, the aliases on them — and the list says when
    /// it was read; one never read leaves the shipped catalog and says that.
    #[test]
    fn an_unread_registry_keeps_the_last_list_and_says_when_it_was_read() {
        use super::AntigravityList::{NoLogin, Read, Unconfirmed};
        let read_at = 1_792_700_000;
        let now = read_at + 2 * super::LIVE_TTL_SECS;
        let read = google_refresh(None, Ok(&registry_document()), None, read_at);
        assert_eq!(super::antigravity_list_in(Some(&read), || unreachable!("an answer asks no login")), Read(read_at));

        let unread = google_refresh(Some(&read), Err("HTTP 503: unavailable"), None, now);
        assert_eq!(super::antigravity_list_in(Some(&unread), || true), Unconfirmed(Some(read_at)));
        assert_eq!(
            super::antigravity_reach_in(&unread, "gemini-3.1-pro-preview"),
            super::AntigravityReach::Renamed("gemini-3.1-pro".to_string())
        );
        assert_eq!(super::withdrawn_since_in(&unread, "gemini-3-flash"), Some(read_at));
        assert_eq!(
            alias_target(&overlay_value(&unread, UpdatePolicy::Auto), "gemini-pro").as_deref(),
            Some("gemini-3.1-pro"),
            "the last list still decides"
        );

        let never = google_refresh(None, Err("HTTP 503: unavailable"), None, now);
        assert_eq!(super::antigravity_list_in(Some(&never), || true), Unconfirmed(None));
        assert_eq!(super::antigravity_reach_in(&never, "gemini-3.1-pro-preview"), super::AntigravityReach::Unjudged);
        assert!(never.withdrawn.is_empty(), "the shipped catalog stands: {:?}", never.withdrawn);

        let no_login = google_refresh(None, Err("skipped: no Google (Antigravity) login"), None, now);
        assert_eq!(super::antigravity_list_in(Some(&no_login), || false), NoLogin);
        assert_eq!(super::antigravity_list_in(Some(&no_login), || true), Unconfirmed(None), "a skip another process wrote");
        assert_eq!(super::antigravity_list_in(None, || false), NoLogin);
    }

    /// (e) Without a Google login nothing here applies: a key's Gemini list
    /// moves the Gemini aliases as it did and withdraws nothing, and no other
    /// provider's row or alias changes when the login's list arrives.
    #[test]
    fn the_key_and_the_other_providers_stay_as_they_were() {
        let now = 1_792_700_000;
        let keyed = google_refresh(None, Err("skipped: no Google (Antigravity) login"), Some(key_list().as_slice()), now);
        assert_eq!(super::antigravity_reach_in(&keyed, "gemini-3.1-pro-preview"), super::AntigravityReach::Unjudged);
        assert!(keyed.withdrawn.is_empty(), "{:?}", keyed.withdrawn);
        let value = overlay_value(&keyed, UpdatePolicy::Auto);
        assert_eq!(alias_target(&value, "gemini-pro").as_deref(), Some("gemini-3.7-pro-preview"), "the key's newest Pro");
        assert_eq!(alias_target(&value, "gemini-3.5-pro"), None, "a versioned name stays where it was");

        // A sign-out leaves only the release a session had selected; that
        // kept row is no list, and the key decides as it did.
        let held = ["gemini-3.1-pro".to_string()];
        let signed_in = google_refresh_holding(None, Ok(&registry_document()), Some(key_list().as_slice()), &held, now);
        let signed_out = google_refresh_holding(
            Some(&signed_in),
            Err("skipped: no Google (Antigravity) login"),
            Some(key_list().as_slice()),
            &held,
            now + 60,
        );
        assert!(
            signed_out.models.iter().any(|model| model.id == "gemini-3.1-pro" && model.unlisted_since == Some(now + 60)),
            "the selected release is kept: {:?}",
            signed_out.models
        );
        assert_eq!(super::antigravity_reach_in(&signed_out, "gemini-3.1-pro-preview"), super::AntigravityReach::Unjudged);
        assert_eq!(
            alias_target(&overlay_value(&signed_out, UpdatePolicy::Auto), "gemini-pro").as_deref(),
            Some("gemini-3.7-pro-preview")
        );

        let mut astra = model("openai", "gpt-6-astra", 0);
        astra.source = super::OPENAI_SOURCE.to_string();
        let mut alone = catalog(vec![astra.clone()]);
        alone.fetched_at = now;
        let mut beside = google_refresh(None, Ok(&registry_document()), None, now);
        beside.models.push(astra);
        let not_google = |overlay: &Value, key: &str| -> Vec<Value> {
            overlay[key]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["provider"] != "google")
                .cloned()
                .collect()
        };
        let (alone, beside) = (overlay_value(&alone, UpdatePolicy::Auto), overlay_value(&beside, UpdatePolicy::Auto));
        assert_eq!(not_google(&beside, "models"), not_google(&alone, "models"));
        assert_eq!(not_google(&beside, "aliases"), not_google(&alone, "aliases"));
        assert_eq!(alias_target(&beside, "gemini-pro").as_deref(), Some("gemini-3.1-pro"), "only the Gemini aliases moved");
    }

    /// (f) With both the login and a key the way a pick goes does not change
    /// (t-71998): a Gemini only the key's list names stays a pick and goes
    /// over the key; a shipped id whose wire the registry serves stays the
    /// login's — no key row stands for it and it is not withdrawn — even when
    /// the key's list names it too. A guard: zo answered the same before.
    #[test]
    fn with_a_login_and_a_key_a_pick_goes_where_it_went() {
        let both = google_refresh(None, Ok(&registry_document()), Some(key_list().as_slice()), 1_792_700_000);
        let listed = super::listed_models(&both);
        let keyed = listed.iter().find(|row| row.id == "gemini-3.7-pro-preview").expect("the key's own Pro is listed");
        assert!(keyed.api_key_only, "and goes over the key");
        let value = overlay_value(&both, UpdatePolicy::Auto);
        assert_eq!(alias_target(&value, "gemini-3.7-pro-preview").as_deref(), Some("gemini-3.7-pro-preview"));
        assert!(!both.withdrawn.iter().any(|row| row.id == "gemini-3.1-pro-preview"));
        assert!(
            !listed.iter().any(|row| row.id == "gemini-3.1-pro-preview"),
            "no key row stands for the shipped id: it stays the login's"
        );
    }

    /// (f) With both the login and a key a Gemini alias lands on the login's
    /// release, never on one only the key's list names (t-71998). Before,
    /// `gemini-pro` moved to the key's newer Pro, and with it from the login
    /// to the key. The reach says which way each name goes.
    #[test]
    fn with_a_login_and_a_key_the_gemini_aliases_stay_on_the_logins_releases() {
        let both = google_refresh(None, Ok(&registry_document()), Some(key_list().as_slice()), 1_792_700_000);
        let value = overlay_value(&both, UpdatePolicy::Auto);
        assert_eq!(alias_target(&value, "gemini-pro").as_deref(), Some("gemini-3.1-pro"), "the login's Pro, not the key's");
        assert_eq!(super::antigravity_reach_in(&both, "gemini-3.7-pro-preview"), super::AntigravityReach::KeyOnly);
        assert_eq!(
            super::antigravity_reach_in(&both, "gemini-3.1-pro-preview"),
            super::AntigravityReach::Renamed("gemini-3.1-pro".to_string())
        );
    }
}
