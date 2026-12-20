//! Pure Antigravity (`agy`) multi-profile domain, credential codec,
//! keychain attribute parser, and `agy` CLI usage / login output parsers.
//!
//! No subprocesses, no OS keychain calls, and no filesystem I/O live here.
//! `zerocode-shell` owns the native keyring/file adapters and `VerifiedSecretStore`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::civil::epoch_ms_of_iso;

/// Maximum encoded/decoded credential payload size accepted from native stores.
pub const MAX_CREDENTIAL_BYTES: usize = 64 * 1024;

/// Minimum `agy` version whose `/usage` print command returns quota without billing a model turn.
pub const MIN_USAGE_VERSION: &str = "1.1.11";

/// First `agy` version that ships the dedicated `agy usage --json` subcommand (1.5.22 changelog).
pub const USAGE_SUBCOMMAND_VERSION: &str = "1.5.22";

const GO_KEYRING_BASE64_PREFIX: &str = "go-keyring-base64:";
const GO_KEYRING_HEX_PREFIX: &str = "go-keyring-encoded:";

const WEEKLY_WINDOW_MINUTES: u32 = 10_080;
const SESSION_WINDOW_MINUTES: u32 = 300;

/// Written by the window's opt-in native usage reader.
pub const USAGE_FILE: &str = "antigravity-usage.json";
pub const ACCOUNT_STORE_FILE: &str = "antigravity-accounts.json";

/// One saved Antigravity (`agy`) profile record (secrets live in `VerifiedSecretStore`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityAccount {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default)]
    pub auth_method: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl AntigravityAccount {
    /// Human-readable display label for the account row.
    #[must_use]
    pub fn label(&self) -> String {
        self.email
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.subject
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| self.id.clone())
    }
}

/// Which saved Antigravity profile is currently selected for `agy`'s native slot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravitySelection {
    #[serde(default)]
    pub selected_account_id: Option<String>,
}

/// Cached metadata of the native `agy` slot when ZeroCode last read it, keyed by
/// the keychain attribute fingerprint so listings avoid `-w` secret reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedAntigravityLogin {
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default)]
    pub auth_method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub cannot_refresh: bool,
}

/// Persisted metadata file (`antigravity-accounts.json`). Secrets are never stored here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityAccountStore {
    #[serde(default)]
    pub accounts: Vec<AntigravityAccount>,
    #[serde(default, flatten)]
    pub selection: AntigravitySelection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_login: Option<VerifiedAntigravityLogin>,
}

impl AntigravityAccountStore {
    /// Metadata only. The active login itself belongs to the native CLI.
    #[must_use]
    pub fn active(&self) -> Option<&AntigravityAccount> {
        self.selection
            .selected_account_id
            .as_deref()
            .and_then(|id| self.accounts.iter().find(|account| account.id == id))
    }
}

/// Attribute-only snapshot of `agy`'s macOS Keychain item (no `-w` secret read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainRevision {
    pub fingerprint: String,
    pub created_at: Option<String>,
    pub keychain_path: Option<String>,
    pub stable_from_ms: i64,
    pub settled: bool,
}

/// Decoded Google OAuth identity claims from `id_token` (unverified local label only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleIdentityClaims {
    pub subject: String,
    pub email: Option<String>,
}

/// Parsed native credential JSON stored by `agy`.
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedAntigravityCredential {
    pub contents: String,
    pub auth_method: String,
    pub subject: Option<String>,
    pub email: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<i64>,
}

impl std::fmt::Debug for ParsedAntigravityCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ParsedAntigravityCredential")
            .field("auth_method", &self.auth_method)
            .field("has_subject", &self.subject.is_some())
            .field("has_email", &self.email.is_some())
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

fn tidy(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn base64_decode_standard(encoded: &str) -> Result<Vec<u8>, &'static str> {
    let clean = encoded.trim();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return Err("Antigravity credentials could not be decoded.");
    }
    let val = |byte: u8| -> Result<u32, &'static str> {
        match byte {
            b'A'..=b'Z' => Ok(u32::from(byte - b'A')),
            b'a'..=b'z' => Ok(u32::from(byte - b'a') + 26),
            b'0'..=b'9' => Ok(u32::from(byte - b'0') + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("Antigravity credentials could not be decoded."),
        }
    };
    let bytes = clean.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks_exact(4) {
        let p0 = val(chunk[0])?;
        let p1 = val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if pad2 && !pad3 {
            return Err("Antigravity credentials could not be decoded.");
        }
        let p2 = if pad2 { 0 } else { val(chunk[2])? };
        let p3 = if pad3 { 0 } else { val(chunk[3])? };
        let word = (p0 << 18) | (p1 << 12) | (p2 << 6) | p3;
        out.push(((word >> 16) & 0xff) as u8);
        if !pad2 {
            out.push(((word >> 8) & 0xff) as u8);
        }
        if !pad3 {
            out.push((word & 0xff) as u8);
        }
    }
    Ok(out)
}

fn base64_encode_standard(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let word = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((word >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((word >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((word >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(word & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64url_decode(encoded: &str) -> Option<Vec<u8>> {
    let val = |byte: u8| -> Option<u32> {
        Some(match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        })
    };
    let mut out = Vec::with_capacity(encoded.len() * 3 / 4);
    let mut held: u32 = 0;
    let mut bits = 0u32;
    for byte in encoded.bytes() {
        if byte == b'=' {
            break;
        }
        held = (held << 6) | val(byte)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((held >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn hex_decode(encoded: &str) -> Result<Vec<u8>, &'static str> {
    if encoded.is_empty() || !encoded.len().is_multiple_of(2) {
        return Err("Antigravity credentials could not be decoded.");
    }
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hex = std::str::from_utf8(pair)
            .ok()
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .ok_or("Antigravity credentials could not be decoded.")?;
        out.push(hex);
    }
    Ok(out)
}

/// Decode `agy`'s keychain payload (`go-keyring-base64:`, `go-keyring-encoded:`, or plain UTF-8 JSON).
pub fn decode_keychain_value(raw: &str) -> Result<String, &'static str> {
    if raw.len() > MAX_CREDENTIAL_BYTES {
        return Err("Antigravity credentials exceed the size limit.");
    }
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix(GO_KEYRING_BASE64_PREFIX) {
        let bytes = base64_decode_standard(rest)?;
        if base64_encode_standard(&bytes) != rest {
            return Err("Antigravity credentials could not be decoded.");
        }
        return String::from_utf8(bytes)
            .map_err(|_| "Antigravity credentials could not be decoded.");
    }
    if let Some(rest) = trimmed.strip_prefix(GO_KEYRING_HEX_PREFIX) {
        let bytes = hex_decode(rest)?;
        return String::from_utf8(bytes)
            .map_err(|_| "Antigravity credentials could not be decoded.");
    }
    Ok(trimmed.to_string())
}

/// Encode `contents` in `go-keyring`'s `go-keyring-base64:` envelope for macOS Keychain storage.
pub fn encode_keychain_value(contents: &str) -> Result<String, &'static str> {
    if contents.len() > MAX_CREDENTIAL_BYTES {
        return Err("Antigravity credentials exceed the size limit.");
    }
    Ok(format!(
        "{GO_KEYRING_BASE64_PREFIX}{}",
        base64_encode_standard(contents.as_bytes())
    ))
}

/// Extract verified-email & subject from a Google OIDC userinfo or JWT payload.
#[must_use]
pub fn read_google_identity_claims(claims: &serde_json::Value) -> Option<GoogleIdentityClaims> {
    let subject = tidy(claims.get("sub").and_then(serde_json::Value::as_str))?;
    let email = if claims
        .get("email_verified")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        tidy(claims.get("email").and_then(serde_json::Value::as_str))
    } else {
        None
    };
    Some(GoogleIdentityClaims { subject, email })
}

fn read_identity_from_id_token(
    id_token: Option<&serde_json::Value>,
) -> Option<GoogleIdentityClaims> {
    let token = id_token?.as_str()?;
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let decoded = base64url_decode(payload_b64)?;
    let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let iss = claims.get("iss").and_then(serde_json::Value::as_str)?;
    if iss != "accounts.google.com" && iss != "https://accounts.google.com" {
        return None;
    }
    read_google_identity_claims(&claims)
}

fn read_expiry_ms(expiry: Option<&serde_json::Value>) -> Option<i64> {
    let text = expiry?.as_str()?.trim();
    if text.is_empty() || text.starts_with("0001-01-01") {
        return None;
    }
    epoch_ms_of_iso(text).filter(|ms| *ms > 0)
}

/// Parse `agy`'s stored credential JSON (both wrapped `StoredToken` and legacy flat shapes).
pub fn parse_native_credential(
    contents: &str,
) -> Result<ParsedAntigravityCredential, &'static str> {
    if contents.len() > MAX_CREDENTIAL_BYTES {
        return Err("Antigravity credentials exceed the size limit.");
    }
    let value: serde_json::Value = serde_json::from_str(contents)
        .map_err(|_| "Antigravity credentials could not be parsed.")?;
    let Some(obj) = value.as_object() else {
        return Err("Antigravity credentials could not be parsed.");
    };
    let legacy = !obj.contains_key("token") && !obj.contains_key("auth_method");
    let token_val = if legacy {
        &value
    } else {
        obj.get("token")
            .ok_or("Antigravity credentials could not be parsed.")?
    };
    let auth_method = match obj.get("auth_method") {
        None => String::new(),
        Some(v) => v
            .as_str()
            .ok_or("Antigravity credentials could not be parsed.")?
            .to_string(),
    };
    let access_token = tidy(
        token_val
            .get("access_token")
            .and_then(serde_json::Value::as_str),
    )
    .ok_or("Antigravity credentials do not include an access token.")?;
    let refresh_token = tidy(
        token_val
            .get("refresh_token")
            .and_then(serde_json::Value::as_str),
    );
    let id_token = obj.get("id_token").or_else(|| token_val.get("id_token"));
    let identity = read_identity_from_id_token(id_token);
    let expires_at_ms = read_expiry_ms(token_val.get("expiry"));

    Ok(ParsedAntigravityCredential {
        contents: contents.to_string(),
        auth_method,
        subject: identity.as_ref().map(|id| id.subject.clone()),
        email: identity.and_then(|id| id.email),
        access_token,
        refresh_token,
        expires_at_ms,
    })
}

/// Parse `/usr/bin/security find-generic-password` attribute output (without `-w`).
#[must_use]
pub fn parse_macos_keychain_attributes(
    stdout: &str,
    started_at_ms: i64,
) -> Option<KeychainRevision> {
    if stdout.trim().is_empty() {
        return None;
    }
    let created_at = extract_timedate_raw(stdout, "\"cdat\"<timedate>=");
    let modified_ms = extract_timedate_ms(stdout, "\"mdat\"<timedate>=");
    let stable_from_ms = modified_ms.map_or(i64::MAX, |ms| ms.saturating_add(1_000));
    let settled = started_at_ms >= stable_from_ms;
    let keychain_path = stdout.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("keychain:")?.trim();
        rest.strip_prefix('"')?
            .strip_suffix('"')
            .map(str::to_string)
    });
    let fingerprint = format!("{:x}", Sha256::digest(stdout.as_bytes()));
    Some(KeychainRevision {
        fingerprint,
        created_at,
        keychain_path,
        stable_from_ms,
        settled,
    })
}

fn extract_timedate_raw(stdout: &str, needle: &str) -> Option<String> {
    let (_, after) = stdout.split_once(needle)?;
    let (_, quoted) = after.split_once('"')?;
    let stamp: String = quoted.chars().take(15).collect();
    (stamp.len() == 15 && stamp.ends_with('Z') && stamp[..14].chars().all(|c| c.is_ascii_digit()))
        .then_some(stamp)
}

fn extract_timedate_ms(stdout: &str, needle: &str) -> Option<i64> {
    let stamp = extract_timedate_raw(stdout, needle)?;
    let iso = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &stamp[0..4],
        &stamp[4..6],
        &stamp[6..8],
        &stamp[8..10],
        &stamp[10..12],
        &stamp[12..14]
    );
    epoch_ms_of_iso(&iso)
}

/// Find an existing saved account that represents the same Google identity.
/// Matches `subject` first (stable across email changes), then case-insensitive `email`.
#[must_use]
pub fn duplicate_of<'a>(
    accounts: &'a [AntigravityAccount],
    subject: Option<&str>,
    email: Option<&str>,
) -> Option<&'a AntigravityAccount> {
    if let Some(sub) = tidy(subject)
        && let Some(found) = accounts
            .iter()
            .find(|account| account.subject.as_deref().map(str::trim) == Some(sub.as_str()))
    {
        return Some(found);
    }
    if let Some(mail) = tidy(email) {
        let target = mail.to_ascii_lowercase();
        return accounts.iter().find(|account| {
            account
                .email
                .as_deref()
                .is_some_and(|held| held.trim().to_ascii_lowercase() == target)
        });
    }
    None
}

/* ---- agy CLI version & usage output parsing ----------------------------- */

/// Parse a dotted semantic version (`1.5.23`) from `agy --version` output.
#[must_use]
pub fn parse_cli_version(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|token| {
        let trimmed =
            token.trim_matches(|glyph: char| matches!(glyph, 'v' | 'V' | ',' | '(' | ')' | ';'));
        let parts: Vec<&str> = trimmed.split('.').collect();
        let plausible = parts.len() >= 2
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
        plausible.then(|| trimmed.to_string())
    })
}

/// Compare two dotted numeric versions numerically (`1.10.0 >= 1.5.22`).
#[must_use]
pub fn version_at_least(found: &str, minimum: &str) -> bool {
    let parse_parts = |version: &str| -> Vec<u64> {
        version
            .split('.')
            .map(|part| part.trim().parse::<u64>().unwrap_or(0))
            .collect()
    };
    let a = parse_parts(found);
    let b = parse_parts(minimum);
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av != bv {
            return av > bv;
        }
    }
    true
}

/// One parsed quota pool bucket from `agy usage --json` or `agy -p /usage --output-format json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAgyBucket {
    pub id: String,
    pub name: String,
    pub used_percent: u8,
    pub window_minutes: u32,
    pub resets_at: Option<i64>,
}

/// Parsed usage response from `agy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAgyUsage {
    pub session: Option<ParsedAgyBucket>,
    pub weekly: Option<ParsedAgyBucket>,
    pub buckets: Vec<ParsedAgyBucket>,
    pub description: Option<String>,
}

fn window_minutes_for(window: Option<&str>) -> u32 {
    match window {
        Some("weekly") => WEEKLY_WINDOW_MINUTES,
        Some("5h") => SESSION_WINDOW_MINUTES,
        _ => 0,
    }
}

fn strip_pool_direction_suffix(label: Option<String>) -> Option<String> {
    let text = label?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

fn format_bucket_name(group_name: &str, bucket_name: Option<String>, siblings: usize) -> String {
    let label = strip_pool_direction_suffix(bucket_name);
    if siblings <= 1 {
        return group_name.to_string();
    }
    match label {
        Some(label) => format!("{group_name} · {label}"),
        None => group_name.to_string(),
    }
}

fn most_constrained(buckets: &[ParsedAgyBucket], window_minutes: u32) -> Option<ParsedAgyBucket> {
    buckets
        .iter()
        .filter(|bucket| bucket.window_minutes == window_minutes)
        .max_by(|a, b| {
            a.used_percent.cmp(&b.used_percent).then_with(|| {
                let a_reset = a.resets_at.unwrap_or(i64::MAX);
                let b_reset = b.resets_at.unwrap_or(i64::MAX);
                b_reset.cmp(&a_reset)
            })
        })
        .cloned()
}

/// Parse one JSON envelope produced by `agy usage --json` or `agy -p /usage --output-format json`.
#[must_use]
pub fn parse_agy_usage_envelope(value: &serde_json::Value) -> Option<ParsedAgyUsage> {
    if value.get("status").and_then(serde_json::Value::as_str) != Some("SUCCESS") {
        return None;
    }
    let command = value.get("command")?;
    if command.get("name").and_then(serde_json::Value::as_str) != Some("usage") {
        return None;
    }
    let data = command.get("data")?;
    let groups = data.get("groups")?.as_array()?;
    let mut parsed = Vec::new();
    for group in groups {
        let Some(group_name) = tidy(group.get("name").and_then(serde_json::Value::as_str)) else {
            continue;
        };
        let Some(raw_buckets) = group.get("buckets").and_then(serde_json::Value::as_array) else {
            continue;
        };
        let enabled: Vec<&serde_json::Value> = raw_buckets
            .iter()
            .filter(|bucket| {
                bucket.is_object()
                    && bucket.get("disabled").and_then(serde_json::Value::as_bool) != Some(true)
            })
            .collect();
        let siblings = enabled.len();
        for bucket in enabled {
            let Some(id) = tidy(bucket.get("id").and_then(serde_json::Value::as_str)) else {
                continue;
            };
            let Some(fraction) = bucket
                .get("remaining_fraction")
                .and_then(serde_json::Value::as_f64)
                .filter(|f| f.is_finite())
            else {
                continue;
            };
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "fraction is clamped to [0, 1] so (1 - fraction) * 100 fits in 0..=100"
            )]
            let used_percent = ((1.0 - fraction) * 100.0).round().clamp(0.0, 100.0) as u8;
            let bucket_name = tidy(bucket.get("name").and_then(serde_json::Value::as_str));
            let window_minutes =
                window_minutes_for(bucket.get("window").and_then(serde_json::Value::as_str));
            let resets_at = bucket
                .get("reset_time")
                .and_then(serde_json::Value::as_str)
                .and_then(epoch_ms_of_iso);
            parsed.push(ParsedAgyBucket {
                id,
                name: format_bucket_name(&group_name, bucket_name, siblings),
                used_percent,
                window_minutes,
                resets_at,
            });
        }
    }
    if !groups.is_empty() && parsed.is_empty() {
        return None;
    }
    Some(ParsedAgyUsage {
        session: most_constrained(&parsed, SESSION_WINDOW_MINUTES),
        weekly: most_constrained(&parsed, WEEKLY_WINDOW_MINUTES),
        buckets: parsed,
        description: tidy(data.get("description").and_then(serde_json::Value::as_str)),
    })
}

fn find_in_stdout_envelopes<T>(
    stdout: &str,
    mut read: impl FnMut(&serde_json::Value) -> Option<T>,
) -> Option<T> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if let Some(found) = read(&value) {
            return Some(found);
        }
    }
    None
}

/// Scan `agy` stdout lines for a valid usage JSON envelope (ignoring log noise).
#[must_use]
pub fn parse_agy_usage_stdout(stdout: &str) -> Option<ParsedAgyUsage> {
    find_in_stdout_envelopes(stdout, parse_agy_usage_envelope)
}

/// Extract error text from an `{"status":"ERROR","error":...}` envelope.
#[must_use]
pub fn read_agy_error_envelope(stdout: &str) -> Option<String> {
    find_in_stdout_envelopes(stdout, |value| {
        if value.get("status").and_then(serde_json::Value::as_str) == Some("ERROR") {
            tidy(value.get("error").and_then(serde_json::Value::as_str))
        } else {
            None
        }
    })
}

/// Detect whether `agy` ran a billed model turn instead of the local `/usage` command.
#[must_use]
pub fn stdout_shows_model_turn(stdout: &str) -> bool {
    find_in_stdout_envelopes(stdout, |value| {
        let turns = value
            .get("num_turns")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let conv = tidy(
            value
                .get("conversation_id")
                .and_then(serde_json::Value::as_str),
        );
        (turns > 0 || conv.is_some()).then_some(())
    })
    .is_some()
}

/// Detect whether `agy` stderr indicates it attempted an interactive browser sign-in.
#[must_use]
pub fn stderr_shows_interactive_sign_in(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("accounts.google.com")
        || lower.contains("please visit the following url")
        || lower.contains("authorization code")
        || lower.contains("interactive sign-in")
        || lower.contains("not signed in")
}

/// Extract a Google OAuth URL printed by `agy acp --login`.
#[must_use]
pub fn extract_agy_login_url(line: &str) -> Option<String> {
    for token in line.split_whitespace() {
        let candidate =
            token.trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | ','));
        if candidate.starts_with("https://accounts.google.com/")
            && let Ok(parsed) = url::Url::parse(candidate)
            && parsed.host_str() == Some("accounts.google.com")
        {
            return Some(parsed.to_string());
        }
    }
    None
}

/// Extract the authorization code or callback redirect URL pasted by the user for `agy acp --login`.
#[must_use]
pub fn extract_agy_login_answer(pasted: &str) -> Option<String> {
    let trimmed = pasted.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c == '\n' || c == '\r') {
        return None;
    }
    if let Ok(parsed) = url::Url::parse(trimmed)
        && parsed
            .query_pairs()
            .any(|(key, value)| key == "code" && !value.trim().is_empty())
    {
        return Some(trimmed.to_string());
    }
    (!trimmed.contains(char::is_whitespace)).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_jwt(iss: &str, sub: &str, email: &str, verified: bool) -> String {
        let header = base64_encode_standard(br#"{"alg":"RS256"}"#);
        let payload = serde_json::json!({
            "iss": iss,
            "sub": sub,
            "email": email,
            "email_verified": verified,
        })
        .to_string();
        let payload_b64 = base64_encode_standard(payload.as_bytes())
            .replace('+', "-")
            .replace('/', "_")
            .trim_end_matches('=')
            .to_string();
        format!("{header}.{payload_b64}.sig")
    }

    #[test]
    fn keychain_codec_round_trips_base64_and_reads_hex_and_plain() {
        let json = r#"{"auth_method":"oauth","token":{"access_token":"tok"}}"#;
        let encoded = encode_keychain_value(json).unwrap();
        assert!(encoded.starts_with(GO_KEYRING_BASE64_PREFIX));
        assert_eq!(decode_keychain_value(&encoded).unwrap(), json);

        let hex: String = json.bytes().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            decode_keychain_value(&format!("{GO_KEYRING_HEX_PREFIX}{hex}")).unwrap(),
            json
        );
        assert_eq!(decode_keychain_value(json).unwrap(), json);
    }

    #[test]
    fn native_credential_parser_handles_wrapped_legacy_and_zero_expiry() {
        let jwt = sample_jwt(
            "https://accounts.google.com",
            "sub-1",
            "user@example.com",
            true,
        );
        let wrapped = serde_json::json!({
            "auth_method": "oauth-personal",
            "token": {
                "access_token": "acc-1",
                "refresh_token": "ref-1",
                "id_token": jwt,
                "expiry": "0001-01-01T00:00:00Z"
            }
        })
        .to_string();
        let parsed = parse_native_credential(&wrapped).unwrap();
        assert_eq!(parsed.auth_method, "oauth-personal");
        assert_eq!(parsed.subject.as_deref(), Some("sub-1"));
        assert_eq!(parsed.email.as_deref(), Some("user@example.com"));
        assert_eq!(parsed.refresh_token.as_deref(), Some("ref-1"));
        assert_eq!(parsed.expires_at_ms, None);

        let legacy = serde_json::json!({
            "access_token": "acc-2",
            "expiry": "2026-12-04T01:00:00Z"
        })
        .to_string();
        let parsed_legacy = parse_native_credential(&legacy).unwrap();
        assert_eq!(parsed_legacy.auth_method, "");
        assert!(parsed_legacy.expires_at_ms.is_some());
    }

    #[test]
    fn macos_keychain_attribute_parser_reads_dates_and_settlement() {
        let sample = concat!(
            "keychain: \"/Users/dev/Library/Keychains/login.keychain-db\"\n",
            "attributes:\n",
            "    \"cdat\"<timedate>=0x32303236313230343030303030305A00  \"20261204000000Z\"\n",
            "    \"mdat\"<timedate>=0x32303236313230343030303030355A00  \"20261204000005Z\"\n",
        );
        let mdat_ms = epoch_ms_of_iso("2026-12-04T00:00:05Z").unwrap();
        let unsettled = parse_macos_keychain_attributes(sample, mdat_ms + 500).unwrap();
        assert!(!unsettled.settled);
        assert_eq!(unsettled.created_at.as_deref(), Some("20261204000000Z"));
        assert_eq!(
            unsettled.keychain_path.as_deref(),
            Some("/Users/dev/Library/Keychains/login.keychain-db")
        );

        let settled = parse_macos_keychain_attributes(sample, mdat_ms + 1_000).unwrap();
        assert!(settled.settled);
        assert_eq!(settled.fingerprint, unsettled.fingerprint);
    }

    #[test]
    fn usage_envelope_parser_maps_5h_and_weekly_and_drops_disabled() {
        let stdout = r#"
debug noise line
{"status":"SUCCESS","command":{"name":"usage","data":{"description":"Plan","groups":[{"name":"Gemini","buckets":[{"id":"g-5h","name":"5h","window":"5h","remaining_fraction":0.75,"reset_time":"2026-12-04T05:00:00Z"},{"id":"g-w","name":"Weekly","window":"weekly","remaining_fraction":0.4,"reset_time":"2026-12-10T00:00:00Z"},{"id":"g-off","name":"Disabled","window":"5h","remaining_fraction":0.0,"disabled":true}]}]}}}
"#;
        let parsed = parse_agy_usage_stdout(stdout).unwrap();
        assert_eq!(parsed.buckets.len(), 2);
        assert_eq!(parsed.session.as_ref().unwrap().used_percent, 25);
        assert_eq!(parsed.session.as_ref().unwrap().window_minutes, 300);
        assert_eq!(parsed.weekly.as_ref().unwrap().used_percent, 60);
        assert_eq!(parsed.weekly.as_ref().unwrap().window_minutes, 10_080);
        assert_eq!(parsed.buckets[0].name, "Gemini · 5h");
    }

    #[test]
    fn version_and_turn_evidence_guards_work() {
        assert_eq!(
            parse_cli_version("agy version 1.5.23"),
            Some("1.5.23".to_string())
        );
        assert!(version_at_least("1.5.23", MIN_USAGE_VERSION));
        assert!(version_at_least("1.5.22", USAGE_SUBCOMMAND_VERSION));
        assert!(!version_at_least("1.5.21", USAGE_SUBCOMMAND_VERSION));
        assert!(!version_at_least("1.1.10", MIN_USAGE_VERSION));
        assert!(stdout_shows_model_turn(r#"{"num_turns":1}"#));
        assert!(stdout_shows_model_turn(r#"{"conversation_id":"c-1"}"#));
        assert!(!stdout_shows_model_turn(r#"{"num_turns":0}"#));
    }

    #[test]
    fn login_url_and_answer_extractors_accept_url_or_code() {
        let url = extract_agy_login_url(
            "Open https://accounts.google.com/o/oauth2/v2/auth?client_id=abc to sign in",
        )
        .unwrap();
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth"));
        assert_eq!(
            extract_agy_login_answer("http://localhost:51121/oauth-callback?code=4/abc&state=xyz")
                .as_deref(),
            Some("http://localhost:51121/oauth-callback?code=4/abc&state=xyz")
        );
        assert_eq!(
            extract_agy_login_answer("  4/raw-code  ").as_deref(),
            Some("4/raw-code")
        );
        assert_eq!(extract_agy_login_answer("   "), None);
    }
}
