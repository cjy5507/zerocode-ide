//! Holding more than one Codex account.
//!
//! The model is in `zerocode-core::codex_account`; what lives here is the
//! machine's half — a managed home per account, the CLI's own login run against
//! one of them, and the file that remembers which is selected.
//!
//! **The CLI signs in; this window does not** — `accounts.rs` says the same of
//! Claude's. Adding an account is `CODEX_HOME=<ours> codex login`: the CLI opens
//! its own browser flow and writes its own `auth.json` into the directory we
//! made. The chosen one is copied into the home every pane runs in
//! ([`materialize`]), and a usage reading sends its token to its own provider.
//!
//! Two things here are Codex's own rather than borrowed from the Claude half,
//! and both are measured (Orca 1.4.164 `CodexAccountService`,
//! out/main/index.js:215690-216480):
//!
//! 1. **The login does not exit on its own.** `codex login` runs a local
//!    callback server and keeps running after the browser is done, so Orca
//!    watches `auth.json` for the write and then kills the process tree
//!    (:216355-216400). Waiting for exit alone would hang until the timeout on
//!    every successful login.
//! 2. **A managed home is a home.** Orca seeds the person's own `config.toml`
//!    into it and re-syncs it (`syncCanonicalConfigIntoManagedHome`, :216018) —
//!    the same reason the Claude half carries first-run answers: a directory
//!    with only credentials in it is a CLI that has lost every setting the
//!    person has.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
pub use zerocode_core::codex_account::AUTH_FILE;
use zerocode_core::codex_account::{
    AuthKind, CodexAccount, CodexIdentity, CodexSelection, RUNTIME_HOME_SEGMENTS, duplicate_of,
    identity_from_auth,
};
use zerocode_core::process_tree::{Ran, run_bounded};
use zerocode_hookd::codex_runtime_auth::{
    AuthSync, acquire_launch_lock_within, monotonically_fresher, same_identity, sync_locked,
};

use crate::account_store::{self, write_private};

// The store's name is `zerocode_core`'s: the window writes this file and a zo
// running outside a pane reads it to follow the chosen account (t-5777).
pub(crate) use zerocode_core::codex_account::STORE_FILE as ACCOUNT_STORE_FILE;
pub(crate) const MANAGED_ACCOUNTS_DIR: &str = "codex-accounts";
/// What the id of a saved Codex login starts with.
const ID_LETTER: char = 'c';
pub(crate) const MANAGED_HOME_DIR: &str = "home";
pub(crate) const SYSTEM_HOME_DIR: &str = ".codex";
const RUNTIME_RECORD_FILE: &str = "codex-runtime-auth.json";
const MODEL_CACHE_FILE: &str = "models_cache.json";
const RUNTIME_MODEL_CACHE_VERSION: u8 = 1;

/// What this window last materialized into the shared Codex runtime home.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexRuntimeAuth {
    #[serde(default)]
    pub version: u8,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub written: Option<String>,
}

/// The files a managed home inherits from the person's own Codex home.
///
/// `config.toml` is Orca's canonical config sync; `AGENTS.md` rides with it for
/// the same reason — it is the instruction file the person wrote for their
/// agent, and an account that cannot see it is an agent that forgot how they
/// work. Neither is a credential and neither is per-account.
pub(crate) const INHERITED_FILES: &[&str] = &["config.toml", "AGENTS.md"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexAccountStore {
    #[serde(default)]
    pub accounts: Vec<CodexAccount>,
    #[serde(default, flatten)]
    pub selection: CodexSelection,
}

fn store_file(config_root: &Path) -> PathBuf {
    config_root.join(ACCOUNT_STORE_FILE)
}

/// Where one account's home lives below the injected local-data root:
/// `codex-accounts/<id>/home`.
///
/// The extra `home` level is Orca's layout (:26905) and it earns its place —
/// the account directory can hold our own bookkeeping beside a home that is
/// entirely the CLI's, with no chance of a name of ours colliding with a name
/// of theirs.
pub(crate) fn account_home(local_data_root: &Path, id: &str) -> Option<PathBuf> {
    account_store::folder(&local_data_root.join(MANAGED_ACCOUNTS_DIR), id)
        .map(|own| own.join(MANAGED_HOME_DIR))
}

/// The person's own Codex home, where the hooks that keep the shared one in step
/// with it find it: a person who moved theirs with `CODEX_HOME` meant it. Never
/// under test, where the developer's own login is nobody's fixture.
pub(crate) fn system_home() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    crate::person_home::person_home().map(|home| zerocode_hookd::codex_install::system_home(&home))
}

/// [`system_home`] as the window writes it.
pub(crate) fn system_home_label() -> String {
    system_home().map_or_else(
        || format!("~/{SYSTEM_HOME_DIR}"),
        |own| crate::cli_login::with_tilde_in(&own, crate::person_home::person_home().as_deref()),
    )
}

/// The single shared Codex runtime home every ZeroCode session runs in.
pub fn runtime_home(local_data_root: &Path) -> PathBuf {
    zerocode_hookd::codex_mirror::Home::under(local_data_root)
        .path()
        .to_path_buf()
}

/// Resolve the shared runtime home from config root by discovering local data
/// root from existing accounts or falling back to config root.
pub fn resolve_runtime_home(config_root: &Path) -> PathBuf {
    let store = read_store(config_root);
    if let Some(first) = store.accounts.first()
        && let Some(data_root) = Path::new(&first.home_dir)
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
    {
        return runtime_home(data_root);
    }
    runtime_home(config_root)
}

/// Where the active credentials live for reading usage: the managed home if an
/// account is chosen, or ~/.codex for the system default — and, for a chosen
/// account, the shared runtime home instead when it holds a provably fresher
/// copy of that same login.
///
/// The runtime half is t-6583's Codex check. A chosen account's panes run with
/// `CODEX_HOME` set to the runtime home ([`launch_env`]), so that is where the
/// CLI refreshes — and rotates — its tokens; the account's own home receives
/// the fresher copy only at the next launch's read-back ([`take_back`]). A
/// usage read in between asked with the older token. Which copy is the live one
/// is [`runtime_copy_wins`], the rule the materialize already judges by, so the
/// two roads cannot come to disagree. A read, never a write.
pub fn active_home(config_root: &Path) -> Option<PathBuf> {
    let (home, kind) = active_home_in(config_root, system_home())?;
    if kind == CodexHomeKind::Account {
        let runtime = resolve_runtime_home(config_root);
        if let (Ok(live), Ok(stored)) = (
            std::fs::read_to_string(runtime.join(AUTH_FILE)),
            std::fs::read_to_string(home.join(AUTH_FILE)),
        ) && runtime_copy_wins(&live, &stored)
        {
            return Some(runtime);
        }
    }
    Some(home)
}

/// Whose home [`active_home`] chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodexHomeKind {
    /// A managed account's own directory.
    Account,
    /// The machine's own `~/.codex`.
    System,
}

/// [`active_home`] with the machine's own home named rather than read, so a
/// test can hand it one that is not the developer's — and saying which of
/// the two it chose, which the readiness evidence names.
pub(crate) fn active_home_in(
    config_root: &Path,
    system: Option<PathBuf>,
) -> Option<(PathBuf, CodexHomeKind)> {
    let store = read_store(config_root);
    zerocode_core::codex_account::active_account(&store.accounts, &store.selection)
        .map(|account| PathBuf::from(&account.home_dir))
        .filter(|home| signed_in(home))
        .map(|home| (home, CodexHomeKind::Account))
        .or_else(|| system.map(|home| (home, CodexHomeKind::System)))
}

pub fn runtime_record_file(runtime_home: &Path) -> PathBuf {
    runtime_home.join(RUNTIME_RECORD_FILE)
}

pub fn read_runtime_record(runtime_home: &Path) -> CodexRuntimeAuth {
    account_store::read(&runtime_record_file(runtime_home))
}

pub fn write_runtime_record(runtime_home: &Path, record: &CodexRuntimeAuth) {
    let _ = account_store::write(&runtime_record_file(runtime_home), record);
}

pub fn signed_in_content(text: &str) -> bool {
    !matches!(identity_from_auth(text).0, AuthKind::None)
}

/// Replace the shared runtime's model catalogue only when its account changes.
/// A Codex `models_cache.json` can contain account-specific availability, so
/// retaining it across a credential swap makes the picker advertise the
/// account that just left. A missing source cache clears the old one; Codex
/// will recreate it for the newly selected account.
fn sync_runtime_model_cache(source_home: &Path, runtime: &Path) {
    let source = source_home.join(MODEL_CACHE_FILE);
    let target = runtime.join(MODEL_CACHE_FILE);
    match std::fs::read(source) {
        Ok(cache) => {
            let _ = crate::durable_file::replace_bytes(&target, &cache);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::remove_file(target);
        }
        Err(_) => {}
    }
}

/// [`auth_fixture_of`] one person, whose rows the tests make.
#[cfg(test)]
pub(crate) fn auth_fixture(account: &str, refreshed_at: &str, access: &str) -> String {
    auth_fixture_of(
        ("user-person", "person@example.com"),
        account,
        refreshed_at,
        access,
    )
}

/// One `auth.json` the way the CLI writes one: an `id_token` whose payload
/// carries the user's number and address, the account id beside it, and the
/// `last_refresh` stamp this module's direction rule reads.
#[cfg(test)]
fn auth_fixture_of(
    (user, email): (&str, &str),
    account: &str,
    refreshed_at: &str,
    access: &str,
) -> String {
    use base64::Engine as _;
    // The three segments `identity_from_auth` needs before it will call this a
    // login.
    let segment = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let claims = format!(
        r#"{{"email":"{email}","https://api.openai.com/auth":{{"chatgpt_user_id":"{user}"}}}}"#
    );
    let id_token = format!(
        "{}.{}.{}",
        segment(br#"{"alg":"none"}"#),
        segment(claims.as_bytes()),
        segment(b"signature")
    );
    format!(
        r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"{id_token}","access_token":"{access}","refresh_token":"rt-{access}","account_id":"{account}"}},"last_refresh":"{refreshed_at}"}}"#
    )
}

/// Does the runtime home's copy beat the stored one?
///
/// Only when it is the SAME login and its `last_refresh` is provably later.
/// The judgement itself is `zerocode_hookd::codex_runtime_auth`'s, which
/// already owns this direction between the mirror and `~/.codex`: ChatGPT
/// rotates refresh tokens, so two homes holding one login have exactly one
/// live branch, and a second copy of the rule is a second answer waiting to
/// disagree (t-5777).
pub(crate) fn runtime_copy_wins(runtime: &str, stored: &str) -> bool {
    same_identity(runtime, stored) && monotonically_fresher(runtime, stored)
}

/// Save the login a pane renewed in the shared home to the account it is of.
///
/// The login that was put there, renewed, is the recorded row's, whatever name
/// that row carries. Any other is somebody's who signed in inside a pane, or a
/// pane's left from before a switch: it goes to the row it names, and nowhere
/// when no row does. Filed under the recorded account it replaced that
/// account's own login while its row kept the first name — what
/// `accounts::home_owner_dir` stops for Claude.
pub(crate) fn take_back(store: &CodexAccountStore, record: &CodexRuntimeAuth, runtime: &Path) {
    let Some(recorded) = record.account.as_deref() else {
        return;
    };
    let Ok(renewed) = std::fs::read_to_string(runtime.join(AUTH_FILE)) else {
        return;
    };
    let put = record.written.as_deref().unwrap_or_default();
    let (kind, who) = identity_from_auth(&renewed);
    if put == renewed || matches!(kind, AuthKind::None) {
        return;
    }
    let (put_kind, put_who) = identity_from_auth(put);
    let owner = if kind == put_kind && who.same_login(&put_who) {
        store.accounts.iter().find(|account| account.id == recorded)
    } else {
        duplicate_of(&store.accounts, &who)
    };
    if let Some(owner) = owner {
        save_to(owner, &renewed);
    }
}

/// Save a login the shared home held to the account it is of.
///
/// Only a PROVABLY fresher stored copy stops the save. A file Codex stamped
/// later is the live branch of a rotating refresh token, and saving an older
/// one over it logs that account out; anything the stamps cannot decide goes
/// to the account — the shared home is where the pane just worked (t-5777).
fn save_to(owner: &CodexAccount, login: &str) {
    let own = Path::new(&owner.home_dir).join(AUTH_FILE);
    let held = std::fs::read_to_string(&own).unwrap_or_default();
    if !runtime_copy_wins(&held, login) {
        let _ = write_private(&own, login);
    }
}

/// Write the selected account's credentials into the shared runtime home,
/// preserving sessions across accounts and switching logins in real-time.
pub fn materialize(config_root: &Path, local_data_root: &Path) -> Result<(), String> {
    let runtime = runtime_home(local_data_root);
    materialize_into(config_root, &runtime)
}

pub fn materialize_into(config_root: &Path, runtime: &Path) -> Result<(), String> {
    materialize_with(config_root, runtime, system_home())
}

/// [`materialize_into`] with the machine's own home named rather than read, so
/// a test can hand it one that is not the developer's.
fn materialize_with(
    config_root: &Path,
    runtime: &Path,
    system: Option<PathBuf>,
) -> Result<(), String> {
    std::fs::create_dir_all(runtime).map_err(|error| error.to_string())?;
    let store = read_store(config_root);
    let runtime_auth = runtime.join(AUTH_FILE);
    let provenance = runtime.join(zerocode_hookd::codex_runtime_auth::PROVENANCE_FILE);
    let mut record = read_runtime_record(runtime);

    // What a pane renewed in the shared home goes back where it came from
    // before that home is written over: to its account, or to the machine's
    // own home, by the rules that home is written by. The second takes the
    // lease of a launch that is under way, so only when there is something to
    // return. A login that is not the machine's own either was made inside a
    // pane, and goes to the row it names.
    take_back(&store, &record, runtime);
    let chosen = zerocode_core::codex_account::active_account(&store.accounts, &store.selection);
    let held = std::fs::read_to_string(&runtime_auth).ok();
    if record.account.is_none()
        && chosen.is_some()
        && let Some(held) = &held
        && record.written.as_ref() != Some(held)
        && let Some(own) = &system
        && let Some(data_root) = runtime.ancestors().nth(RUNTIME_HOME_SEGMENTS.len())
    {
        let mirror = zerocode_hookd::codex_mirror::Home::under(data_root);
        let returned = acquire_launch_lock_within(&mirror, crate::hooks::launch_lease_wait())
            .and_then(|lease| sync_locked(&lease, &mirror, own));
        if matches!(returned, Ok(AuthSync::ForeignKept))
            && let Some(owner) = duplicate_of(&store.accounts, &identity_from_auth(held).1)
        {
            save_to(owner, held);
        }
    }

    // The chosen account's login, or the machine's own.
    let source = match chosen {
        Some(account) => Some(PathBuf::from(&account.home_dir)),
        None => system.clone(),
    };
    let login = source.and_then(|home| {
        let stored = std::fs::read_to_string(home.join(AUTH_FILE)).ok()?;
        signed_in_content(&stored).then_some((home, stored))
    });
    let account = chosen.map(|account| account.id.clone());
    let Some((home, stored)) = login else {
        if account.is_some() {
            return Err("계정의 자격 증명을 읽지 못했습니다".to_string());
        }
        account_store::remove_if_present(&runtime_auth, "공용 홈의 로그인 파일을")?;
        let _ = std::fs::remove_file(provenance);
        record.account = None;
        record.written = None;
        write_runtime_record(runtime, &record);
        return Ok(());
    };

    // The runtime home may hold a NEWER copy of this same login — a pane
    // refreshed inside it a moment ago. Writing the older one back over it
    // would hand the pane a refresh token the endpoint has already rotated
    // away. Only the copy put there for this same choice: one person can be an
    // account here and the machine's own login as well, and either one's copy
    // kept for the other is one login in two homes, which the next renewal
    // breaks. Its provenance stays what was planted: that is the proof by
    // which `zerocode_hookd::codex_runtime_auth` returns a renewed copy of the
    // machine's own login to `~/.codex`.
    let renewed =
        held.is_some_and(|held| record.account == account && runtime_copy_wins(&held, &stored));
    if !renewed {
        write_private(&runtime_auth, &stored)?;
        let planted = crate::artifact_runtime::sha256_hex(stored.as_bytes());
        let _ = write_private(&provenance, &planted);
    }

    if record.account != account || record.version < RUNTIME_MODEL_CACHE_VERSION {
        sync_runtime_model_cache(&home, runtime);
    }
    if let Some(system) = &system {
        carry_settings(system, runtime);
    }

    record.version = RUNTIME_MODEL_CACHE_VERSION;
    record.account = account;
    // What its own home holds. A renewed copy kept above has not been returned
    // there yet, and by this the next put can tell.
    record.written = Some(stored);
    write_runtime_record(runtime, &record);
    Ok(())
}

/// Put the login of the account `id`, just made or signed in to again, in the
/// shared home when that account is the chosen one. That home is otherwise not
/// touched: with the machine's own login chosen it can hold one somebody made
/// inside a pane, which is theirs.
fn put_if_chosen(config_root: &Path, store: &CodexAccountStore, id: &str) {
    if store.selection.active.as_deref() == Some(id) {
        let _ = materialize_into(config_root, &resolve_runtime_home(config_root));
    }
}

/// The saved accounts. An older window took a login with a key beside its tokens
/// for the key alone and saved its row without a name: such a row is named by
/// the login its home holds. A key alone names nobody.
pub fn read_store(config_root: &Path) -> CodexAccountStore {
    let mut store: CodexAccountStore = account_store::read(&store_file(config_root));
    for row in &mut store.accounts {
        if row.login_id().is_none() {
            let (_, login) = identity_in(Path::new(&row.home_dir));
            row.accept_identity(login);
        }
    }
    store
}

pub(crate) fn write_store(config_root: &Path, store: &CodexAccountStore) -> Result<(), String> {
    account_store::write(&store_file(config_root), store)
}

/// Who is signed in inside this home, and how.
pub fn identity_in(home: &Path) -> (AuthKind, CodexIdentity) {
    std::fs::read_to_string(home.join(AUTH_FILE))
        .map(|text| identity_from_auth(&text))
        .unwrap_or((AuthKind::None, CodexIdentity::default()))
}

/// Does this home still hold a login?
///
/// An API-key login counts. It has no email, and a row that called it signed
/// out would be wrong about an account that works.
pub fn signed_in(home: &Path) -> bool {
    !matches!(identity_in(home).0, AuthKind::None)
}

/// The login the machine already had, read live and never written.
///
/// Orca's "system default" (`resolveSystemDefaultIdentity`, :215812): selecting
/// no account is a real choice, and the window has to be able to say whose
/// login that is.
pub fn system_identity() -> Option<(AuthKind, CodexIdentity)> {
    let home = system_home()?;
    let (kind, identity) = identity_in(&home);
    (!matches!(kind, AuthKind::None)).then_some((kind, identity))
}

/// Refuse to seed a managed home from a config that names another provider.
///
/// The person's own config is left exactly as it is — this refuses the login,
/// it does not edit their file. The message names the provider so the way out
/// is obvious, and says which file to look in.
fn refuse_custom_provider_carry() -> Result<(), String> {
    let Some(source) = system_home() else {
        return Ok(());
    };
    let Some(named) = pinned_model_provider(&source.join("config.toml")) else {
        return Ok(());
    };
    Err(format!(
        "`{}/config.toml` 이 `model_provider = \"{named}\"` 를 지정하고 있습니다. \
         그 설정이 새 계정의 홈으로 함께 옮겨지면 방금 만든 OAuth 자격 증명이 쓰이지 않습니다. \
         그 줄을 지우거나 주석 처리한 뒤 다시 추가해 주세요 — 설정 파일은 건드리지 않았습니다.",
        system_home_label()
    ))
}

/// The top-level `model_provider` a config pins, if it pins one that is not
/// OpenAI's own.
///
/// Read line by line through the shared TOML scanner rather than with a
/// parser: the file belongs to somebody else, and a read that can fail on an
/// unfamiliar construct would refuse logins over a comment. Only the top-level
/// table counts — `[model_providers.x]` naming a provider is a definition, not
/// a selection.
fn pinned_model_provider(config: &Path) -> Option<String> {
    let text = std::fs::read_to_string(config).ok()?;
    let mut scan = zerocode_hookd::toml_lines::Scan::new();
    for line in text.lines() {
        // Read the line against the state it arrived in, THEN advance — the
        // scanner's own stated call order, because a line that opens `"""` is
        // itself still a key assignment.
        let structural = scan.structural();
        scan = scan.advance(line);
        if !structural {
            continue;
        }
        // Past the first table header, a `model_provider =` belongs to that
        // table and not to the document.
        if zerocode_hookd::toml_lines::table_header(line).is_some() {
            return None;
        }
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("model_provider") else {
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('=') {
            continue;
        }
        let offset = line.len() - rest.len() + 1;
        let value = zerocode_hookd::toml_lines::single_line_string_value(line, offset)?;
        let named = value.value;
        return (!named.is_empty() && named != "openai").then_some(named);
    }
    None
}

/// Copy the person's own settings into a managed home.
///
/// Only the files in [`INHERITED_FILES`], only when the managed home does not
/// already have one, and never a credential — `auth.json` is exactly what must
/// NOT travel, because the whole point of the directory is to hold a different
/// login. Silent on every failure: a config that could not be copied is a
/// Codex with default settings, not a reason to refuse somebody an account.
fn carry_settings_into(home: &Path) {
    let Some(source) = system_home() else { return };
    carry_settings(&source, home);
}

/// The carry itself, from an explicit source directory.
///
/// Separated from the wrapper above so a test can hand it a fixture instead
/// of swapping `HOME` around the call — tests run in parallel threads, other
/// tests read `HOME` (the icon cache resolves through it), and a setenv
/// racing those getenvs is both a flaky suite and, on some platforms, a
/// crash. The environment is read in exactly one place now, and never
/// written.
fn carry_settings(source: &Path, home: &Path) {
    for name in INHERITED_FILES {
        let landing = home.join(name);
        if landing.exists() {
            continue;
        }
        let Ok(text) = std::fs::read(source.join(name)) else {
            continue;
        };
        let _ = std::fs::write(&landing, text);
    }
}

/// The `codex` process every road here starts, aimed at one home.
///
/// The shared CLI login builder (`cli_login::command`) with this provider's
/// home variable: the shell's PATH, this home as `CODEX_HOME` so an ambient
/// one cannot make every account answer for the same person, stdin closed
/// and both pipes taken. Spelled once there rather than here and in every
/// other provider's module.
fn codex_command(program: &str, home: &Path) -> Command {
    crate::cli_login::command(program, zerocode_core::codex_account::HOME_VAR, home)
}

/// Log the machine's own login (`~/.codex`) in again.
///
/// The same login road the managed homes take, on the one home this window
/// otherwise never writes: the CLI owns the browser round trip, and this side
/// only waits for the credential file to change. Nothing is carried and no
/// store is touched — the row that names this login reads it live.
pub fn relogin_system(program: &str) -> Result<(), String> {
    let home = system_home().ok_or("홈 폴더를 찾을 수 없습니다")?;
    refuse_pinned_provider_in(&home)?;
    run_login(program, &home)
}

/// Log the machine's own login out, through the CLI's own verb
/// (`cli_login::run_logout`).
///
/// The shared home follows: a system home with no login takes back the copy that
/// was planted there (`codex_runtime_auth`).
pub fn logout_system(program: &str) -> Result<(), String> {
    let home = system_home().ok_or("홈 폴더를 찾을 수 없습니다")?;
    crate::cli_login::run_logout(program, codex_command(program, &home).arg("logout"), || {
        !signed_in(&home)
    })
}

/// Run the CLI's own login against a managed home.
///
/// `program` is the command the agent catalogue found — a machine may have
/// `codex` under another name and the catalogue already knows which.
///
/// The loop is the shared runner's (`cli_login::run_login`): the file first,
/// because `codex login` holds a local callback server open and does not
/// exit on its own — waiting for the process would time out on every
/// SUCCESSFUL login; both pipes drained; the CLI given its grace and then
/// taken down. What is Codex's here is only the verb and the witness, and
/// the judgement that ANY change to `auth.json` is the login landing —
/// `identity_in` reads who arrived afterwards, as it always did.
fn run_login(program: &str, home: &Path) -> Result<(), String> {
    let witness = home.join(AUTH_FILE);
    let any_change = |_: &str| true;
    crate::cli_login::run_login(
        codex_command(program, home),
        &["login"],
        home,
        crate::proc::Io::Null,
        Some(crate::cli_login::Witness::taken(&witness, &any_change)),
    )
}

/// Add an account: make a home, seed it, log in against it, keep it if a real
/// login came back.
///
/// The home is removed again on every failure path. A half-made account would
/// sit in the list and point a launch at a directory with no login in it.
pub fn add_account(
    config_root: &Path,
    local_data_root: &Path,
    program: &str,
    now: i64,
) -> Result<CodexAccountStore, String> {
    let id = account_store::new_id(ID_LETTER, now);
    let home = account_home(local_data_root, &id).ok_or("계정을 저장할 위치를 찾지 못했습니다")?;
    let result = add_into(config_root, program, &id, &home, now);
    match &result {
        Ok(store) => put_if_chosen(config_root, store, &id),
        // The account directory, not just the home inside it.
        Err(_) => {
            let _ = std::fs::remove_dir_all(home.parent().unwrap_or(&home));
        }
    }
    result
}

fn add_into(
    config_root: &Path,
    program: &str,
    id: &str,
    home: &Path,
    now: i64,
) -> Result<CodexAccountStore, String> {
    std::fs::create_dir_all(home).map_err(|error| error.to_string())?;
    // Before a single byte is copied and before the browser opens: a config
    // that pins a custom `model_provider` would be carried into the managed
    // home, and the CLI reads the provider before it reads the login — so the
    // brand-new OAuth credentials would sit in the directory doing nothing,
    // and nothing on screen would say why. Orca refuses at the same point and
    // for the same stated reason (`codex-accounts/service.ts:1390-1403`).
    refuse_custom_provider_carry()?;
    // Before the login rather than after: the CLI reads its config on the way
    // in, and a home seeded afterwards is a first run that already happened.
    carry_settings_into(home);
    run_login(program, home)?;
    list_added(config_root, id, home, now)
}

/// The login this home now holds, as a new row of the list.
fn list_added(
    config_root: &Path,
    id: &str,
    home: &Path,
    now: i64,
) -> Result<CodexAccountStore, String> {
    let (kind, identity) = identity_in(home);
    if matches!(kind, AuthKind::None) {
        return Err("로그인이 계정 정보를 남기지 않았습니다".into());
    }
    let mut store = read_store(config_root);
    if duplicate_of(&store.accounts, &identity).is_some() {
        return Err(account_store::ALREADY_ADDED.into());
    }
    store.accounts.push(CodexAccount {
        id: id.to_string(),
        email: identity.email,
        workspace_label: identity.workspace_label,
        provider_account_id: identity.provider_account_id,
        home_dir: home.to_string_lossy().into_owned(),
        added_at: now,
    });
    // Only the first account added is chosen by itself: with others saved, no
    // selection is the machine's own login, chosen by the person.
    if store.accounts.len() == 1 {
        store.selection.active = Some(id.to_string());
    }
    write_store(config_root, &store)?;
    Ok(store)
}

/// Whether the login in this home is still alive, asked of the CLI.
///
/// The store can only say whether `auth.json` has something in it
/// (`signed_in`), and a token that has DIED leaves that file exactly as it
/// was — so a dead account reads as a healthy row. The Claude half met the
/// same wall and answered it with `claude auth status` (`accounts.rs`,
/// 1-g15); this provider has its own oracle, measured: `codex login status`
/// answers `Not logged in` with exit 1 in a home with no login, and
/// `Logged in …` with exit 0 in one that has one.
///
/// The same three outcomes as the Claude half, for the same reason: only the
/// CLI's own words say a login is gone — read through the shared phrase list
/// (`usage::shows_codex_signed_out`) rather than a second copy of it. A CLI that
/// could not start, did not answer in time or ended over something else — a
/// config it cannot read ends with 1 too — has learned nothing: `None`.
///
/// The environment matches `run_login`'s: this home chosen, so an ambient
/// `CODEX_HOME` cannot make every account answer for the same one.
pub fn login_alive(program: &str, home: &Path) -> Option<bool> {
    let asked = run_bounded(
        codex_command(program, home).args(["login", "status"]),
        crate::accounts::LOGIN_PROBE_DEADLINE,
    );
    let Ran::Ended {
        code: Some(code @ (0 | 1)),
        stdout,
        stderr,
    } = asked
    else {
        return None;
    };
    let gone = [stdout, stderr]
        .iter()
        .flatten()
        .any(|said| crate::usage::shows_codex_signed_out(said));
    match (code, gone) {
        (_, true) => Some(false),
        (0, false) => Some(true),
        _ => None,
    }
}

/// Log in again into the home an account already has.
///
/// The Claude pair of this exists because 지우기 + 계정 추가 threw away the
/// directory, its settings and its place in the list for what is only a dead
/// credential (`accounts.rs::relogin_account`, 1-g15). Codex had no such road
/// at all: the only way out of a dead token was to delete the account, which
/// takes the carried `AGENTS.md` and every setting inside that home with it.
///
/// The same `run_login` the add road uses — one login mechanism, so the PATH
/// hydration and the drained pipes cannot come to differ between adding and
/// repairing — run beside the home, as Claude's is: the browser may still be
/// signed in as somebody else, and a login that landed in the home itself
/// turned the row into that person and lost the one it had.
///
/// The refusal reads THIS HOME's config rather than the system one: a home
/// that pins its own `model_provider` leaves the fresh OAuth credentials
/// sitting unused, and nothing on screen says why.
pub fn relogin_account(
    config_root: &Path,
    program: &str,
    id: &str,
) -> Result<CodexAccountStore, String> {
    let home = read_store(config_root)
        .accounts
        .into_iter()
        .find(|account| account.id == id)
        .map(|account| PathBuf::from(account.home_dir))
        .ok_or("그런 계정이 없습니다")?;
    refuse_pinned_provider_in(&home)?;
    let attempt = home.with_file_name(account_store::PENDING_LOGIN_DIR);
    std::fs::create_dir_all(&attempt).map_err(|error| error.to_string())?;
    carry_settings(&home, &attempt);
    let taken = run_login(program, &attempt).and_then(|()| take_login(config_root, id, &attempt));
    let _ = std::fs::remove_dir_all(&attempt);
    let store = taken?;
    put_if_chosen(config_root, &store, id);
    Ok(store)
}

/// Move the login that landed in `attempt` into the row it was made for.
fn take_login(config_root: &Path, id: &str, attempt: &Path) -> Result<CodexAccountStore, String> {
    let login = std::fs::read_to_string(attempt.join(AUTH_FILE)).unwrap_or_default();
    let (kind, identity) = identity_from_auth(&login);
    if matches!(kind, AuthKind::None) {
        return Err("로그인이 계정 정보를 남기지 않았습니다".into());
    }
    // The list is read again as well: a login waits on a browser for minutes,
    // and what the other rows did meanwhile stands.
    let mut store = read_store(config_root);
    let held = store
        .accounts
        .iter_mut()
        .find(|account| account.id == id)
        .ok_or("로그인 중 계정이 바뀌었습니다. 계정 목록을 새로 확인하세요")?;
    let own = Path::new(&held.home_dir).join(AUTH_FILE);
    // A row made with a key names nobody and takes the first name it gets. One
    // whose person has changed their address knows them by the login it holds.
    let theirs = held
        .login_id()
        .is_none_or(|row| identity.login_id() == Some(row))
        || std::fs::read_to_string(&own).is_ok_and(|stored| same_identity(&login, &stored));
    if !theirs {
        return Err(
            "다른 계정으로 로그인해서 이 계정의 로그인은 그대로 두었습니다. 브라우저에서 이 계정으로 \
             바꾼 뒤 다시 로그인하세요. 새 계정이라면 「계정 추가」를 누르세요."
                .into(),
        );
    }
    write_private(&own, &login)?;
    held.accept_identity(identity);
    write_store(config_root, &store)?;
    Ok(store)
}

/// Refuse a login into a home whose own config pins a provider that is not
/// OpenAI's.
///
/// Same failure as `refuse_custom_provider_carry` and the same shared scanner —
/// a different file, because the carry road asks about the source and the
/// repair road asks about the destination.
fn refuse_pinned_provider_in(home: &Path) -> Result<(), String> {
    let Some(named) = pinned_model_provider(&home.join("config.toml")) else {
        return Ok(());
    };
    Err(format!(
        "이 계정의 `config.toml` 이 `model_provider = \"{named}\"` 를 지정하고 있습니다. \
         그 설정이 남아 있으면 다시 로그인해도 새 OAuth 자격 증명이 쓰이지 않습니다. \
         그 줄을 지우거나 주석 처리한 뒤 다시 시도해 주세요 — 설정 파일은 건드리지 않았습니다."
    ))
}

/// Choose an account, or `None` for the machine's own login.
pub fn select_account(
    config_root: &Path,
    local_data_root: &Path,
    id: Option<&str>,
) -> Result<CodexAccountStore, String> {
    let mut store = read_store(config_root);
    let previous_active = store.selection.active.clone();
    if let Some(id) = id {
        if !store.accounts.iter().any(|account| account.id == id) {
            return Err("그런 계정이 없습니다".into());
        }
        store.selection.active = Some(id.to_string());
    } else {
        // A real choice, not a cleared field: Codex has a system default and
        // going back to it is something a person does on purpose.
        store.selection.active = None;
    }
    write_store(config_root, &store)?;
    if let Err(error) = materialize(config_root, local_data_root) {
        store.selection.active = previous_active;
        let _ = write_store(config_root, &store);
        return Err(error);
    }
    Ok(store)
}

/// Remove an account, and its login with it.
pub fn remove_account(
    config_root: &Path,
    local_data_root: &Path,
    id: &str,
) -> Result<CodexAccountStore, String> {
    let mut store = read_store(config_root);
    let Some(at) = store.accounts.iter().position(|account| account.id == id) else {
        return Err("그런 계정이 없습니다".into());
    };
    let gone = store.accounts.remove(at);
    // Only under our own directory, checked rather than trusted: the stored
    // path came off disk, and a path outside is not ours to delete.
    if let Some(mine) = account_home(local_data_root, &gone.id)
        && Path::new(&gone.home_dir) == mine
        && let Some(owned) = mine.parent()
    {
        // A login that would not go keeps its row, and the refusal says so. The
        // app may have ended before a sign-in again was taken in.
        for login in [&mine, &owned.join(account_store::PENDING_LOGIN_DIR)] {
            account_store::remove_if_present(&login.join(AUTH_FILE), "로그인 파일을")?;
        }
        let _ = std::fs::remove_dir_all(owned);
    }
    let chosen = store.selection.active.as_deref() == Some(id);
    if chosen {
        store.selection.active = None;
    }
    write_store(config_root, &store)?;
    // The shared home holds the login of the one chosen, or still this one's:
    // put there before a switch, or made inside a pane.
    let shared = runtime_home(local_data_root);
    let (_, holder) = identity_in(&shared);
    let theirs = duplicate_of(std::slice::from_ref(&gone), &holder).is_some()
        && duplicate_of(&store.accounts, &holder).is_none();
    if chosen || theirs || read_runtime_record(&shared).account.as_deref() == Some(id) {
        materialize_into(config_root, &shared)?;
    }
    Ok(store)
}

/// The environment a Codex launch gets, pointing at the single shared runtime
/// home so conversations and sessions are shared across account switches.
pub fn launch_env(config_root: &Path) -> Vec<(String, String)> {
    launch_env_with(config_root, |home| {
        carry_settings_into(home);
    })
}

/// [`launch_env`] with the settings carry handed in, so a test can carry
/// from a fixture rather than from the person's own `~/.codex`.
fn launch_env_with(config_root: &Path, carry: impl FnOnce(&Path)) -> Vec<(String, String)> {
    let Some((home, env)) = chosen_env(config_root) else {
        return Vec::new();
    };
    carry(home.as_path());
    let _ = materialize_into(config_root, &resolve_runtime_home(config_root));
    env
}

/// The variables a launch gets, as [`launch_env`] gives them.
pub(crate) type LaunchVars = Vec<(String, String)>;

/// [`launch_env`] for a launch that runs as the chosen account or not at all
/// — a bot's turn (review 1.1.200, round 2, items 2 and 3) — with the account
/// whose login the runtime home then holds (`None`: the machine's own login,
/// chosen on purpose). Where a pane's launch goes on whatever happens, this
/// one refuses, with the reason, a chosen account that is signed out — its
/// launch would name no home, and the CLI would find the person's own — and a
/// login the runtime home could not take, which leaves the last account's
/// there.
pub(crate) fn launch_env_holding(
    config_root: &Path,
) -> Result<(Option<String>, LaunchVars), String> {
    let store = read_store(config_root);
    let Some(account) =
        zerocode_core::codex_account::active_account(&store.accounts, &store.selection)
    else {
        return Ok((None, Vec::new()));
    };
    let Some((home, env)) = chosen_env(config_root) else {
        return Err(format!(
            "선택한 Codex 계정({})에 로그인이 없습니다",
            account.id
        ));
    };
    carry_settings_into(&home);
    let runtime = resolve_runtime_home(config_root);
    materialize_into(config_root, &runtime).map_err(|error| {
        format!(
            "선택한 Codex 계정({})의 로그인을 공용 홈에 넣지 못했습니다: {error}",
            account.id
        )
    })?;
    Ok((read_runtime_record(&runtime).account, env))
}

/// The same variable for a LOOK rather than a launch (t-76598): the window's
/// own `zo models` read names the home a zo pane is given, and writes
/// nothing — it runs on the model list's clock, not on a person's launch.
pub fn reading_env(config_root: &Path) -> Vec<(String, String)> {
    chosen_env(config_root)
        .map(|(_, env)| env)
        .unwrap_or_default()
}

/// The chosen account's own home and the runtime home a launch names, when
/// an account is chosen and signed in.
fn chosen_env(config_root: &Path) -> Option<(PathBuf, Vec<(String, String)>)> {
    let store = read_store(config_root);
    let account = zerocode_core::codex_account::active_account(&store.accounts, &store.selection)?;
    let home = PathBuf::from(&account.home_dir);
    if !signed_in(&home) {
        return None;
    }
    let runtime = resolve_runtime_home(config_root);
    Some((
        home,
        vec![(
            zerocode_core::codex_account::HOME_VAR.to_string(),
            runtime.to_string_lossy().into_owned(),
        )],
    ))
}

#[cfg(test)]
mod tests {
    /// A config that pins another provider refuses the login BEFORE it runs.
    ///
    /// The carry would put that pin in the managed home, and the CLI reads the
    /// provider before it reads the login — so the new OAuth credentials would
    /// be inert and nothing on screen would say why. The person's own file is
    /// never edited; the refusal says which line and leaves it alone.
    #[test]
    fn a_pinned_custom_provider_is_read_out_of_the_document_only() {
        let directory = tempfile::tempdir().expect("config sandbox");
        let config = directory.path().join("config.toml");
        let read = |text: &str| {
            std::fs::write(&config, text).expect("config");
            pinned_model_provider(&config)
        };

        // The shape the bridge writes, and the one that must refuse.
        assert_eq!(
            read("model = \"claude-opus-5\"\nmodel_provider = \"anthropic-bridge\"\n"),
            Some("anthropic-bridge".to_string())
        );
        // OpenAI's own is not a custom provider, and neither is no pin at all.
        assert_eq!(read("model_provider = \"openai\"\n"), None);
        assert_eq!(read("model = \"gpt-5.6-sol\"\n"), None);
        assert_eq!(read(""), None);

        // A DEFINITION is not a SELECTION: naming a provider inside its own
        // table says it exists, not that it is in use.
        assert_eq!(
            read("[model_providers.bridge]\nmodel_provider = \"bridge\"\n"),
            None
        );
        // And a key that merely starts the same way is somebody else's.
        assert_eq!(read("model_providers = 1\n"), None);

        // A pin inside a multi-line string is text, not a key.
        assert_eq!(
            read("notes = \"\"\"\nmodel_provider = \"bridge\"\n\"\"\"\n"),
            None
        );

        // A file that is not there at all is not a refusal.
        assert_eq!(
            pinned_model_provider(&directory.path().join("gone.toml")),
            None
        );
    }

    use super::*;

    /// Only the CLI's own words may accuse a login (the Claude half's rule and
    /// its test: `only_the_clis_own_no_accuses_a_login_and_everything_else_is_unknown`).
    ///
    /// Codex says both answers on stderr and gives the no a 1 — the same 1 it
    /// ends with over a config it cannot read, so the code alone is no verdict.
    #[test]
    fn only_the_clis_own_words_accuse_a_codex_login_and_everything_else_is_unknown() {
        let root = tempfile::tempdir().expect("no temp dir");
        let dir = root.path();
        let said = |name: &str, body: &str| {
            let program = crate::test_host::fake_program(dir, name, body);
            login_alive(&program.to_string_lossy(), dir)
        };
        for (name, body, answer) in [
            ("in", "echo 'Logged in using ChatGPT' >&2", Some(true)),
            ("out", "echo 'Not logged in' >&2; exit 1", Some(false)),
            (
                "unread",
                "echo 'Error checking login status: no permission' >&2; exit 1",
                None,
            ),
            ("angry", "echo 'Not logged in' >&2; exit 3", None),
        ] {
            assert_eq!(said(name, body), answer, "{name}: {body}");
        }
        assert_eq!(
            login_alive(&dir.join("not-a-program").to_string_lossy(), dir),
            None,
            "a CLI that never started accused a login"
        );
    }

    /// A store with one account, selected, whose home holds `held`.
    fn one_selected_account(root: &Path, held: &str) -> (PathBuf, PathBuf) {
        let home = account_home(root, "acct-1").expect("a safe id");
        std::fs::create_dir_all(&home).expect("account home");
        std::fs::write(home.join(AUTH_FILE), held).expect("seed the account home");
        let store = CodexAccountStore {
            accounts: vec![CodexAccount {
                id: "acct-1".to_string(),
                email: Some("person@example.com".to_string()),
                provider_account_id: Some("account-one".to_string()),
                workspace_label: None,
                home_dir: home.to_string_lossy().into_owned(),
                added_at: 1,
            }],
            selection: CodexSelection {
                active: Some("acct-1".to_string()),
            },
        };
        write_store(root, &store).expect("store");
        (home, runtime_home(root))
    }

    /// A sign-in waits on a browser for minutes. What the card's other rows did
    /// to the list meanwhile stands when this one is written.
    #[cfg(unix)]
    #[test]
    fn signing_in_again_keeps_what_the_list_became_while_it_waited() {
        let root = tempfile::tempdir().expect("a data root");
        let login = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
        one_selected_account(root.path(), &login);
        let mut meanwhile = read_store(root.path());
        meanwhile.accounts.push(CodexAccount {
            id: "acct-2".to_string(),
            ..meanwhile.accounts[0].clone()
        });
        let made = tempfile::tempdir().expect("what the sign-in leaves");
        write_store(made.path(), &meanwhile).expect("the list by then");
        std::fs::write(
            made.path().join(AUTH_FILE),
            auth_fixture("account-one", "2026-09-18T02:48:26Z", "at-new"),
        )
        .expect("the new login");
        let cli = crate::test_host::fake_program(
            made.path(),
            "codex",
            &format!(
                "cp '{}' '{}'\ncp '{}' \"$CODEX_HOME/{AUTH_FILE}\"",
                store_file(made.path()).display(),
                store_file(root.path()).display(),
                made.path().join(AUTH_FILE).display(),
            ),
        );

        let after = relogin_account(root.path(), &cli.to_string_lossy(), "acct-1")
            .expect("signed in again");
        let ids = |store: &CodexAccountStore| {
            let rows = store.accounts.iter();
            rows.map(|account| account.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(ids(&after), ["acct-1", "acct-2"]);
        assert_eq!(ids(&read_store(root.path())), ids(&after));
    }

    /// The person went back to the machine's own login. One more account saved
    /// is one more to choose from, and only the very first is chosen by itself.
    #[test]
    fn an_added_account_is_chosen_by_itself_only_when_it_is_the_first() {
        let root = tempfile::tempdir().expect("a data root");
        let add = |id: &str, account: &str| {
            let home = account_home(root.path(), id).expect("a safe id");
            std::fs::create_dir_all(&home).expect("home");
            let login = auth_fixture(account, "2026-09-17T02:48:26Z", "at-added");
            std::fs::write(home.join(AUTH_FILE), login).expect("the new login");
            list_added(root.path(), id, &home, 1).expect("added")
        };
        let mut store = add("acct-1", "account-one");
        assert_eq!(store.selection.active.as_deref(), Some("acct-1"));

        store.selection.active = None;
        write_store(root.path(), &store).expect("back to the machine's own login");
        let store = add("acct-2", "account-two");
        assert_eq!((store.accounts.len(), store.selection.active), (2, None));
    }

    /// A row an older window saved without a name is named by the login its home
    /// holds, so it is told from the others and is nobody else's to sign in to.
    #[test]
    fn a_row_saved_without_a_name_is_named_by_the_login_it_holds() {
        let root = tempfile::tempdir().expect("a data root");
        let login = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
        let (home, _) = one_selected_account(root.path(), &login);
        let named = read_store(root.path());
        let mut nameless = named.clone();
        nameless.accounts[0].accept_identity(CodexIdentity::default());
        write_store(root.path(), &nameless).expect("a row without a name");
        assert_eq!(read_store(root.path()).accounts, named.accounts);

        std::fs::write(home.join(AUTH_FILE), r#"{"OPENAI_API_KEY":"sk-only"}"#).expect("a key");
        assert_eq!(read_store(root.path()).accounts, nameless.accounts);
    }

    /// The chosen account is signed out. Another one is removed all the same.
    #[test]
    fn an_account_is_removed_while_the_chosen_one_is_signed_out() {
        let root = tempfile::tempdir().expect("a data root");
        let login = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
        let (home, _) = one_selected_account(root.path(), &login);
        let mut store = read_store(root.path());
        store.accounts.push(CodexAccount {
            id: "acct-2".to_string(),
            ..store.accounts[0].clone()
        });
        write_store(root.path(), &store).expect("store");
        std::fs::remove_file(home.join(AUTH_FILE)).expect("signed out");

        let left = remove_account(root.path(), root.path(), "acct-2").expect("removed");
        assert_eq!(left.accounts.len(), 1);
        assert_eq!(left.selection.active.as_deref(), Some("acct-1"));
    }

    /// With the machine's own login chosen, the shared home can hold one that
    /// somebody made inside a pane, and that login is theirs. Changing an
    /// account nobody runs as leaves it there; removing the account it is of
    /// takes it along.
    #[cfg(unix)]
    #[test]
    fn an_account_that_is_not_chosen_changes_without_touching_the_shared_home() {
        let root = tempfile::tempdir().expect("a data root");
        let login = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
        let (home, runtime) = one_selected_account(root.path(), &login);
        let mut store = read_store(root.path());
        store.selection.active = None;
        write_store(root.path(), &store).expect("the machine's own login");
        let theirs = auth_fixture("account-three", "2026-09-18T02:48:26Z", "at-theirs");
        std::fs::create_dir_all(&runtime).expect("runtime home");
        std::fs::write(runtime.join(AUTH_FILE), &theirs).expect("a login made in a pane");
        let shared = || std::fs::read_to_string(runtime.join(AUTH_FILE)).ok();

        let cli = crate::test_host::fake_program(
            root.path(),
            "codex",
            &format!(
                "cp '{}' \"$CODEX_HOME/{AUTH_FILE}\"",
                home.join(AUTH_FILE).display()
            ),
        );
        relogin_account(root.path(), &cli.to_string_lossy(), "acct-1").expect("signed in again");
        assert_eq!(shared(), Some(theirs.clone()));
        remove_account(root.path(), root.path(), "acct-1").expect("removed");
        assert_eq!(shared(), Some(theirs));

        one_selected_account(root.path(), &login);
        write_store(root.path(), &store).expect("the machine's own login again");
        std::fs::write(runtime.join(AUTH_FILE), &login).expect("the account's, made in a pane");
        remove_account(root.path(), root.path(), "acct-1").expect("removed again");
        assert_eq!(shared(), None, "a removed account's login went on");
    }

    /// A login file that will not go keeps its row: with the row gone, nothing
    /// says the login is still there.
    #[test]
    fn a_login_that_will_not_go_keeps_its_row() {
        for held in [MANAGED_HOME_DIR, account_store::PENDING_LOGIN_DIR] {
            let root = tempfile::tempdir().expect("a data root");
            let login = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
            let (home, _) = one_selected_account(root.path(), &login);
            let stuck = home.with_file_name(held).join(AUTH_FILE);
            let _ = std::fs::remove_file(&stuck);
            // A folder is what removing a file never takes, on any system.
            std::fs::create_dir_all(&stuck).expect("in the login's place");

            remove_account(root.path(), root.path(), "acct-1").expect_err(held);
            assert_eq!(read_store(root.path()).accounts.len(), 1, "{held}");
        }
    }

    /// The browser was still signed in as somebody else: the row keeps its own
    /// login and name, and nothing of the other is left behind.
    #[cfg(unix)]
    #[test]
    fn signing_in_again_as_somebody_else_leaves_the_account_as_it_was() {
        let root = tempfile::tempdir().expect("a data root");
        let mine = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-mine");
        let (home, _) = one_selected_account(root.path(), &mine);
        let theirs = tempfile::tempdir().expect("what the sign-in leaves");
        std::fs::write(
            theirs.path().join(AUTH_FILE),
            auth_fixture("account-two", "2026-09-18T02:48:26Z", "at-theirs"),
        )
        .expect("another login");
        let cli = crate::test_host::fake_program(
            theirs.path(),
            "codex",
            &format!(
                "cp '{}' \"$CODEX_HOME/{AUTH_FILE}\"",
                theirs.path().join(AUTH_FILE).display()
            ),
        );

        // A token may name no address: the row's account id says whose it is.
        for address in [Some("person@example.com".to_string()), None] {
            let mut store = read_store(root.path());
            store.accounts[0].email = address;
            write_store(root.path(), &store).expect("the row");
            relogin_account(root.path(), &cli.to_string_lossy(), "acct-1")
                .expect_err("another person's login was taken");
            assert_eq!(read_store(root.path()).accounts, store.accounts);
            assert_eq!(
                std::fs::read_to_string(home.join(AUTH_FILE)).expect("the row's login"),
                mine
            );
            assert!(
                !home
                    .with_file_name(account_store::PENDING_LOGIN_DIR)
                    .exists()
            );
        }
    }

    /// Somebody whose ChatGPT address has changed signs in again: the login is
    /// theirs, and the row takes the new address.
    #[test]
    fn signing_in_again_under_a_new_address_is_the_same_person() {
        let root = tempfile::tempdir().expect("a data root");
        let mine = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-mine");
        let (home, _) = one_selected_account(root.path(), &mine);
        let attempt = tempfile::tempdir().expect("what the sign-in leaves");
        let renamed = auth_fixture_of(
            ("user-person", "renamed@example.com"),
            "account-one",
            "2026-09-18T02:48:26Z",
            "at-renamed",
        );
        std::fs::write(attempt.path().join(AUTH_FILE), &renamed).expect("their new login");

        let store = take_login(root.path(), "acct-1", attempt.path()).expect("their own login");
        assert_eq!(
            store.accounts[0].email.as_deref(),
            Some("renamed@example.com")
        );
        assert_eq!(
            std::fs::read_to_string(home.join(AUTH_FILE)).expect("the row's login"),
            renamed
        );
    }

    /// The variable a launch names is the one a look names (t-76759): the
    /// window's `zo models` read reads [`reading_env`], a pane is launched
    /// with [`launch_env`], and only the launch carries settings and puts
    /// the login in the runtime home. The carry here is from a fixture, so
    /// the person's own `~/.codex` is never read.
    #[test]
    fn a_launch_names_the_variable_a_look_names_and_only_the_launch_writes() {
        let root = tempfile::tempdir().expect("a data root");
        let source = tempfile::tempdir().expect("a fixture settings home");
        std::fs::write(
            source.path().join("config.toml"),
            "model = \"fixture-model\"\n",
        )
        .expect("fixture config");
        let login = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-fixture");
        let (home, runtime) = one_selected_account(root.path(), &login);

        let looked = reading_env(root.path());
        assert_eq!(
            looked,
            vec![(
                zerocode_core::codex_account::HOME_VAR.to_string(),
                runtime.to_string_lossy().into_owned()
            )]
        );
        assert!(
            !home.join("config.toml").exists() && !runtime.join(AUTH_FILE).exists(),
            "a look wrote into the account or the runtime home"
        );

        let launched = launch_env_with(root.path(), |home| carry_settings(source.path(), home));
        assert_eq!(launched, looked, "a launch names another home than a look");
        assert_eq!(
            std::fs::read_to_string(home.join("config.toml")).expect("carried"),
            "model = \"fixture-model\"\n",
            "the launch did not carry the settings it was handed"
        );
        assert!(
            runtime.join(AUTH_FILE).exists(),
            "the launch did not put the login in the runtime home"
        );
    }

    /// A usage read asks with the copy the panes refreshed (t-6583).
    ///
    /// A chosen account's panes run in the runtime home and rotate their tokens
    /// there; until the next launch reads that copy back, the account's own
    /// home holds the older one, and a usage read of it asked with a token the
    /// pane had already moved past. The same rule as the materialize decides
    /// which copy is live, and the look writes nothing.
    #[test]
    fn a_usage_read_asks_with_the_copy_the_panes_refreshed() {
        let root = tempfile::tempdir().expect("a data root");
        let older = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
        let newer = auth_fixture("account-one", "2026-09-21T06:32:33Z", "at-new");
        let (home, runtime) = one_selected_account(root.path(), &older);
        assert_eq!(active_home(root.path()), Some(home.clone()));

        std::fs::create_dir_all(&runtime).expect("runtime home");
        std::fs::write(runtime.join(AUTH_FILE), &newer).expect("the pane refreshed");
        assert_eq!(
            active_home(root.path()),
            Some(runtime.clone()),
            "the usage read asked with the copy the pane had rotated past"
        );

        // An older runtime copy does not win, and neither does another login.
        std::fs::write(runtime.join(AUTH_FILE), &older).expect("a stale runtime");
        std::fs::write(home.join(AUTH_FILE), &newer).expect("the account refreshed");
        assert_eq!(active_home(root.path()), Some(home.clone()));
        let stranger = auth_fixture("account-two", "2026-09-22T00:00:00Z", "at-other");
        std::fs::write(runtime.join(AUTH_FILE), &stranger).expect("another login");
        assert_eq!(active_home(root.path()), Some(home.clone()));
        assert_eq!(
            (
                std::fs::read_to_string(runtime.join(AUTH_FILE)).expect("runtime"),
                std::fs::read_to_string(home.join(AUTH_FILE)).expect("home"),
            ),
            (stranger, newer),
            "a usage look wrote a login"
        );
    }

    /// ChatGPT rotates refresh tokens, so the two homes holding one login have
    /// exactly one live branch. Whichever side refreshed LAST is that branch,
    /// and a materialize that ignored `last_refresh` handed the pane a token
    /// the endpoint had already rotated away — the "logs out every day" the
    /// person reported (t-5777).
    #[test]
    fn the_fresher_last_refresh_wins_in_both_directions() {
        let root = tempfile::tempdir().expect("a data root");
        let older = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
        let newer = auth_fixture("account-one", "2026-09-21T06:32:33Z", "at-new");

        // The pane refreshed inside the runtime home: that copy reaches the
        // account's own home AND survives the materialize.
        let (home, runtime) = one_selected_account(root.path(), &older);
        std::fs::create_dir_all(&runtime).expect("runtime home");
        std::fs::write(runtime.join(AUTH_FILE), &newer).expect("seed the runtime");
        write_runtime_record(
            &runtime,
            &CodexRuntimeAuth {
                version: RUNTIME_MODEL_CACHE_VERSION,
                account: Some("acct-1".to_string()),
                written: Some(older.clone()),
            },
        );
        materialize_into(root.path(), &runtime).expect("materialize");
        assert_eq!(
            std::fs::read_to_string(home.join(AUTH_FILE)).expect("read the account home"),
            newer,
            "the rotation inside the runtime home never reached the account"
        );
        assert_eq!(
            std::fs::read_to_string(runtime.join(AUTH_FILE)).expect("read the runtime"),
            newer,
            "the older stored copy was written back over a fresher runtime one"
        );

        // The other direction: a `codex login` refreshed the account's own home
        // while the runtime kept an older copy. The account home stands and the
        // runtime follows it.
        std::fs::write(home.join(AUTH_FILE), &newer).expect("the account refreshed");
        std::fs::write(runtime.join(AUTH_FILE), &older).expect("a stale runtime");
        write_runtime_record(
            &runtime,
            &CodexRuntimeAuth {
                version: RUNTIME_MODEL_CACHE_VERSION,
                account: Some("acct-1".to_string()),
                written: Some(newer.clone()),
            },
        );
        materialize_into(root.path(), &runtime).expect("materialize");
        assert_eq!(
            std::fs::read_to_string(home.join(AUTH_FILE)).expect("read the account home"),
            newer,
            "an older runtime copy overwrote the account's newer login"
        );
        assert_eq!(
            std::fs::read_to_string(runtime.join(AUTH_FILE)).expect("read the runtime"),
            newer,
            "the runtime kept a stale login"
        );
    }

    /// A login in the shared home goes to the account it names. A stranger's is
    /// saved nowhere, and one renewed by a pane from before a switch does not
    /// land on the account chosen since.
    #[test]
    fn a_login_in_the_shared_home_goes_to_the_account_it_names() {
        let root = tempfile::tempdir().expect("a data root");
        let mine = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-mine");
        let (home, runtime) = one_selected_account(root.path(), &mine);
        let mut store = read_store(root.path());
        let other = account_home(root.path(), "acct-2").expect("a safe id");
        store.accounts.push(CodexAccount {
            id: "acct-2".to_string(),
            provider_account_id: Some("account-two".to_string()),
            home_dir: other.to_string_lossy().into_owned(),
            ..store.accounts[0].clone()
        });
        write_store(root.path(), &store).expect("store");
        materialize_into(root.path(), &runtime).expect("materialize");
        let read = |home: &Path| std::fs::read_to_string(home.join(AUTH_FILE)).ok();

        let person = ("user-person", "person@example.com");
        for (who, account, kept) in [
            (person, "account-three", false),
            // A colleague in the same workspace.
            (("user-other", "other@example.com"), "account-one", false),
            (person, "account-two", true),
        ] {
            let theirs = auth_fixture_of(who, account, "2026-09-22T00:00:00Z", "at-theirs");
            std::fs::write(runtime.join(AUTH_FILE), &theirs).expect("another login");
            materialize_into(root.path(), &runtime).expect("materialize");
            assert_eq!(read(&other), kept.then_some(theirs));
            assert_eq!(read(&home), Some(mine.clone()), "a login was lost");
            assert_eq!(read(&runtime), Some(mine.clone()), "a pane runs as another");
        }
    }

    /// The login that was put in the shared home, renewed, is still the row's it
    /// was put there for. An older window left rows that share a name and rows
    /// whose home holds a login of another name, and by name alone their next
    /// switch signed them out.
    #[test]
    fn a_renewed_login_goes_back_to_the_row_it_was_put_there_for() {
        let root = tempfile::tempdir().expect("a data root");
        let mine = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-mine");
        let (home, runtime) = one_selected_account(root.path(), &mine);
        let mut store = read_store(root.path());
        let second = account_home(root.path(), "acct-2").expect("a safe id");
        std::fs::create_dir_all(&second).expect("the second account's home");
        store.accounts.push(CodexAccount {
            id: "acct-2".to_string(),
            home_dir: second.to_string_lossy().into_owned(),
            ..store.accounts[0].clone()
        });
        store.selection.active = Some("acct-2".to_string());
        write_store(root.path(), &store).expect("two rows of one name");
        let read = |home: &Path| std::fs::read_to_string(home.join(AUTH_FILE)).expect("a login");

        for (held, address) in [
            ("account-one", "person@example.com"),
            ("account-no-row-names", "person@example.com"),
            // They changed their address, and the renewed token says so.
            ("account-one", "renamed@example.com"),
        ] {
            let put = auth_fixture(held, "2026-09-18T02:48:26Z", "at-put");
            std::fs::write(second.join(AUTH_FILE), put).expect("the row's login");
            materialize_into(root.path(), &runtime).expect("materialize");
            let renewed = auth_fixture_of(
                ("user-person", address),
                held,
                "2026-09-21T06:32:33Z",
                "at-renewed",
            );
            std::fs::write(runtime.join(AUTH_FILE), &renewed).expect("a pane renewed it");
            materialize_into(root.path(), &runtime).expect("materialize");
            assert_eq!(
                read(&second),
                renewed,
                "{held}, {address}: the row kept a spent login"
            );
        }
        assert_eq!(read(&home), mine, "another row's login was replaced");
    }

    /// The shapes a sync takes for a credential: an account id and an access
    /// token.
    const ACCOUNT: &str = "00000000-0000-0000-0000-000000000001";
    const JWT: &str = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJ0ZXN0In0.c2lnbmF0dXJl";

    /// A pane renewed the machine's own login in the shared home, and something
    /// about the saved accounts was changed before the pane ended. The renewed
    /// login still reaches the machine's own home: left behind, the next launch
    /// put the spent one back, and the login died on both sides.
    #[test]
    fn a_renewed_login_of_the_machines_own_still_goes_home() {
        let root = tempfile::tempdir().expect("a data root");
        let system = tempfile::tempdir().expect("the machine's own home");
        let mirror = zerocode_hookd::codex_mirror::Home::under(root.path());
        let own = system.path().join(AUTH_FILE);
        let put = || {
            materialize_with(root.path(), mirror.path(), Some(system.path().into()))
                .expect("materialize");
        };
        std::fs::write(&own, auth_fixture(ACCOUNT, "2026-09-17T02:48:26Z", JWT)).expect("login");
        put();

        let renewed = auth_fixture(ACCOUNT, "2026-09-21T06:32:33Z", JWT);
        std::fs::write(mirror.path().join(AUTH_FILE), &renewed).expect("the pane renewed it");
        put();
        zerocode_hookd::codex_runtime_auth::sync(&mirror, system.path()).expect("the pane ended");
        assert_eq!(std::fs::read_to_string(&own).expect("the login"), renewed);

        // An account is chosen instead, the same person's: the renewed login
        // goes home first, and the account's own takes its place. The home was
        // filled once more in between, as it is when another account is removed.
        let renewed = auth_fixture(ACCOUNT, "2026-09-22T06:32:33Z", JWT);
        std::fs::write(mirror.path().join(AUTH_FILE), &renewed).expect("the pane renewed it");
        put();
        let chosen = auth_fixture(ACCOUNT, "2026-09-18T02:48:26Z", "at-chosen");
        one_selected_account(root.path(), &chosen);
        put();
        assert_eq!(std::fs::read_to_string(&own).expect("the login"), renewed);
        assert_eq!(
            std::fs::read_to_string(mirror.path().join(AUTH_FILE)).expect("the shared home"),
            chosen
        );
    }

    /// The machine's own login was chosen, and somebody signed in inside a pane
    /// as a saved account. Choosing that account runs on the login they made
    /// and not on the older one of its row.
    #[test]
    fn a_login_made_beside_the_machines_own_goes_to_the_row_it_names() {
        const SAVED: &str = "00000000-0000-0000-0000-000000000002";
        let root = tempfile::tempdir().expect("a data root");
        let system = tempfile::tempdir().expect("the machine's own home");
        let runtime = runtime_home(root.path());
        let read = |home: &Path| std::fs::read_to_string(home.join(AUTH_FILE)).expect("a login");
        let choose = |active: Option<&str>| {
            let mut store = read_store(root.path());
            store.accounts[0].provider_account_id = Some(SAVED.to_string());
            store.selection.active = active.map(str::to_string);
            write_store(root.path(), &store).expect("the choice");
            materialize_with(root.path(), &runtime, Some(system.path().into()))
                .expect("materialize");
        };
        let own = auth_fixture(ACCOUNT, "2026-09-17T02:48:26Z", JWT);
        std::fs::write(system.path().join(AUTH_FILE), &own).expect("the machine's own login");
        let old = auth_fixture(SAVED, "2026-09-17T02:48:26Z", JWT);
        let (home, _) = one_selected_account(root.path(), &old);
        choose(None);
        assert_eq!(read(&runtime), own);

        let made = auth_fixture(SAVED, "2026-09-22T06:32:33Z", JWT);
        std::fs::write(runtime.join(AUTH_FILE), &made).expect("signed in inside a pane");
        choose(Some("acct-1"));
        assert_eq!((read(&home), read(&runtime)), (made.clone(), made));
        assert_eq!(read(system.path()), own);
    }

    /// A split fills the shared home while it holds the window's team table, and
    /// whoever holds the launch lease may be waiting for that table (t-51380).
    #[test]
    fn filling_the_home_from_under_the_team_table_waits_for_no_lease() {
        use zerocode_hookd::codex_runtime_auth::{LAUNCH_LEASE_PATIENCE, acquire_launch_lock};
        let root = tempfile::tempdir().expect("a data root");
        let system = tempfile::tempdir().expect("the machine's own home");
        let chosen = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-chosen");
        one_selected_account(root.path(), &chosen);
        let mirror = zerocode_hookd::codex_mirror::Home::under(root.path());
        let lease = acquire_launch_lock(&mirror).expect("another launch holds the lease");
        let renewed = auth_fixture("account-own", "2026-09-21T06:32:33Z", "at-renewed");
        std::fs::write(mirror.path().join(AUTH_FILE), renewed).expect("a login to return first");

        let asked = std::time::Instant::now();
        crate::agent_teams::under_team_table(|| {
            materialize_with(root.path(), mirror.path(), Some(system.path().into()))
        })
        .expect("materialize");
        assert!(asked.elapsed() < LAUNCH_LEASE_PATIENCE, "it waited");
        drop(lease);
        assert_eq!(
            std::fs::read_to_string(mirror.path().join(AUTH_FILE)).expect("the shared home"),
            chosen
        );
    }

    /// Another account's file is not a fresher copy of this one, whatever its
    /// stamp says — the identity gate, checked here because the direction rule
    /// is what would otherwise move tokens between two people's homes.
    #[test]
    fn a_different_account_never_wins_on_its_stamp() {
        let mine = auth_fixture("account-one", "2026-09-17T02:48:26Z", "at-old");
        let theirs = auth_fixture("account-two", "2026-09-21T06:32:33Z", "at-new");
        assert!(!runtime_copy_wins(&theirs, &mine));
        assert!(runtime_copy_wins(
            &auth_fixture("account-one", "2026-09-21T06:32:33Z", "at-new"),
            &mine
        ));
        // No stamp at all is not a proof of freshness.
        assert!(!runtime_copy_wins(
            &auth_fixture("account-one", "", "at-new"),
            &mine
        ));
    }

    #[test]
    fn a_hostile_id_never_becomes_a_path() {
        let root = tempfile::tempdir().expect("no temp dir");
        for hostile in ["..", "../../etc", "a/b", "", "a b", &"x".repeat(65)] {
            assert!(
                account_home(root.path(), hostile).is_none(),
                "`{hostile}` was accepted as a directory name"
            );
        }
        let good = account_store::new_id(ID_LETTER, 1_700_000_000_000);
        assert!(account_home(root.path(), &good).is_some());
        // And the home is one level under the account's own directory, so our
        // bookkeeping can never collide with a name the CLI wants.
        assert!(
            account_home(root.path(), &good)
                .unwrap()
                .ends_with(Path::new(&good).join(MANAGED_HOME_DIR))
        );
    }

    #[test]
    fn account_index_and_managed_homes_use_their_injected_roots() {
        let config = tempfile::tempdir().expect("no config dir");
        let local_data = tempfile::tempdir().expect("no local data dir");

        assert_eq!(
            store_file(config.path()),
            config.path().join(ACCOUNT_STORE_FILE)
        );
        assert_eq!(
            account_home(local_data.path(), "c1").expect("safe account id"),
            local_data
                .path()
                .join(MANAGED_ACCOUNTS_DIR)
                .join("c1")
                .join(MANAGED_HOME_DIR)
        );
    }

    #[test]
    fn removal_deletes_only_the_home_owned_by_the_injected_local_data_root() {
        let config = tempfile::tempdir().expect("no config dir");
        let local_data = tempfile::tempdir().expect("no local data dir");
        let external = tempfile::tempdir().expect("no external dir");
        let foreign = external.path().join("foreign-home");
        std::fs::create_dir_all(&foreign).expect("make foreign home");

        let account = |id: &str, home: &Path| CodexAccount {
            id: id.to_string(),
            email: None,
            workspace_label: None,
            provider_account_id: None,
            home_dir: home.to_string_lossy().into_owned(),
            added_at: 1,
        };
        write_store(
            config.path(),
            &CodexAccountStore {
                accounts: vec![account("c-foreign", &foreign)],
                selection: CodexSelection {
                    active: Some("c-foreign".into()),
                },
            },
        )
        .expect("write store");
        remove_account(config.path(), local_data.path(), "c-foreign").expect("remove row");
        assert!(foreign.is_dir(), "an external agent home was deleted");

        let managed = account_home(local_data.path(), "c-managed").expect("managed path");
        std::fs::create_dir_all(&managed).expect("make managed home");
        let owned = managed.parent().expect("account directory").to_path_buf();
        write_store(
            config.path(),
            &CodexAccountStore {
                accounts: vec![account("c-managed", &managed)],
                selection: CodexSelection::default(),
            },
        )
        .expect("write store");
        remove_account(config.path(), local_data.path(), "c-managed").expect("remove account");
        assert!(!owned.exists(), "the app-owned account home was retained");
    }

    #[test]
    fn an_api_key_login_is_a_login_and_a_missing_one_is_not() {
        let dir = tempfile::tempdir().expect("no temp dir");
        assert!(!signed_in(dir.path()));
        std::fs::write(dir.path().join(AUTH_FILE), r#"{"OPENAI_API_KEY":"sk-x"}"#).expect("write");
        assert!(
            signed_in(dir.path()),
            "a key login read as signed out, which is wrong about an account \
             that works"
        );
    }

    #[test]
    fn a_managed_home_inherits_settings_but_never_a_login() {
        let root = tempfile::tempdir().expect("no temp dir");
        let source = root.path().join(SYSTEM_HOME_DIR);
        std::fs::create_dir_all(&source).expect("mkdir");
        std::fs::write(source.join("config.toml"), "model = \"gpt-5\"\n").expect("write");
        std::fs::write(source.join("AGENTS.md"), "# house rules\n").expect("write");
        std::fs::write(source.join(AUTH_FILE), r#"{"OPENAI_API_KEY":"sk-theirs"}"#).expect("write");
        let home = root.path().join("managed");
        std::fs::create_dir_all(&home).expect("mkdir");

        // The fixture is handed in directly. This test used to swap `HOME`
        // around the call and swear no other thread read the environment —
        // which was false: tests run in parallel, the icon cache resolves its
        // path through `HOME` twice in a row, and the swap landing between
        // those two reads was a flaky suite (and setenv racing getenv can
        // crash outright). Injection is the version of this test that cannot
        // lie about its neighbours.
        carry_settings(&source, &home);

        assert_eq!(
            std::fs::read_to_string(home.join("config.toml")).expect("config"),
            "model = \"gpt-5\"\n"
        );
        assert!(home.join("AGENTS.md").exists());
        // The one file that must never travel: the whole point of this
        // directory is that it holds a DIFFERENT login.
        assert!(
            !home.join(AUTH_FILE).exists(),
            "a login was copied into a managed home"
        );
    }

    #[test]
    fn materializing_switches_credentials_into_shared_runtime_in_real_time() {
        let config = tempfile::tempdir().expect("no config dir");
        let local_data = tempfile::tempdir().expect("no local data dir");

        let acct1_home = account_home(local_data.path(), "c1").expect("c1 home");
        let acct2_home = account_home(local_data.path(), "c2").expect("c2 home");
        std::fs::create_dir_all(&acct1_home).expect("mkdir c1");
        std::fs::create_dir_all(&acct2_home).expect("mkdir c2");

        let token1 = r#"{"OPENAI_API_KEY":"sk-account-1"}"#;
        let token2 = r#"{"OPENAI_API_KEY":"sk-account-2"}"#;
        std::fs::write(acct1_home.join(AUTH_FILE), token1).expect("write token1");
        std::fs::write(acct2_home.join(AUTH_FILE), token2).expect("write token2");
        let models1 = r#"{"models":[{"slug":"account-1-only"}]}"#;
        let models2 = r#"{"models":[{"slug":"account-2-only"}]}"#;
        std::fs::write(acct1_home.join(MODEL_CACHE_FILE), models1).expect("write models1");
        std::fs::write(acct2_home.join(MODEL_CACHE_FILE), models2).expect("write models2");

        let account = |id: &str, home: &Path| CodexAccount {
            id: id.to_string(),
            email: None,
            workspace_label: None,
            provider_account_id: None,
            home_dir: home.to_string_lossy().into_owned(),
            added_at: 1,
        };

        write_store(
            config.path(),
            &CodexAccountStore {
                accounts: vec![account("c1", &acct1_home), account("c2", &acct2_home)],
                selection: CodexSelection {
                    active: Some("c1".into()),
                },
            },
        )
        .expect("write store");

        // 1. Initial selection: c1 is active.
        materialize(config.path(), local_data.path()).expect("materialize c1");
        let runtime = runtime_home(local_data.path());
        assert_eq!(
            std::fs::read_to_string(runtime.join(AUTH_FILE)).expect("read runtime auth"),
            token1
        );
        assert_eq!(
            std::fs::read_to_string(runtime.join(MODEL_CACHE_FILE)).expect("read runtime models"),
            models1,
            "the first selected account's model cache was not materialized"
        );

        // 2. Real-time switch to c2:
        select_account(config.path(), local_data.path(), Some("c2")).expect("select c2");
        assert_eq!(
            std::fs::read_to_string(runtime.join(AUTH_FILE)).expect("read runtime auth"),
            token2,
            "switching to c2 did not update runtime auth in real-time"
        );
        assert_eq!(
            std::fs::read_to_string(runtime.join(MODEL_CACHE_FILE)).expect("read runtime models"),
            models2,
            "switching to c2 retained c1's model cache"
        );

        // 3. Launch env points at the single shared runtime home.
        let env = launch_env(config.path());
        assert_eq!(
            env,
            vec![(
                zerocode_core::codex_account::HOME_VAR.to_string(),
                runtime.to_string_lossy().into_owned()
            )],
            "launch_env must point at the shared runtime home"
        );

        // 4. Token rotation read-back: simulate CLI refreshing token in runtime home.
        let refreshed_token2 = r#"{"OPENAI_API_KEY":"sk-account-2-refreshed"}"#;
        std::fs::write(runtime.join(AUTH_FILE), refreshed_token2).expect("write refreshed token2");

        // Switch back to c1: c2's refreshed token must be read back to c2's home!
        select_account(config.path(), local_data.path(), Some("c1")).expect("select c1");
        assert_eq!(
            std::fs::read_to_string(acct2_home.join(AUTH_FILE)).expect("read c2 auth"),
            refreshed_token2,
            "refreshed token was not read back into c2 account store"
        );
        assert_eq!(
            std::fs::read_to_string(runtime.join(AUTH_FILE)).expect("read runtime auth"),
            token1,
            "runtime auth was not updated to c1"
        );
    }
}
