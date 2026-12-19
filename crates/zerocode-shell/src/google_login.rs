//! This machine's Google login — the store zo owns, as this window reads it.
//!
//! zo signs in with `zo login google` and keeps the result under
//! `google_code_assist_oauth` in `${ZO_CONFIG_HOME:-~/.zo}/credentials.json`.
//! This window only reads that entry: where it lives, what is on file, and a
//! fresh access token when the stored one is spent. Writing it is zo's
//! (`zo-ide/crates/api/src/oauth_store.rs`), under zo's lock.
//!
//! No token is ever logged or put in an error sentence. What comes back out
//! of this module for a person to read is an email address and a clock.

use std::path::{Path, PathBuf};

use crate::usage_http;

/// The one top-level key this login lives under, in zo's spelling.
const OAUTH_KEY: &str = "google_code_assist_oauth";

/// Antigravity IDE's installed-app OAuth client, the same pair zo signs in
/// with (`zo-ide/crates/api/src/providers/gemini_code_assist.rs`). A refresh
/// token renews only through the client it was issued to.
const CLIENT_ID: &str = "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";

/// The client's secret is given to the build, not written in this source: no
/// credential goes into git, though Google documents an installed-app secret
/// as non-confidential (RFC 8252 §8.5). The release lane sets
/// `ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET` for the app it builds
/// (`tools/release/lane.sh`) — the name zo's build reads too — so a published
/// window can renew a token. A window built without it has no client:
/// [`client_secret`] answers [`NO_CLIENT`] and nothing is sent.
const CLIENT_SECRET: Option<&str> = option_env!("ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET");

/// What a window built without the client's secret says where a token
/// refresh would have started.
pub(crate) const NO_CLIENT: &str =
    "이 빌드에는 Google 로그인 클라이언트가 없습니다 — 발행된 ZeroCode를 쓰세요";

/// The secret this build refreshes with, or [`NO_CLIENT`]. A value set empty at
/// build time is none: the id is never sent without its secret.
fn client_secret() -> Result<&'static str, &'static str> {
    client_secret_from(CLIENT_SECRET)
}

/// [`client_secret`] over the built-in value, so the tests hold both cases
/// without the real one.
fn client_secret_from(built_in: Option<&str>) -> Result<&str, &'static str> {
    built_in
        .map(str::trim)
        .filter(|secret| !secret.is_empty())
        .ok_or(NO_CLIENT)
}

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

/// The scope Antigravity's agent road asks for beyond the five zo requests.
///
/// Measured 2026-09-03: it is registered on this client and consented to. It
/// is also the one scope a login made by zo does NOT carry, which is what
/// [`Standing::scoped_for_agents`] tells apart — the quota gauge only needs
/// `cloud-platform`, so nothing else can.
const AGENT_SCOPE: &str = "https://www.googleapis.com/auth/aicode";

/// A refresh is asked for this many seconds before expiry, so a token that
/// dies mid-request is renewed before the request rather than after it.
const REFRESH_SLOP_SECONDS: u64 = 60;

/// The token set as zo writes it: four camelCase fields and nothing else.
///
/// Written in zo's shape on purpose. This entry is read by zo's own
/// `StoredOAuthCredentials` and rewritten by it on every refresh, so a field
/// of ours would be silently dropped the first time zo renews the token — a
/// place to cache something is not what this file is.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Credentials {
    pub(crate) access_token: String,
    #[serde(default)]
    pub(crate) refresh_token: Option<String>,
    /// Unix SECONDS, which is what zo stores — the rest of this window counts
    /// in milliseconds, so every crossing here is explicit.
    #[serde(default)]
    pub(crate) expires_at: Option<u64>,
    #[serde(default)]
    pub(crate) scopes: Vec<String>,
}

impl Credentials {
    /// Whether the consent behind this login covers the agent road.
    ///
    /// An empty list is not a verdict: an entry written before scopes were
    /// recorded knows nothing about its own consent, and alarming on "unknown"
    /// would send everybody through a sign-in they may not need.
    fn covers_agent_road(&self) -> bool {
        self.scopes.is_empty() || self.scopes.iter().any(|scope| scope == AGENT_SCOPE)
    }

    fn expired_at(&self, now_seconds: u64) -> bool {
        self.expires_at
            .is_some_and(|expires| expires <= now_seconds)
    }
}

/* ---- where it lives ----------------------------------------------------- */

/// zo's credentials file, or `None` on a machine with no home at all.
pub(crate) fn credentials_path() -> Option<PathBuf> {
    credentials_path_from(
        std::env::var_os("ZO_CONFIG_HOME").as_deref().map(Path::new),
        dirs::home_dir().as_deref(),
    )
}

pub(crate) fn credentials_path_from(
    config_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    config_home
        .map(Path::to_path_buf)
        .or_else(|| home.map(|home| home.join(".zo")))
        .map(|root| root.join("credentials.json"))
}

/// The login on file, `None` when the file or the key is absent.
pub(crate) fn read(path: &Path) -> Result<Option<Credentials>, String> {
    match read_root(path)?.get(OAUTH_KEY) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| error.to_string()),
    }
}

/// The whole root object; [`read`] takes its one key out of it.
fn read_root(path: &Path) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error.to_string()),
    };
    if raw.trim().is_empty() {
        return Ok(Default::default());
    }
    match serde_json::from_str(&raw).map_err(|error| error.to_string())? {
        serde_json::Value::Object(root) => Ok(root),
        _ => Err("zo 자격 증명 파일이 JSON 객체가 아닙니다".to_string()),
    }
}

/* ---- what is on file ---------------------------------------------------- */

/// This machine's Google login, as read from zo's file.
///
/// Pure over its inputs — the file's word and the cached name — so the two
/// judgements a person acts on (is it renewable, does it cover the agent
/// road) are decided in one place and can be tested without a login.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Standing {
    pub(crate) signed_in: bool,
    /// The name cached in this window's settings; never fetched here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) email: Option<String>,
    /// Unix seconds, as stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<u64>,
    pub(crate) expired: bool,
    /// Whether the access token can be renewed without a person. A login with
    /// no refresh token is one browser round trip from being dead.
    pub(crate) renewable: bool,
    pub(crate) scoped_for_agents: bool,
    /// The file both products share.
    pub(crate) store: String,
    /// Why the store could not be read, when it could not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

fn signed_out(store: String, error: Option<String>) -> Standing {
    Standing {
        signed_in: false,
        email: None,
        expires_at: None,
        expired: false,
        renewable: false,
        scoped_for_agents: true,
        store,
        error,
    }
}

/// What is on file now.
pub(crate) fn standing(path: Option<&Path>, email: Option<String>, now_ms: i64) -> Standing {
    let Some(path) = path else {
        return signed_out(String::new(), Some("홈 폴더를 찾지 못했습니다".to_string()));
    };
    let store = path.to_string_lossy().into_owned();
    let held = match read(path) {
        Ok(Some(held)) => held,
        Ok(None) => return signed_out(store, None),
        Err(error) => return signed_out(store, Some(error)),
    };
    let now_seconds = u64::try_from(now_ms.max(0)).unwrap_or_default() / 1_000;
    Standing {
        signed_in: true,
        email: email.filter(|name| !name.trim().is_empty()),
        expires_at: held.expires_at,
        expired: held.expired_at(now_seconds),
        renewable: held
            .refresh_token
            .as_deref()
            .is_some_and(|token| !token.is_empty()),
        scoped_for_agents: held.covers_agent_road(),
        store,
        error: None,
    }
}

/* ---- the tokens --------------------------------------------------------- */

/// `application/x-www-form-urlencoded`, by hand — this build of reqwest
/// carries no form encoder, and the bodies on this road are four fields each.
/// Unreserved bytes ride bare; everything else is `%XX`. A refresh token is
/// URL-safe in practice, but "in practice" is not a contract.
fn form_encoded(fields: &[(&str, &str)]) -> String {
    fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for byte in text.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    out.push(byte as char);
                }
                other => out.push_str(&format!("%{other:02X}")),
            }
        }
        out
    }
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", escape(name), escape(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Why a refresh gave no access token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unrenewed {
    /// This build has no client to refresh with ([`NO_CLIENT`]); nothing was sent.
    NoClient,
    /// The refresh was sent and did not come back with a token — whatever the
    /// kind, the road it came back on already named it.
    Failed,
}

/// What renews a spent access token: [`refreshed_access_token`], or a test's
/// stand-in for Google.
pub(crate) type Refresher = dyn Fn(&str, i64) -> Result<String, Unrenewed>;

/// Swap a refresh token for a fresh access token.
pub(crate) fn refreshed_access_token(
    refresh_token: &str,
    now_ms: i64,
) -> Result<String, Unrenewed> {
    let secret = client_secret().map_err(|_| Unrenewed::NoClient)?;
    let form = form_encoded(&[
        ("client_id", CLIENT_ID),
        ("client_secret", secret),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ]);
    let body = usage_http::post_form(TOKEN_URL, form, now_ms).map_err(|_| Unrenewed::Failed)?;
    body.get("access_token")
        .and_then(|token| token.as_str())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .ok_or(Unrenewed::Failed)
}

/// Whether the stored access token has to be renewed before it is used.
///
/// The margin is what makes a token that would die mid-request get renewed
/// BEFORE the request rather than after it. Named here because the gauge
/// decides the same thing behind its own test seam
/// ([`crate::usage_antigravity`]) — one margin, two refreshers.
pub(crate) fn needs_refresh(held: &Credentials, now_ms: i64) -> bool {
    let now_seconds = u64::try_from(now_ms.max(0)).unwrap_or_default() / 1_000;
    held.access_token.is_empty()
        || held
            .expires_at
            .is_some_and(|expires| expires <= now_seconds.saturating_add(REFRESH_SLOP_SECONDS))
}

/// A bearer good right now, renewed through `refresh` first when the stored
/// one is spent ([`needs_refresh`]): the road agy's login asks Google who it
/// is by (review 1.1.200, round 4, item 2).
pub(crate) fn usable_token_with(
    held: &Credentials,
    now_ms: i64,
    refresh: &Refresher,
) -> Option<String> {
    if !needs_refresh(held, now_ms) {
        return Some(held.access_token.clone());
    }
    refresh(held.refresh_token.as_deref()?, now_ms).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials() -> Credentials {
        Credentials {
            access_token: "at".to_string(),
            refresh_token: Some("rt".to_string()),
            expires_at: Some(1_800_000_000),
            scopes: vec![
                "https://www.googleapis.com/auth/cloud-platform".to_string(),
                AGENT_SCOPE.to_string(),
            ],
        }
    }

    /// A login on file in zo's shape — what `zo login google` leaves for this
    /// window to read.
    fn put_on_file(path: &Path, held: &Credentials) {
        let mut root = serde_json::Map::new();
        root.insert(
            OAUTH_KEY.to_string(),
            serde_json::to_value(held).expect("a login"),
        );
        std::fs::write(path, serde_json::Value::Object(root).to_string()).expect("write the login");
    }

    /// The secret is the build's, never this source's: with one the client
    /// is whole, and without one — or with one set empty at build time — the
    /// answer is the sentence that names the published build. Neither case
    /// reads the real value.
    #[test]
    fn the_client_secret_is_the_builds_and_none_is_said_not_sent() {
        assert_eq!(
            client_secret_from(Some("built-in-for-test")),
            Ok("built-in-for-test")
        );
        for missing in [None, Some(""), Some("   ")] {
            assert_eq!(client_secret_from(missing), Err(NO_CLIENT), "{missing:?}");
        }
        assert!(NO_CLIENT.contains("발행된"), "{NO_CLIENT}");
    }

    /// Without a client nothing goes out: the refresh asks before it posts.
    /// Read from the source because the real road talks to Google, which a
    /// test may not do.
    #[test]
    fn a_build_without_a_client_asks_before_any_request() {
        let source = include_str!("google_login.rs");
        let (shipped, _) = source.split_once("#[cfg(test)]").expect("the test module");
        let body = &shipped[shipped
            .find("pub(crate) fn refreshed_access_token(")
            .expect("the refresh")..];
        let ask = body
            .find("client_secret().map_err(|_| Unrenewed::NoClient)?;")
            .expect("the refresh asks for the client");
        let post = body
            .find("usage_http::post_form(")
            .expect("the refresh posts");
        assert!(
            ask < post,
            "the refresh must ask for the client before it posts"
        );
        assert!(
            !shipped.contains("(\"client_secret\", CLIENT_SECRET)"),
            "the form reads the build's value raw, past the check"
        );
    }

    #[test]
    fn credentials_use_the_zo_override_then_the_dot_zo_default() {
        assert_eq!(
            credentials_path_from(Some(Path::new("/config")), Some(Path::new("/home/me"))),
            Some(PathBuf::from("/config/credentials.json"))
        );
        assert_eq!(
            credentials_path_from(None, Some(Path::new("/home/me"))),
            Some(PathBuf::from("/home/me/.zo/credentials.json"))
        );
        assert_eq!(credentials_path_from(None, None), None);
    }

    /// The store's word turned into the two judgements a person acts on.
    #[test]
    fn a_standing_names_what_is_wrong_with_the_login() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("credentials.json");
        let now_ms = 1_800_000_000_000;

        let none = standing(Some(&path), None, now_ms);
        assert!(!none.signed_in && none.error.is_none());
        assert_eq!(none.store, path.to_string_lossy());

        put_on_file(&path, &credentials());
        let held = standing(Some(&path), Some("me@example.com".to_string()), now_ms);
        assert!(held.signed_in && held.renewable && held.scoped_for_agents);
        assert_eq!(held.email.as_deref(), Some("me@example.com"));
        // 1_800_000_000 seconds is exactly now, so it is spent.
        assert!(held.expired);

        // A login zo made: no agent road.
        let mut narrow = credentials();
        narrow.scopes.retain(|scope| scope != AGENT_SCOPE);
        narrow.expires_at = Some(1_900_000_000);
        put_on_file(&path, &narrow);
        let narrow = standing(Some(&path), None, now_ms);
        assert!(narrow.signed_in && !narrow.scoped_for_agents && !narrow.expired);
        assert_eq!(
            narrow.email, None,
            "a login with no cached name claimed one"
        );

        // A login that cannot be renewed is one round trip from dead.
        let mut stranded = credentials();
        stranded.refresh_token = None;
        put_on_file(&path, &stranded);
        assert!(!standing(Some(&path), None, now_ms).renewable);

        // An entry from before scopes were recorded knows nothing about its
        // own consent, and "unknown" must not read as "missing".
        let mut silent = credentials();
        silent.scopes.clear();
        put_on_file(&path, &silent);
        assert!(standing(Some(&path), None, now_ms).scoped_for_agents);

        // A file that is not JSON says so instead of reading as signed out.
        std::fs::write(&path, "not json").expect("break it");
        let broken = standing(Some(&path), None, now_ms);
        assert!(!broken.signed_in && broken.error.is_some());
    }

    /// The hand-rolled form body escapes what a token may legally carry.
    #[test]
    fn the_form_body_escapes_reserved_bytes() {
        assert_eq!(
            form_encoded(&[("grant_type", "refresh_token"), ("t", "a/b+c=&d 한")]),
            "grant_type=refresh_token&t=a%2Fb%2Bc%3D%26d%20%ED%95%9C"
        );
    }

    /// A token still in date is used as it is; a spent one is refreshed, and
    /// a spent one with nothing to refresh with is nothing.
    #[test]
    fn a_spent_token_needs_a_refresh_and_a_fresh_one_does_not() {
        let now_ms = 1_800_000_000_000;
        let no_refresh: &Refresher = &|_, _| panic!("nothing here may ask Google for a token");
        let mut held = credentials();
        held.expires_at = Some(1_800_000_000 + REFRESH_SLOP_SECONDS + 1);
        assert_eq!(
            usable_token_with(&held, now_ms, no_refresh).as_deref(),
            Some("at")
        );
        // Inside the margin counts as spent — a token that dies mid-request is
        // renewed before the request, not after it.
        held.expires_at = Some(1_800_000_000 + REFRESH_SLOP_SECONDS);
        held.refresh_token = None;
        assert_eq!(usable_token_with(&held, now_ms, no_refresh), None);
    }
}
