//! Shared vocabulary for multi-profile AI provider accounts.
//!
//! Claude (`CLAUDE_CONFIG_DIR`) and Codex (`CODEX_HOME`) isolate profiles by
//! pointing each CLI launch at an app-owned home directory. Antigravity (`agy`)
//! stores its login in a single machine-wide native slot (macOS Keychain,
//! Windows Credential Manager, or `~/.gemini/antigravity-cli/antigravity-oauth-token`),
//! so multi-profile switching swaps the saved snapshot into that slot.

use serde::{Deserialize, Serialize};

/// How a provider isolates multiple saved OAuth profiles on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileIsolation {
    /// Each profile owns a separate config/home directory selected via env.
    EnvDirectory,
    /// The CLI reads one machine-wide credential slot; selecting swaps it.
    NativeSlotSwap,
}

/// Provider-agnostic summary of a saved profile for account lists and status chips.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    pub signed_in: bool,
    pub active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Short non-identifying display handle for a profile id (`a…6252`), disambiguated
/// against `other_ids` so emails never leak onto status bar chips or logs.
#[must_use]
pub fn short_profile_id(id: &str, other_ids: &[&str]) -> String {
    const HEAD: usize = 1;
    const TAIL: usize = 4;

    let chars: Vec<char> = id.chars().collect();
    if chars.len() <= HEAD + TAIL + 1 {
        return id.to_string();
    }
    let head: String = chars[..HEAD].iter().collect();
    for tail in TAIL..chars.len().saturating_sub(HEAD) {
        let end: String = chars[chars.len() - tail..].iter().collect();
        let collides = other_ids.iter().any(|other| {
            *other != id && other.starts_with(head.as_str()) && other.ends_with(end.as_str())
        });
        if !collides {
            return format!("{head}…{end}");
        }
    }
    id.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_profile_id_truncates_and_disambiguates_against_peers() {
        assert_eq!(short_profile_id("short", &[]), "short");
        assert_eq!(short_profile_id("ag-12345678", &[]), "a…5678");
        assert_eq!(
            short_profile_id("ag-12345678", &["ag-99995678"]),
            "a…45678"
        );
    }

    #[test]
    fn profile_isolation_serializes_in_snake_case() {
        assert_eq!(
            serde_json::to_string(&ProfileIsolation::EnvDirectory).unwrap(),
            "\"env_directory\""
        );
        assert_eq!(
            serde_json::to_string(&ProfileIsolation::NativeSlotSwap).unwrap(),
            "\"native_slot_swap\""
        );
    }
}
