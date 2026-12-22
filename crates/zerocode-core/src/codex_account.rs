//! More than one Codex account, and which one an agent runs as.
//!
//! The Claude half is in [`crate::account`]; this is the same idea against a
//! different CLI, and it is a different module rather than a flag because the
//! two mechanisms only *look* alike. Measured from Orca **1.4.164**'s
//! `CodexAccountService` (out/main/index.js:215690-216480) and its env patch
//! (:33698-33740).
//!
//! What is the same: an account is a DIRECTORY, adding one is running the CLI's
//! own login against that directory, and switching is naming a different one on
//! the next launch. The variable is `CODEX_HOME` rather than
//! `CLAUDE_CONFIG_DIR`.
//!
//! What is different, and why this is not a parameter on the other module:
//!
//! 1. **Where the name comes from.** Claude writes `oauthAccount` into a
//!    settings file as plain fields. Codex writes `auth.json` whose `tokens.
//!    id_token` is a JWT, and the email is a CLAIM inside it — so naming an
//!    account means decoding a token payload rather than reading a field.
//! 2. **Two kinds of login.** `auth.json` may hold an `OPENAI_API_KEY` instead
//!    of OAuth tokens, and that account HAS no email. Orca reports it as
//!    `authKind: "api-key"` and shows it without one (:215869).
//! 3. **The managed home is a whole home**, config included — Orca seeds the
//!    person's own `config.toml` into it and re-syncs it
//!    (`syncCanonicalConfigIntoManagedHome`, :216018). A managed home with no
//!    config is a Codex that has lost the person's settings, which is the same
//!    failure the Claude half had with onboarding.
//!
//! This module is the pure part: identity out of an `auth.json`, and which
//! account is chosen. The directories, the login subprocess, the launch's
//! environment and the storage are the shell's. **No credential is ever read
//! for anything but the name** — the access and refresh tokens are not parsed,
//! not kept, and not returned.

use serde::{Deserialize, Serialize};

use crate::account::{login_label, tidy, token_claims};

/// The variable that decides which home the Codex CLI uses.
pub const HOME_VAR: &str = "CODEX_HOME";

/// The file the CLI writes its login into, inside that home.
pub const AUTH_FILE: &str = "auth.json";

/// What that file's `auth_mode` says of a ChatGPT sign-in.
const CHATGPT_AUTH_MODE: &str = "chatgpt";

/// Where the window remembers the accounts it holds and which one is chosen —
/// one file in the app's data folder ([`crate::app::IDENTIFIER`]).
///
/// Spelled here because it is read from BOTH sides of the window/agent
/// boundary: the window writes it, and a zo running outside a pane reads it to
/// find the account the person is signed in to (t-5777).
pub const STORE_FILE: &str = "codex-accounts.json";

/// The shared Codex home every ZeroCode pane runs in, below the app's data
/// folder: `codex-runtime-home/home`.
///
/// Two segments, so no caller can accidentally name the person's own
/// `~/.codex` — the invariant `zerocode_hookd::codex_mirror::Home` is built on,
/// and the fallback a zo outside a pane borrows when no account is selected.
pub const RUNTIME_HOME_SEGMENTS: [&str; 2] = ["codex-runtime-home", "home"];

/// How an account is signed in.
///
/// Orca's `authKind` (:215822). The distinction is not decoration: an API-key
/// login has no email to show, so a row that insisted on one would call a
/// perfectly good account broken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthKind {
    /// OAuth through the browser — the one with an email in it.
    Oauth,
    /// `OPENAI_API_KEY` in the auth file. Signed in, and nameless.
    ApiKey,
    /// The file is there but says neither.
    None,
}

/// Who logged in, as far as an `auth.json` can say.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexIdentity {
    #[serde(default)]
    pub email: Option<String>,
    /// The ChatGPT account this login belongs to (`tokens.account_id`, else the
    /// `chatgpt_account_id` claim).
    #[serde(default)]
    pub provider_account_id: Option<String>,
    /// The user the token was made for (`chatgpt_user_id`, as the CLI reads it).
    #[serde(default)]
    pub user_id: Option<String>,
    /// The workspace's display name, when the token names one.
    #[serde(default)]
    pub workspace_label: Option<String>,
}

/// Which login this is, for telling two apart: the ChatGPT account it works in
/// and the address of who signed in. Every member of a workspace has its one
/// account id, and a person has one address in all their workspaces. `None` is
/// a key, which names nobody.
pub fn login_id(account_id: Option<&str>, email: Option<&str>) -> Option<String> {
    if account_id.is_none() && email.is_none() {
        return None;
    }
    let email = email.unwrap_or_default().to_ascii_lowercase();
    Some(format!("{}/{email}", account_id.unwrap_or_default()))
}

impl CodexIdentity {
    /// [`login_id`] of whoever signed in.
    pub fn login_id(&self) -> Option<String> {
        login_id(self.provider_account_id.as_deref(), self.email.as_deref())
    }

    /// Whether `other` is this same person in this same ChatGPT account. Two
    /// tokens that both carry a user number are told apart by it, as the CLI
    /// does: an address can change, and the login is still theirs. Two keys
    /// name nobody and are not told apart here.
    pub fn same_login(&self, other: &Self) -> bool {
        match (&self.user_id, &other.user_id) {
            (Some(mine), Some(theirs)) => {
                mine == theirs && self.provider_account_id == other.provider_account_id
            }
            _ => self.login_id() == other.login_id(),
        }
    }

    /// The face a row shows (`login_label`).
    pub fn label(&self) -> Option<String> {
        login_label(self.email.as_deref(), self.workspace_label.as_deref())
    }
}

fn claim<'a>(payload: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    payload.get(key)?.as_str()
}

/// Read an identity out of the CLI's `auth.json`.
///
/// The claims and their fallbacks are Orca's, in Orca's order
/// (`resolveIdentityFromCredentials`, :216451): the email from the token's own
/// `email` claim or the profile claim block, the account id from
/// `tokens.account_id` or the auth claim block, the workspace name from either
/// claim block.
pub fn identity_from_auth(json: &str) -> (AuthKind, CodexIdentity) {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(json) else {
        return (AuthKind::None, CodexIdentity::default());
    };
    // The mode a file names says which of the two it is, and a file that names
    // none is its key's: the CLI's own order (`AuthDotJson::resolved_mode`). A
    // browser sign-in leaves a key beside its tokens whenever the account can
    // have one, and runs on the tokens. A key has no email in it, which is a
    // fact about the login and not a failure to read one.
    if claim(&parsed, "auth_mode") != Some(CHATGPT_AUTH_MODE)
        && tidy(claim(&parsed, API_KEY_VAR)).is_some()
    {
        return (AuthKind::ApiKey, CodexIdentity::default());
    }
    let tokens = parsed.get("tokens");
    let payload = tokens
        .and_then(|held| held.get("id_token"))
        .and_then(|held| held.as_str())
        .and_then(token_claims);
    let Some(payload) = payload else {
        return (AuthKind::None, CodexIdentity::default());
    };
    let auth_claims = payload.get("https://api.openai.com/auth");
    let profile_claims = payload.get("https://api.openai.com/profile");
    fn from_block<'a>(block: Option<&'a serde_json::Value>, key: &str) -> Option<&'a str> {
        block?.get(key)?.as_str()
    }
    let identity = CodexIdentity {
        email: tidy(claim(&payload, "email").or_else(|| from_block(profile_claims, "email"))),
        provider_account_id: tidy(
            tokens
                .and_then(|held| held.get("account_id"))
                .and_then(|held| held.as_str())
                .or_else(|| from_block(auth_claims, "chatgpt_account_id"))
                .or_else(|| claim(&payload, "chatgpt_account_id")),
        ),
        user_id: tidy(
            from_block(auth_claims, "chatgpt_user_id")
                .or_else(|| from_block(auth_claims, "user_id")),
        ),
        workspace_label: tidy(
            from_block(auth_claims, "workspace_name")
                .or_else(|| from_block(profile_claims, "workspace_name")),
        ),
    };
    (AuthKind::Oauth, identity)
}

/// One Codex account this window knows about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexAccount {
    pub id: String,
    /// May be absent: an API-key login has no email, and Orca shows it anyway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    /// Absolute path of the managed home. `CODEX_HOME` is set to exactly this.
    pub home_dir: String,
    pub added_at: i64,
}

impl CodexAccount {
    /// [`login_id`] of the login this row was made with.
    pub fn login_id(&self) -> Option<String> {
        login_id(self.provider_account_id.as_deref(), self.email.as_deref())
    }

    /// Name the row after the login it holds.
    pub fn accept_identity(&mut self, login: CodexIdentity) {
        self.email = login.email;
        self.workspace_label = login.workspace_label;
        self.provider_account_id = login.provider_account_id;
    }

    /// What a row says. An account with no email is named by its workspace, and
    /// failing that by the key it signed in with — never by nothing.
    pub fn label(&self) -> String {
        login_label(self.email.as_deref(), self.workspace_label.as_deref())
            .or_else(|| self.workspace_label.clone())
            .unwrap_or_else(|| "API 키 로그인".to_string())
    }
}

/// The row this login belongs to ([`login_id`]). A key login names nobody, so
/// nothing says it is already here.
pub fn duplicate_of<'a>(
    accounts: &'a [CodexAccount],
    identity: &CodexIdentity,
) -> Option<&'a CodexAccount> {
    let login = Some(identity.login_id()?);
    accounts.iter().find(|account| account.login_id() == login)
}

/// Which account the next launch runs as.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
}

/// The account a launch should use.
///
/// Unlike the Claude half this does NOT fall back to the first account. Orca
/// keeps a real "system default" for Codex — `activeAccountId: null` means the
/// machine's own `~/.codex`, read live and never written (:215812). A selection
/// naming a removed account therefore means "back to the machine's own login",
/// which is a state a person can actually be in here.
pub fn active_account<'a>(
    accounts: &'a [CodexAccount],
    selection: &CodexSelection,
) -> Option<&'a CodexAccount> {
    let named = selection.active.as_deref()?;
    accounts.iter().find(|account| account.id == named)
}

/// The API-key login's name — the key in `auth.json` and the variable in a
/// person's shell. The readiness probe reads the variable as a witness.
///
/// A launch deliberately leaves the variable standing: the Claude half strips
/// the overriding variables because Orca strips them there, and Orca does not
/// strip this one here. A key in the person's shell is how a great many Codex
/// setups work, and removing it because they added an account would break the
/// login they were using before they touched anything.
pub const API_KEY_VAR: &str = "OPENAI_API_KEY";

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    /// Build a token the way the CLI's is built: three base64url segments,
    /// claims in the middle. The signature is never looked at, so it is a word.
    fn token(payload: serde_json::Value) -> String {
        format!(
            "eyJhbGciOiJSUzI1NiJ9.{}.signature-not-read",
            URL_SAFE_NO_PAD.encode(payload.to_string())
        )
    }

    #[test]
    fn a_name_is_read_out_of_the_token_the_cli_wrote() {
        let auth = serde_json::json!({
            "tokens": {
                "id_token": token(serde_json::json!({
                    "email": "dev@example.com",
                    "https://api.openai.com/auth": {
                        "chatgpt_account_id": "acct-1",
                        "chatgpt_user_id": "user-1",
                        "workspace_name": "Example Inc",
                    },
                })),
                "account_id": "acct-1",
                "access_token": "secret-do-not-read",
                "refresh_token": "secret-do-not-read",
            },
        })
        .to_string();
        let (kind, identity) = identity_from_auth(&auth);
        assert_eq!(kind, AuthKind::Oauth);
        assert_eq!(identity.email.as_deref(), Some("dev@example.com"));
        assert_eq!(identity.provider_account_id.as_deref(), Some("acct-1"));
        assert_eq!(identity.user_id.as_deref(), Some("user-1"));
        assert_eq!(identity.workspace_label.as_deref(), Some("Example Inc"));
        assert_eq!(
            identity.label().as_deref(),
            Some("dev@example.com · Example Inc")
        );
        // The tokens themselves are not part of an identity, and this test
        // exists to keep it that way.
        let json = serde_json::to_string(&identity).expect("serialize");
        assert!(
            !json.contains("secret-do-not-read"),
            "a token travelled inside an identity: {json}"
        );
    }

    #[test]
    fn the_profile_claim_block_answers_when_the_plain_claim_does_not() {
        let auth = serde_json::json!({
            "tokens": {
                "id_token": token(serde_json::json!({
                    "https://api.openai.com/profile": {
                        "email": "late@example.com",
                        "workspace_name": "Second",
                    },
                })),
            },
        })
        .to_string();
        let (kind, identity) = identity_from_auth(&auth);
        assert_eq!(kind, AuthKind::Oauth);
        assert_eq!(identity.email.as_deref(), Some("late@example.com"));
        assert_eq!(identity.workspace_label.as_deref(), Some("Second"));
    }

    #[test]
    fn a_key_login_is_signed_in_and_has_no_name() {
        // The case a reader that demanded an email would call broken.
        let (kind, identity) = identity_from_auth(r#"{"OPENAI_API_KEY":"sk-abc","tokens":null}"#);
        assert_eq!(kind, AuthKind::ApiKey);
        assert_eq!(identity.label(), None);
        let account = CodexAccount {
            id: "a".into(),
            email: None,
            workspace_label: None,
            provider_account_id: None,
            home_dir: "/state/codex-accounts/a/home".into(),
            added_at: 0,
        };
        assert!(!account.label().is_empty(), "a nameless row said nothing");
    }

    /// A browser sign-in leaves an API key beside its tokens whenever the
    /// account can have one. Read as a key's, that login lost its name, and two
    /// people's looked like one.
    #[test]
    fn a_key_beside_the_tokens_does_not_hide_who_signed_in() {
        let file = |mode: Option<&str>| {
            serde_json::json!({
                "auth_mode": mode,
                "OPENAI_API_KEY": "sk-abc",
                "tokens": { "id_token": token(serde_json::json!({ "email": "dev@example.com" })) },
            })
            .to_string()
        };
        let (kind, identity) = identity_from_auth(&file(Some("chatgpt")));
        assert_eq!(kind, AuthKind::Oauth);
        assert_eq!(identity.email.as_deref(), Some("dev@example.com"));
        // Older CLIs named no mode, and the CLI runs such a file on its key.
        for mode in [None, Some("apikey")] {
            let (kind, identity) = identity_from_auth(&file(mode));
            assert_eq!((kind, identity.email), (AuthKind::ApiKey, None), "{mode:?}");
        }
    }

    #[test]
    fn a_file_that_says_nothing_is_not_a_login() {
        for hopeless in [
            "{}",
            "not json",
            r#"{"OPENAI_API_KEY":"   "}"#,
            r#"{"tokens":{"id_token":"not-a-jwt"}}"#,
            // Two segments split the same way a JWT does and are not one.
            r#"{"tokens":{"id_token":"aGVhZGVy.eyJlbWFpbCI6ImFAYi5jIn0"}}"#,
            // A payload that is not base64url at all.
            r#"{"tokens":{"id_token":"a.!!!!.c"}}"#,
        ] {
            let (kind, identity) = identity_from_auth(hopeless);
            assert_eq!(kind, AuthKind::None, "`{hopeless}` was read as a login");
            assert_eq!(identity.label(), None, "`{hopeless}` produced a name");
        }
    }

    #[test]
    fn one_address_in_two_workspaces_is_two_accounts() {
        let held = vec![CodexAccount {
            id: "a".into(),
            email: Some("dev@example.com".into()),
            workspace_label: Some("Work".into()),
            provider_account_id: Some("acct-1".into()),
            home_dir: "/state/codex-accounts/a/home".into(),
            added_at: 0,
        }];
        let same = CodexIdentity {
            email: Some("DEV@example.com".into()),
            workspace_label: Some("Work".into()),
            provider_account_id: Some("acct-1".into()),
            user_id: None,
        };
        assert!(
            duplicate_of(&held, &same).is_some(),
            "an address is not case-sensitive"
        );
        // A token often names no workspace; its account id still tells them apart.
        let other = CodexIdentity {
            provider_account_id: Some("acct-2".into()),
            workspace_label: None,
            ..same.clone()
        };
        assert!(duplicate_of(&held, &other).is_none());
        let mut nameless = held;
        nameless[0].workspace_label = None;
        assert!(duplicate_of(&nameless, &other).is_none());
        // Two people of one workspace are two logins, and a key is nobody's.
        let colleague = CodexIdentity {
            email: Some("other@example.com".into()),
            ..same.clone()
        };
        assert!(duplicate_of(&nameless, &colleague).is_none());
        assert!(duplicate_of(&nameless, &CodexIdentity::default()).is_none());
    }

    /// The user number tells two logins apart where both name one, for a person
    /// can change their address and an address can pass to somebody else. Where
    /// either names none, the address does.
    #[test]
    fn a_login_is_its_users_whatever_their_address_is_now() {
        let login = |account: &str, user: Option<&str>, email: &str| CodexIdentity {
            email: Some(email.into()),
            provider_account_id: Some(account.into()),
            user_id: user.map(str::to_string),
            workspace_label: None,
        };
        let mine = login("acct-1", Some("user-1"), "old@example.com");
        for (other, same) in [
            (login("acct-1", Some("user-1"), "new@example.com"), true),
            (login("acct-1", Some("user-2"), "old@example.com"), false),
            (login("acct-2", Some("user-1"), "old@example.com"), false),
            (login("acct-1", None, "OLD@example.com"), true),
            (login("acct-1", None, "new@example.com"), false),
        ] {
            assert_eq!(mine.same_login(&other), same, "{other:?}");
            assert_eq!(other.same_login(&mine), same, "{other:?}");
        }
    }

    #[test]
    fn no_selection_means_the_machines_own_login_rather_than_the_first_row() {
        let held = vec![CodexAccount {
            id: "a".into(),
            email: Some("dev@example.com".into()),
            workspace_label: None,
            provider_account_id: None,
            home_dir: "/state/codex-accounts/a/home".into(),
            added_at: 0,
        }];
        // Orca keeps a real system default for Codex (`activeAccountId: null`,
        // read live from `~/.codex` and never written) — so an empty selection
        // is a state, not a gap to fill with whichever row happens to be first.
        assert!(active_account(&held, &CodexSelection::default()).is_none());
        let gone = CodexSelection {
            active: Some("removed".into()),
        };
        assert!(active_account(&held, &gone).is_none());
        let named = CodexSelection {
            active: Some("a".into()),
        };
        assert_eq!(
            active_account(&held, &named).map(|one| one.id.as_str()),
            Some("a")
        );
    }
}
