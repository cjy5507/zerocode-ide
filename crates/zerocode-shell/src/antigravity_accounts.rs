//! Antigravity (`agy`) native multi-profile storage, slot swap, and `agy acp --login` relay.
//!
//! Unlike Claude (`CLAUDE_CONFIG_DIR`) and Codex (`CODEX_HOME`), `agy` stores a single
//! machine-wide login in the OS credential store (or `~/.gemini/antigravity-cli/antigravity-oauth-token`).
//! ZeroCode stores saved profile secrets in [`VerifiedSecretStore`] (`dev.zerocode.antigravity-accounts`)
//! and metadata in `antigravity-accounts.json`, swapping the selected snapshot into `agy`'s
//! native slot on explicit selection or auto-switch.
//!
//! Listings on macOS inspect only keychain item attributes (`cdat`/`mdat`, never `-w`) so
//! opening Settings never triggers a macOS keychain password prompt.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
#[cfg(all(any(target_os = "macos", target_os = "linux", windows), not(test)))]
use zerocode_core::antigravity_account::encode_keychain_value;
use zerocode_core::antigravity_account::{
    AntigravityAccount, AntigravityAccountStore, KeychainRevision, ParsedAntigravityCredential,
    VerifiedAntigravityLogin, decode_keychain_value, duplicate_of, extract_agy_login_answer,
    extract_agy_login_url, parse_native_credential, read_google_identity_claims,
};
#[cfg(all(target_os = "macos", not(test)))]
use zerocode_core::antigravity_account::{MAX_CREDENTIAL_BYTES, parse_macos_keychain_attributes};
use zerocode_core::held_file_lock::HeldFileLock;
use zerocode_core::provider_profile::{ProfileIsolation, ProfileSummary};
use zeroize::Zeroizing;

use crate::credential_store::VerifiedSecretStore;
use crate::{durable_file, google_login, hooks, shell_path, usage_http};

pub(crate) const ACCOUNT_STORE_FILE: &str = "antigravity-accounts.json";
const VAULT_SERVICE: &str = "dev.zerocode.antigravity-accounts";
#[cfg(not(test))]
const NATIVE_SERVICE: &str = "gemini";
#[cfg(not(test))]
const NATIVE_ACCOUNT: &str = "antigravity";
const USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";

const LOCK_TRIES: u32 = 50;
const LOCK_WAIT: Duration = Duration::from_millis(50);
#[cfg(all(target_os = "macos", not(test)))]
const ATTRIBUTE_READ_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(all(target_os = "macos", not(test)))]
const SECRET_PROMPT_TIMEOUT: Duration = Duration::from_secs(60);
const LOGIN_DEADLINE: Duration = Duration::from_secs(300);

/// Non-interactive presence verdict for `agy`'s native credential slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgyCredentialPresence {
    Present,
    Absent,
    #[cfg(any(test, target_os = "macos"))]
    Locked,
    #[cfg(any(test, all(unix, not(target_os = "macos"))))]
    KeyringToolMissing,
}

/// Summary of what is currently signed into `agy`'s machine-wide native slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CurrentAgyLogin {
    pub(crate) signed_in: bool,
    pub(crate) unread: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) account_id: Option<String>,
    pub(crate) saved: bool,
}

/// Full report rendered by Settings → AI Provider Accounts → Antigravity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AntigravityAccountsReport {
    pub(crate) isolation: ProfileIsolation,
    pub(crate) accounts: Vec<ProfileSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) active: Option<String>,
    pub(crate) current: CurrentAgyLogin,
    pub(crate) can_add: bool,
    pub(crate) usage_enabled: bool,
    pub(crate) autoswitch_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vault_error: Option<String>,
}

/// Live status of an in-flight `agy acp --login` flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AntigravityLoginStatus {
    pub(crate) phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) flow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Injectable seam over `agy`'s OS-native credential slot so tests never touch real keychains.
pub(crate) trait NativeSlot: Send + Sync {
    fn presence(&self) -> AgyCredentialPresence;
    fn revision(&self) -> Result<Option<KeychainRevision>, String>;
    fn read_secret(&self) -> Result<Option<Zeroizing<String>>, String>;
    fn write_secret(&self, contents: &str) -> Result<(), String>;
}

/// Production native slot backed by OS keychain / `agy` token file.
pub(crate) struct OsNativeSlot;

fn token_file_path_from_home(home: &Path) -> PathBuf {
    home.join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token")
}

#[cfg(not(test))]
fn token_file_path() -> Option<PathBuf> {
    crate::person_home::person_home().map(|home| token_file_path_from_home(&home))
}

fn read_token_file(path: &Path) -> Result<Option<Zeroizing<String>>, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let decoded = decode_keychain_value(&raw).map_err(str::to_string)?;
            if decoded.trim().is_empty() {
                return Ok(None);
            }
            parse_native_credential(&decoded).map_err(str::to_string)?;
            Ok(Some(Zeroizing::new(decoded)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(any(target_os = "linux", test))]
fn write_token_file(path: &Path, contents: &str) -> Result<(), String> {
    parse_native_credential(contents).map_err(str::to_string)?;
    let parent = path
        .parent()
        .ok_or_else(|| "Antigravity 토큰 경로에 상위 폴더가 없습니다".to_string())?;
    durable_file::ensure_private_directory(parent).map_err(|error| error.to_string())?;
    durable_file::replace_bytes(path, contents.as_bytes()).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos_slot {
    use super::*;

    #[cfg(not(test))]
    const KEYCHAIN_LOCK_CHECK_JXA: &str = concat!(
        "ObjC.import('Security');",
        "function run(argv) {",
        "  var status = Ref();",
        "  var err;",
        "  if (argv.length > 0 && argv[0]) {",
        "    var ref = Ref();",
        "    err = $.SecKeychainOpen(argv[0], ref);",
        "    if (err !== 0) return 'error';",
        "    err = $.SecKeychainGetStatus(ref[0], status);",
        "  } else {",
        "    err = $.SecKeychainGetStatus(null, status);",
        "  }",
        "  if (err !== 0) return 'error';",
        "  return (status[0] & 1) !== 0 ? 'unlocked' : 'locked';",
        "}"
    );

    #[cfg(not(test))]
    struct SecurityRun {
        code: Option<i32>,
        stdout: String,
        timed_out: bool,
    }

    #[cfg(not(test))]
    fn run_security(
        args: &[&str],
        stdin_text: Option<&str>,
        timeout: Duration,
    ) -> Result<SecurityRun, String> {
        use std::io::Read as _;
        use std::process::Stdio;

        crate::credential_store_policy::ensure_access()?;
        let mut cmd = crate::proc::quiet_command("/usr/bin/security");
        cmd.args(args)
            .stdin(if stdin_text.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|error| error.to_string())?;
        if let Some(input) = stdin_text
            && let Some(mut pipe) = child.stdin.take()
            && let Err(error) = pipe.write_all(input.as_bytes())
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("security 입력 전달 실패: {error}"));
        }
        let mut stdout_pipe = child.stdout.take();
        let out_handle = std::thread::spawn(move || -> Vec<u8> {
            let mut buf = Vec::new();
            if let Some(ref mut pipe) = stdout_pipe {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let room = MAX_CREDENTIAL_BYTES.saturating_sub(buf.len());
                    if room == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            buf
        });
        let deadline = Instant::now() + timeout;
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() >= deadline => {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().ok();
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error.to_string());
                }
            }
        };
        let stdout_bytes = out_handle.join().unwrap_or_default();
        Ok(SecurityRun {
            code: status.and_then(|s| s.code()),
            stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
            timed_out,
        })
    }

    #[cfg(not(test))]
    fn keychain_unlocked(keychain_path: Option<&str>) -> bool {
        let mut cmd = crate::proc::quiet_command("/usr/bin/osascript");
        cmd.args(["-l", "JavaScript", "-e", KEYCHAIN_LOCK_CHECK_JXA]);
        if let Some(path) = keychain_path {
            cmd.arg(path);
        }
        cmd.output()
            .ok()
            .filter(|out| out.status.success())
            .is_some_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "unlocked")
    }

    #[cfg(not(test))]
    fn map_security_error(run: &SecurityRun) -> String {
        if run.timed_out || run.code == Some(36) {
            return "macOS 키체인이 응답하지 않습니다. 잠금을 해제한 뒤 다시 시도하세요."
                .to_string();
        }
        if matches!(run.code, Some(51 | 128)) {
            return "macOS 키체인에서 agy 로그인 접근이 거부되었습니다. 팝업에서 허용해 주세요."
                .to_string();
        }
        "Antigravity macOS 키체인에 접근하지 못했습니다.".to_string()
    }

    pub(super) fn presence() -> AgyCredentialPresence {
        #[cfg(test)]
        {
            AgyCredentialPresence::Absent
        }
        #[cfg(not(test))]
        {
            if crate::credential_store_policy::disabled() {
                return token_file_path()
                    .and_then(|p| read_token_file(&p).ok().flatten())
                    .map_or(AgyCredentialPresence::Absent, |_| {
                        AgyCredentialPresence::Present
                    });
            }
            let Ok(run) = run_security(
                &[
                    "find-generic-password",
                    "-s",
                    NATIVE_SERVICE,
                    "-a",
                    NATIVE_ACCOUNT,
                ],
                None,
                ATTRIBUTE_READ_TIMEOUT,
            ) else {
                return AgyCredentialPresence::Locked;
            };
            if run.timed_out {
                return AgyCredentialPresence::Locked;
            }
            if run.code == Some(44) {
                return token_file_path()
                    .and_then(|p| read_token_file(&p).ok().flatten())
                    .map_or(AgyCredentialPresence::Absent, |_| {
                        AgyCredentialPresence::Present
                    });
            }
            if run.code != Some(0) || run.stdout.trim().is_empty() {
                return AgyCredentialPresence::Locked;
            }
            let path =
                parse_macos_keychain_attributes(&run.stdout, 0).and_then(|rev| rev.keychain_path);
            if keychain_unlocked(path.as_deref()) {
                AgyCredentialPresence::Present
            } else {
                AgyCredentialPresence::Locked
            }
        }
    }

    pub(super) fn revision() -> Result<Option<KeychainRevision>, String> {
        #[cfg(test)]
        {
            Ok(None)
        }
        #[cfg(not(test))]
        {
            let started_at_ms = crate::usage_runtime::epoch_ms_now();
            let run = run_security(
                &[
                    "find-generic-password",
                    "-s",
                    NATIVE_SERVICE,
                    "-a",
                    NATIVE_ACCOUNT,
                ],
                None,
                ATTRIBUTE_READ_TIMEOUT,
            )?;
            if run.code == Some(44) && !run.timed_out {
                return Ok(None);
            }
            if run.code == Some(0) && !run.timed_out {
                return Ok(parse_macos_keychain_attributes(&run.stdout, started_at_ms));
            }
            Err(map_security_error(&run))
        }
    }

    pub(super) fn read_secret() -> Result<Option<Zeroizing<String>>, String> {
        #[cfg(test)]
        {
            Ok(None)
        }
        #[cfg(not(test))]
        {
            let run = run_security(
                &[
                    "find-generic-password",
                    "-s",
                    NATIVE_SERVICE,
                    "-a",
                    NATIVE_ACCOUNT,
                    "-w",
                ],
                None,
                SECRET_PROMPT_TIMEOUT,
            )?;
            if run.code == Some(44) && !run.timed_out {
                return match token_file_path() {
                    Some(path) => read_token_file(&path),
                    None => Ok(None),
                };
            }
            if run.code == Some(0) && !run.timed_out {
                let decoded = decode_keychain_value(&run.stdout).map_err(str::to_string)?;
                parse_native_credential(&decoded).map_err(str::to_string)?;
                return Ok(Some(Zeroizing::new(decoded)));
            }
            Err(map_security_error(&run))
        }
    }

    pub(super) fn write_secret(contents: &str) -> Result<(), String> {
        parse_native_credential(contents).map_err(str::to_string)?;
        #[cfg(test)]
        {
            let _ = contents;
            Err("keychain writes are disabled in tests".to_string())
        }
        #[cfg(not(test))]
        {
            let encoded = encode_keychain_value(contents).map_err(str::to_string)?;
            let line = format!(
                "add-generic-password -U -s \"{NATIVE_SERVICE}\" -a \"{NATIVE_ACCOUNT}\" -w {encoded}\n"
            );
            if line.len() > 4096 {
                return Err(
                    "Antigravity 자격 증명이 macOS security 명령 제한을 넘었습니다.".to_string(),
                );
            }
            let run = run_security(&["-i"], Some(&line), SECRET_PROMPT_TIMEOUT)?;
            if run.code != Some(0) || run.timed_out {
                return Err(map_security_error(&run));
            }
            let actual = read_secret()?;
            if actual.as_deref().map(String::as_str) != Some(contents) {
                return Err("Antigravity 키체인 기록 검증에 실패했습니다.".to_string());
            }
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_slot {
    use super::*;

    #[cfg(not(test))]
    fn uses_file_store() -> bool {
        [
            "SSH_TTY",
            "SSH_CLIENT",
            "SSH_CONNECTION",
            "WSL_DISTRO_NAME",
            "WSL_INTEROP",
        ]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
            || std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .map(|v| v.is_empty() || v == "none:" || v == "disabled:")
                .unwrap_or(true)
            || Path::new("/.dockerenv").exists()
    }

    pub(super) fn presence() -> AgyCredentialPresence {
        #[cfg(not(test))]
        {
            if uses_file_store() {
                return token_file_path()
                    .and_then(|p| read_token_file(&p).ok().flatten())
                    .map_or(AgyCredentialPresence::Absent, |_| {
                        AgyCredentialPresence::Present
                    });
            }
            let out = crate::proc::quiet_command("secret-tool")
                .args([
                    "lookup",
                    "service",
                    NATIVE_SERVICE,
                    "account",
                    NATIVE_ACCOUNT,
                ])
                .output();
            match out {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => token_file_path()
                    .and_then(|p| read_token_file(&p).ok().flatten())
                    .map_or(AgyCredentialPresence::KeyringToolMissing, |_| {
                        AgyCredentialPresence::Present
                    }),
                Ok(out) if out.status.success() && !out.stdout.is_empty() => {
                    AgyCredentialPresence::Present
                }
                _ => token_file_path()
                    .and_then(|p| read_token_file(&p).ok().flatten())
                    .map_or(AgyCredentialPresence::Absent, |_| {
                        AgyCredentialPresence::Present
                    }),
            }
        }
        #[cfg(test)]
        AgyCredentialPresence::Absent
    }

    pub(super) fn read_secret() -> Result<Option<Zeroizing<String>>, String> {
        #[cfg(not(test))]
        {
            if uses_file_store() {
                return match token_file_path() {
                    Some(path) => read_token_file(&path),
                    None => Ok(None),
                };
            }
            let out = crate::proc::quiet_command("secret-tool")
                .args([
                    "lookup",
                    "service",
                    NATIVE_SERVICE,
                    "account",
                    NATIVE_ACCOUNT,
                ])
                .output();
            if let Ok(out) = out
                && out.status.success()
            {
                let text = String::from_utf8_lossy(&out.stdout);
                let decoded = decode_keychain_value(&text).map_err(str::to_string)?;
                if !decoded.trim().is_empty() {
                    parse_native_credential(&decoded).map_err(str::to_string)?;
                    return Ok(Some(Zeroizing::new(decoded)));
                }
            }
            match token_file_path() {
                Some(path) => read_token_file(&path),
                None => Ok(None),
            }
        }
        #[cfg(test)]
        Ok(None)
    }

    pub(super) fn write_secret(contents: &str) -> Result<(), String> {
        parse_native_credential(contents).map_err(str::to_string)?;
        #[cfg(not(test))]
        {
            if uses_file_store() {
                let path =
                    token_file_path().ok_or_else(|| "홈 폴더를 찾지 못했습니다".to_string())?;
                return write_token_file(&path, contents);
            }
            use std::process::Stdio;
            let encoded = encode_keychain_value(contents).map_err(str::to_string)?;
            let mut child = crate::proc::quiet_command("secret-tool")
                .args([
                    "store",
                    "--label",
                    "Antigravity OAuth",
                    "service",
                    NATIVE_SERVICE,
                    "account",
                    NATIVE_ACCOUNT,
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| error.to_string())?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(encoded.as_bytes())
                    .map_err(|error| error.to_string())?;
            }
            let status = child.wait().map_err(|error| error.to_string())?;
            if !status.success() {
                return Err("Linux secret-tool에 자격 증명을 저장하지 못했습니다.".to_string());
            }
            Ok(())
        }
        #[cfg(test)]
        {
            let _ = contents;
            Err("Linux keyring writes are disabled in tests".to_string())
        }
    }
}

#[cfg(windows)]
mod windows_slot {
    use super::*;

    #[cfg(not(test))]
    fn cred_entry() -> Result<keyring_core::Entry, String> {
        use keyring_core::api::CredentialStoreApi as _;
        let store =
            windows_native_keyring_store::Store::new().map_err(|error| error.to_string())?;
        let target = format!("{NATIVE_SERVICE}:{NATIVE_ACCOUNT}");
        let modifiers = std::collections::HashMap::from([("target", target.as_str())]);
        store
            .build(NATIVE_SERVICE, NATIVE_ACCOUNT, Some(&modifiers))
            .map_err(|error| error.to_string())
    }

    pub(super) fn presence() -> AgyCredentialPresence {
        #[cfg(not(test))]
        {
            if let Ok(entry) = cred_entry()
                && entry.get_credential().is_ok()
            {
                return AgyCredentialPresence::Present;
            }
            token_file_path()
                .and_then(|p| read_token_file(&p).ok().flatten())
                .map_or(AgyCredentialPresence::Absent, |_| {
                    AgyCredentialPresence::Present
                })
        }
        #[cfg(test)]
        AgyCredentialPresence::Absent
    }

    pub(super) fn read_secret() -> Result<Option<Zeroizing<String>>, String> {
        #[cfg(not(test))]
        {
            if let Ok(entry) = cred_entry() {
                match entry.get_secret() {
                    Ok(bytes) => {
                        let raw = String::from_utf8(bytes)
                            .map_err(|_| "Antigravity 자격 증명이 UTF-8이 아닙니다.".to_string())?;
                        let decoded = decode_keychain_value(&raw).map_err(str::to_string)?;
                        parse_native_credential(&decoded).map_err(str::to_string)?;
                        return Ok(Some(Zeroizing::new(decoded)));
                    }
                    Err(keyring_core::Error::NoEntry) => {}
                    Err(error) => return Err(error.to_string()),
                }
            }
            match token_file_path() {
                Some(path) => read_token_file(&path),
                None => Ok(None),
            }
        }
        #[cfg(test)]
        Ok(None)
    }

    pub(super) fn write_secret(contents: &str) -> Result<(), String> {
        parse_native_credential(contents).map_err(str::to_string)?;
        #[cfg(not(test))]
        {
            let entry = cred_entry()?;
            let encoded = encode_keychain_value(contents).map_err(str::to_string)?;
            entry
                .set_secret(encoded.as_bytes())
                .map_err(|error| error.to_string())?;
            Ok(())
        }
        #[cfg(test)]
        {
            let _ = contents;
            Err("credential manager writes are disabled in tests".to_string())
        }
    }
}

impl NativeSlot for OsNativeSlot {
    fn presence(&self) -> AgyCredentialPresence {
        #[cfg(target_os = "macos")]
        {
            macos_slot::presence()
        }
        #[cfg(target_os = "linux")]
        {
            linux_slot::presence()
        }
        #[cfg(windows)]
        {
            windows_slot::presence()
        }
    }

    fn revision(&self) -> Result<Option<KeychainRevision>, String> {
        #[cfg(target_os = "macos")]
        {
            macos_slot::revision()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(None)
        }
    }

    fn read_secret(&self) -> Result<Option<Zeroizing<String>>, String> {
        #[cfg(target_os = "macos")]
        {
            macos_slot::read_secret()
        }
        #[cfg(target_os = "linux")]
        {
            linux_slot::read_secret()
        }
        #[cfg(windows)]
        {
            windows_slot::read_secret()
        }
    }

    fn write_secret(&self, contents: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            macos_slot::write_secret(contents)
        }
        #[cfg(target_os = "linux")]
        {
            linux_slot::write_secret(contents)
        }
        #[cfg(windows)]
        {
            windows_slot::write_secret(contents)
        }
    }
}

pub(crate) fn credential_presence() -> AgyCredentialPresence {
    OsNativeSlot.presence()
}

/* ---- store persistence & vault ------------------------------------------ */

fn store_file(config_root: &Path) -> PathBuf {
    config_root.join(ACCOUNT_STORE_FILE)
}

fn hold_store_lock(path: &Path) -> Result<HeldFileLock, String> {
    let lock_path = path.with_extension("json.lock");
    let file = durable_file::private_lock_file(&lock_path).map_err(|error| error.to_string())?;
    for attempt in 0..LOCK_TRIES {
        match file.try_lock() {
            Ok(()) => return Ok(HeldFileLock::locked(file)),
            Err(error) => {
                let io = std::io::Error::from(error);
                if io.kind() != std::io::ErrorKind::WouldBlock {
                    return Err(io.to_string());
                }
                if attempt + 1 < LOCK_TRIES {
                    std::thread::sleep(LOCK_WAIT);
                }
            }
        }
    }
    Err("Antigravity 계정 저장소가 다른 작업으로 잠겨 있습니다.".to_string())
}

pub(crate) fn read_store(config_root: &Path) -> AntigravityAccountStore {
    let path = store_file(config_root);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn update_store<T>(
    config_root: &Path,
    edit: impl FnOnce(&mut AntigravityAccountStore) -> Result<T, String>,
) -> Result<T, String> {
    let path = store_file(config_root);
    if let Some(parent) = path.parent() {
        durable_file::ensure_private_directory(parent).map_err(|error| error.to_string())?;
    }
    let _lock = hold_store_lock(&path)?;
    let mut store = read_store(config_root);
    let outcome = edit(&mut store)?;
    let mut rendered = serde_json::to_string_pretty(&store).map_err(|error| error.to_string())?;
    rendered.push('\n');
    durable_file::replace_bytes(&path, rendered.as_bytes()).map_err(|error| error.to_string())?;
    Ok(outcome)
}

pub(crate) fn default_vault() -> VerifiedSecretStore {
    VerifiedSecretStore::new(VAULT_SERVICE)
}

fn new_account_id() -> String {
    let token = hooks::random_token().unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let suffix: String = token.chars().take(12).collect();
    format!("agy-{suffix}")
}

fn matching_saved_account(
    accounts: &[AntigravityAccount],
    parsed: &ParsedAntigravityCredential,
) -> Option<String> {
    duplicate_of(accounts, parsed.subject.as_deref(), parsed.email.as_deref())
        .map(|account| account.id.clone())
}

fn fetch_userinfo_email(
    access_token: &str,
    now_ms: i64,
) -> Result<(Option<String>, Option<String>), String> {
    let bearer = format!("Bearer {access_token}");
    let body = usage_http::get_json(USERINFO_URL, &[("Authorization", &bearer)], now_ms)
        .map_err(|failure| format!("Google 사용자 정보를 읽지 못했습니다 ({})", failure.message))?;
    let Some(claims) = read_google_identity_claims(&body) else {
        return Ok((None, None));
    };
    Ok((Some(claims.subject), claims.email))
}

#[derive(Debug, Clone)]
struct ResolvedIdentity {
    subject: Option<String>,
    email: Option<String>,
    parsed: ParsedAntigravityCredential,
}

type UserinfoLookup = dyn Fn(&str, i64) -> Result<(Option<String>, Option<String>), String>;

fn resolve_credential_identity(
    raw_secret: &str,
    now_ms: i64,
    lookup_userinfo: &UserinfoLookup,
    refresh: &google_login::Refresher,
) -> Result<ResolvedIdentity, String> {
    let parsed = parse_native_credential(raw_secret).map_err(str::to_string)?;
    let mut subject = parsed.subject.clone();
    let mut email = parsed.email.clone();
    // A login with no ID token says who it is only to Google, which refuses a
    // spent access token: ask with one renewed on the Google card's road
    // (review 1.1.200, round 4, item 2). The renewed token is not kept.
    if email.is_none()
        && let Some(bearer) = google_login::usable_token_with(
            &google_login::Credentials {
                access_token: parsed.access_token.clone(),
                refresh_token: parsed.refresh_token.clone(),
                expires_at: parsed
                    .expires_at_ms
                    .and_then(|ms| u64::try_from(ms / 1_000).ok()),
                scopes: Vec::new(),
            },
            now_ms,
            refresh,
        )
        && let Ok((remote_sub, remote_email)) = lookup_userinfo(&bearer, now_ms)
    {
        if subject.is_none() {
            subject = remote_sub;
        }
        email = remote_email;
    }
    Ok(ResolvedIdentity {
        subject,
        email,
        parsed,
    })
}

fn verified_login_matches(
    verified: &VerifiedAntigravityLogin,
    revision: &KeychainRevision,
) -> bool {
    verified.fingerprint == revision.fingerprint && verified.created_at == revision.created_at
}

pub(crate) fn active_account(store: &AntigravityAccountStore) -> Option<&AntigravityAccount> {
    store
        .selection
        .selected_account_id
        .as_deref()
        .and_then(|id| store.accounts.iter().find(|account| account.id == id))
}

/// Refuse a turn that would run as an account other than `bound` — a bot
/// bound to it (review 1.1.200, round 2, item 1). `agy` runs as whoever is
/// signed into its one slot, so `bound` must be the selected account AND the
/// login `agy` holds when the turn starts, read then, the way Settings reads
/// it — never the login read last ([`live_login`], round 3, item 1). A login
/// nobody can tell is nobody known, and refuses too: a guess would run
/// someone else's account.
pub(crate) fn require_signed_in_as(config_root: &Path, bound: &str) -> Result<(), String> {
    require_signed_in_as_with(
        config_root,
        &OsNativeSlot,
        bound,
        crate::usage_runtime::epoch_ms_now(),
        &fetch_userinfo_email,
        &google_login::refreshed_access_token,
    )
}

/// [`require_signed_in_as`] with the native slot and the identity lookup
/// handed in, so a test never reaches the machine's own or the network.
pub(crate) fn require_signed_in_as_with(
    config_root: &Path,
    slot: &dyn NativeSlot,
    bound: &str,
    now_ms: i64,
    lookup_userinfo: &UserinfoLookup,
    refresh: &google_login::Refresher,
) -> Result<(), String> {
    let store = read_store(config_root);
    let selected = active_account(&store).map(|account| account.id.as_str());
    let why = if selected != Some(bound) {
        format!(
            "선택된 계정: {}",
            selected.map_or("없음".to_string(), |id| format!("`{id}`"))
        )
    } else {
        match live_login(config_root, &store, slot, now_ms, lookup_userinfo, refresh) {
            Ok(current) if current.account_id.as_deref() == Some(bound) => return Ok(()),
            Err(error) => format!("agy 로그인을 읽지 못했습니다 ({error})."),
            Ok(current) if !current.signed_in => "agy는 로그아웃 상태입니다.".to_string(),
            Ok(current) if current.unread => "agy 로그인이 ZeroCode가 마지막으로 읽은 뒤 바뀌어 \
                 누구인지 모릅니다. 설정의 Antigravity 계정에서 현재 로그인을 읽어 주세요."
                .to_string(),
            Ok(current) => match current.account_id {
                Some(other) => format!("agy에 로그인된 계정: `{other}`"),
                None => "agy에 로그인된 계정은 ZeroCode에 저장되지 않은 계정입니다.".to_string(),
            },
        }
    };
    Err(format!(
        "Antigravity 봇 차례를 거절했습니다. 묶인 계정: `{bound}`. {why}"
    ))
}

/// Who `agy` is signed in as right now, for a turn about to run as them:
/// read the way Settings reads it ([`read_current_with`]), never the login
/// read last — Windows' and Linux's stores and macOS's token file mark no
/// change (review 1.1.200, round 3, item 1). A macOS keychain item is read by
/// its attributes alone ([`keychain_login`]); one whose attributes cannot be
/// read is nobody known.
fn live_login(
    config_root: &Path,
    store: &AntigravityAccountStore,
    slot: &dyn NativeSlot,
    now_ms: i64,
    lookup_userinfo: &UserinfoLookup,
    refresh: &google_login::Refresher,
) -> Result<CurrentAgyLogin, String> {
    match slot.revision()? {
        Some(revision) => Ok(keychain_login(store, &revision)),
        None => read_current_with(config_root, slot, now_ms, lookup_userinfo, refresh),
    }
}

/// Who a macOS keychain item says `agy` is signed in as, by its attributes
/// alone: the login ZeroCode last read from it while the item is unchanged,
/// and nobody known once it has changed. Telling who would take its secret,
/// and reading that can prompt for the keychain password, which only the
/// person's own press in Settings may do.
fn keychain_login(store: &AntigravityAccountStore, revision: &KeychainRevision) -> CurrentAgyLogin {
    let Some(verified) = store
        .verified_login
        .as_ref()
        .filter(|verified| verified_login_matches(verified, revision))
    else {
        return CurrentAgyLogin {
            signed_in: true,
            unread: true,
            email: None,
            account_id: None,
            saved: false,
        };
    };
    let saved = verified
        .account_id
        .as_deref()
        .is_some_and(|id| store.accounts.iter().any(|a| a.id == id));
    CurrentAgyLogin {
        signed_in: true,
        unread: false,
        email: verified.email.clone(),
        account_id: verified.account_id.clone(),
        saved,
    }
}

pub(crate) fn build_report_with(
    config_root: &Path,
    slot: &dyn NativeSlot,
    can_add: bool,
    usage_enabled: bool,
    autoswitch_mode: &str,
) -> AntigravityAccountsReport {
    let store = read_store(config_root);
    let active_id = active_account(&store).map(|account| account.id.clone());
    let current = current_login_view(&store, slot);
    let accounts = store
        .accounts
        .iter()
        .map(|account| ProfileSummary {
            id: account.id.clone(),
            email: account.email.clone(),
            label: Some(account.label()),
            provider_account_id: account.subject.clone(),
            signed_in: true,
            active: active_id.as_deref() == Some(account.id.as_str()),
            created_at: account.created_at,
            updated_at: account.updated_at,
        })
        .collect();
    AntigravityAccountsReport {
        isolation: ProfileIsolation::NativeSlotSwap,
        accounts,
        active: active_id,
        current,
        can_add,
        usage_enabled,
        autoswitch_mode: autoswitch_mode.to_string(),
        vault_error: None,
    }
}

fn current_login_view(store: &AntigravityAccountStore, slot: &dyn NativeSlot) -> CurrentAgyLogin {
    let presence = slot.presence();
    if presence == AgyCredentialPresence::Absent {
        return CurrentAgyLogin {
            signed_in: false,
            unread: false,
            email: None,
            account_id: None,
            saved: false,
        };
    }
    if cfg!(target_os = "macos")
        && let Ok(Some(revision)) = slot.revision()
    {
        return keychain_login(store, &revision);
    }
    // Non-macOS stores (file/Linux/Windows) do not trigger a keychain password dialog,
    // or fallback to cached verified_login when locked.
    if let Some(verified) = store.verified_login.as_ref() {
        let saved = verified
            .account_id
            .as_deref()
            .is_some_and(|id| store.accounts.iter().any(|a| a.id == id));
        return CurrentAgyLogin {
            signed_in: true,
            unread: false,
            email: verified.email.clone(),
            account_id: verified.account_id.clone(),
            saved,
        };
    }
    CurrentAgyLogin {
        signed_in: presence == AgyCredentialPresence::Present,
        unread: presence == AgyCredentialPresence::Present,
        email: None,
        account_id: None,
        saved: false,
    }
}

/// Explicitly read the native `agy` slot (may prompt macOS keychain) and record `verified_login`.
pub(crate) fn read_current_with(
    config_root: &Path,
    slot: &dyn NativeSlot,
    now_ms: i64,
    lookup_userinfo: &UserinfoLookup,
    refresh: &google_login::Refresher,
) -> Result<CurrentAgyLogin, String> {
    let revision = slot.revision().ok().flatten();
    let Some(secret) = slot.read_secret()? else {
        let _ = update_store(config_root, |store| {
            store.verified_login = None;
            Ok(())
        });
        return Ok(CurrentAgyLogin {
            signed_in: false,
            unread: false,
            email: None,
            account_id: None,
            saved: false,
        });
    };
    let resolved = resolve_credential_identity(&secret, now_ms, lookup_userinfo, refresh)?;
    update_store(config_root, |store| {
        let matched_id = duplicate_of(
            &store.accounts,
            resolved.subject.as_deref(),
            resolved.email.as_deref(),
        )
        .map(|account| account.id.clone());
        let saved = matched_id.is_some();
        let fingerprint = revision
            .as_ref()
            .filter(|rev| rev.settled)
            .map(|rev| rev.fingerprint.clone())
            .unwrap_or_default();
        store.verified_login = Some(VerifiedAntigravityLogin {
            fingerprint,
            created_at: revision.as_ref().and_then(|rev| rev.created_at.clone()),
            email: resolved.email.clone(),
            subject: resolved.subject.clone(),
            auth_method: resolved.parsed.auth_method.clone(),
            account_id: matched_id.clone(),
            expires_at_ms: resolved.parsed.expires_at_ms,
            cannot_refresh: resolved.parsed.refresh_token.is_none(),
        });
        Ok(CurrentAgyLogin {
            signed_in: true,
            unread: false,
            email: resolved.email,
            account_id: matched_id,
            saved,
        })
    })
}

/// Save the currently signed-in `agy` login into the ZeroCode vault and select it.
pub(crate) fn save_current_with(
    config_root: &Path,
    slot: &dyn NativeSlot,
    vault: &VerifiedSecretStore,
    now_ms: i64,
    lookup_userinfo: &UserinfoLookup,
    refresh: &google_login::Refresher,
) -> Result<AntigravityAccount, String> {
    let revision = slot.revision().ok().flatten();
    let secret = slot
        .read_secret()?
        .ok_or_else(|| "현재 로그인된 agy 계정이 없습니다. 먼저 agy로 로그인하세요.".to_string())?;
    let resolved = resolve_credential_identity(&secret, now_ms, lookup_userinfo, refresh)?;

    update_store(config_root, |store| {
        let existing_id = duplicate_of(
            &store.accounts,
            resolved.subject.as_deref(),
            resolved.email.as_deref(),
        )
        .or_else(|| {
            let candidate_id = matching_saved_account(&store.accounts, &resolved.parsed);
            candidate_id.and_then(|id| store.accounts.iter().find(|a| a.id == id))
        })
        .map(|account| account.id.clone());
        let account_id = existing_id.unwrap_or_else(new_account_id);
        vault
            .write(
                &account_id,
                Zeroizing::new(resolved.parsed.contents.clone()),
            )
            .map_err(|error| {
                format!("보안 저장소에 Antigravity 계정을 저장하지 못했습니다 ({error:?}).")
            })?;

        let saved_account = if let Some(account) = store
            .accounts
            .iter_mut()
            .find(|account| account.id == account_id)
        {
            if resolved.email.is_some() {
                account.email = resolved.email.clone();
            }
            if resolved.subject.is_some() {
                account.subject = resolved.subject.clone();
            }
            account.auth_method = resolved.parsed.auth_method.clone();
            account.updated_at = now_ms;
            account.clone()
        } else {
            let created = AntigravityAccount {
                id: account_id.clone(),
                email: resolved.email.clone(),
                subject: resolved.subject.clone(),
                auth_method: resolved.parsed.auth_method.clone(),
                created_at: now_ms,
                updated_at: now_ms,
            };
            store.accounts.push(created.clone());
            created
        };

        store.selection.selected_account_id = Some(account_id.clone());
        let fingerprint = revision
            .as_ref()
            .filter(|rev| rev.settled)
            .map(|rev| rev.fingerprint.clone())
            .unwrap_or_default();
        store.verified_login = Some(VerifiedAntigravityLogin {
            fingerprint,
            created_at: revision.as_ref().and_then(|rev| rev.created_at.clone()),
            email: saved_account.email.clone(),
            subject: saved_account.subject.clone(),
            auth_method: saved_account.auth_method.clone(),
            account_id: Some(account_id),
            expires_at_ms: resolved.parsed.expires_at_ms,
            cannot_refresh: resolved.parsed.refresh_token.is_none(),
        });
        Ok(saved_account)
    })
}

/// Read the slot's revision right after a write. A fresh macOS keychain entry reports
/// `settled: false` for its first second, and an unsettled read would store no fingerprint
/// (the card would then call the account just chosen "not saved"), so wait it out once.
fn settled_revision(slot: &dyn NativeSlot) -> Option<KeychainRevision> {
    let mut revision = slot.revision().ok().flatten()?;
    for _ in 0..2 {
        if revision.settled {
            break;
        }
        let wait_ms = revision
            .stable_from_ms
            .saturating_sub(crate::usage_runtime::epoch_ms_now())
            .clamp(0, 1_500);
        std::thread::sleep(Duration::from_millis(wait_ms as u64 + 50));
        revision = slot.revision().ok().flatten()?;
    }
    Some(revision)
}

/// Swap a saved profile from the ZeroCode vault into `agy`'s native slot.
pub(crate) fn select_account_with(
    config_root: &Path,
    slot: &dyn NativeSlot,
    vault: &VerifiedSecretStore,
    id: &str,
) -> Result<AntigravityAccount, String> {
    let store = read_store(config_root);
    let account = store
        .accounts
        .iter()
        .find(|account| account.id == id)
        .cloned()
        .ok_or_else(|| format!("저장된 Antigravity 계정 `{id}`를 찾을 수 없습니다."))?;
    let secret = vault.read(id).map_err(|error| {
        format!("보안 저장소에서 `{id}` 자격 증명을 읽지 못했습니다 ({error:?}).")
    })?;
    let parsed = parse_native_credential(&secret).map_err(str::to_string)?;
    slot.write_secret(&secret)?;
    let revision = settled_revision(slot);
    update_store(config_root, |store| {
        store.selection.selected_account_id = Some(id.to_string());
        let fingerprint = revision
            .as_ref()
            .filter(|rev| rev.settled)
            .map(|rev| rev.fingerprint.clone())
            .unwrap_or_default();
        store.verified_login = Some(VerifiedAntigravityLogin {
            fingerprint,
            created_at: revision.as_ref().and_then(|rev| rev.created_at.clone()),
            email: account.email.clone(),
            subject: account.subject.clone(),
            auth_method: account.auth_method.clone(),
            account_id: Some(id.to_string()),
            expires_at_ms: parsed.expires_at_ms,
            cannot_refresh: parsed.refresh_token.is_none(),
        });
        Ok(())
    })?;
    Ok(account)
}

/// Remove a saved profile from the vault and metadata store.
pub(crate) fn remove_account_with(
    config_root: &Path,
    vault: &VerifiedSecretStore,
    id: &str,
) -> Result<(), String> {
    let _ = vault.delete(id);
    update_store(config_root, |store| {
        let before = store.accounts.len();
        store.accounts.retain(|account| account.id != id);
        if store.accounts.len() == before {
            return Err(format!(
                "저장된 Antigravity 계정 `{id}`를 찾을 수 없습니다."
            ));
        }
        if store.selection.selected_account_id.as_deref() == Some(id) {
            store.selection.selected_account_id = None;
        }
        if store
            .verified_login
            .as_ref()
            .and_then(|v| v.account_id.as_deref())
            == Some(id)
            && let Some(ref mut verified) = store.verified_login
        {
            verified.account_id = None;
        }
        Ok(())
    })
}

pub(crate) fn report(
    config_root: &Path,
    can_add: bool,
    usage_enabled: bool,
    autoswitch_mode: &str,
) -> AntigravityAccountsReport {
    build_report_with(
        config_root,
        &OsNativeSlot,
        can_add,
        usage_enabled,
        autoswitch_mode,
    )
}

pub(crate) fn read_current(config_root: &Path, now_ms: i64) -> Result<CurrentAgyLogin, String> {
    read_current_with(
        config_root,
        &OsNativeSlot,
        now_ms,
        &fetch_userinfo_email,
        &google_login::refreshed_access_token,
    )
}

pub(crate) fn save_current(config_root: &Path, now_ms: i64) -> Result<AntigravityAccount, String> {
    let vault = default_vault();
    save_current_with(
        config_root,
        &OsNativeSlot,
        &vault,
        now_ms,
        &fetch_userinfo_email,
        &google_login::refreshed_access_token,
    )
}

pub(crate) fn select_account(config_root: &Path, id: &str) -> Result<AntigravityAccount, String> {
    select_account_with(config_root, &OsNativeSlot, &default_vault(), id)
}

pub(crate) fn remove_account(config_root: &Path, id: &str) -> Result<(), String> {
    remove_account_with(config_root, &default_vault(), id)
}

/* ---- `agy acp --login` interactive relay -------------------------------- */

struct ActiveLoginFlow {
    flow_id: String,
    phase: String,
    url: Option<String>,
    error: Option<String>,
    cancelled: Arc<AtomicBool>,
    stdin_tx: Option<std::sync::mpsc::Sender<String>>,
}

static LOGIN_FLOW: OnceLock<Mutex<Option<ActiveLoginFlow>>> = OnceLock::new();

fn login_slot() -> &'static Mutex<Option<ActiveLoginFlow>> {
    LOGIN_FLOW.get_or_init(|| Mutex::new(None))
}

pub(crate) fn login_status() -> AntigravityLoginStatus {
    let guard = login_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match guard.as_ref() {
        Some(flow) => AntigravityLoginStatus {
            phase: flow.phase.clone(),
            flow_id: Some(flow.flow_id.clone()),
            url: flow.url.clone(),
            error: flow.error.clone(),
        },
        None => AntigravityLoginStatus {
            phase: "idle".to_string(),
            flow_id: None,
            url: None,
            error: None,
        },
    }
}

fn observe_login_line(flow_id: &str, line: &str) {
    if let Some(url) = extract_agy_login_url(line) {
        let mut guard = login_slot()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(flow) = guard.as_mut().filter(|f| f.flow_id == flow_id)
            && flow.url.is_none()
        {
            flow.url = Some(url);
            if flow.phase == "starting" {
                flow.phase = "waiting".to_string();
            }
        }
    }
}

pub(crate) fn start_login(
    config_root: PathBuf,
    agy_program: &Path,
    on_saved: impl FnOnce() + Send + 'static,
) -> Result<AntigravityLoginStatus, String> {
    {
        let guard = login_slot()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.as_ref()
            && matches!(
                existing.phase.as_str(),
                "starting" | "waiting" | "verifying"
            )
        {
            return Ok(AntigravityLoginStatus {
                phase: existing.phase.clone(),
                flow_id: Some(existing.flow_id.clone()),
                url: existing.url.clone(),
                error: existing.error.clone(),
            });
        }
    }

    let flow_id = uuid::Uuid::new_v4().to_string();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (stdin_tx, stdin_rx) = std::sync::mpsc::channel::<String>();

    let mut command = crate::proc::quiet_command_on_path(agy_program, shell_path::launch_path());
    command
        .args(["acp", "--login"])
        .env_remove("AGY_ADC_AUTH")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|error| format!("`agy acp --login` 실행에 실패했습니다: {error}"))?;

    {
        let mut guard = login_slot()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(ActiveLoginFlow {
            flow_id: flow_id.clone(),
            phase: "starting".to_string(),
            url: None,
            error: None,
            cancelled: Arc::clone(&cancelled),
            stdin_tx: Some(stdin_tx),
        });
    }

    let child_stdin = child.stdin.take();
    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();
    let flow_id_bg = flow_id.clone();

    let fid_out = flow_id_bg.clone();
    let fid_err = flow_id_bg.clone();

    std::thread::Builder::new()
        .name("agy-login".to_string())
        .spawn(move || {
            let out_thread = child_stdout.map(|pipe| {
                std::thread::spawn(move || {
                    let reader = BufReader::new(pipe);
                    for line in reader.lines().map_while(Result::ok) {
                        observe_login_line(&fid_out, &line);
                    }
                })
            });
            let err_thread = child_stderr.map(|pipe| {
                std::thread::spawn(move || {
                    let reader = BufReader::new(pipe);
                    for line in reader.lines().map_while(Result::ok) {
                        observe_login_line(&fid_err, &line);
                    }
                })
            });

            if let Some(mut stdin_pipe) = child_stdin {
                let cancelled_stdin = Arc::clone(&cancelled);
                std::thread::spawn(move || {
                    while !cancelled_stdin.load(Ordering::Relaxed) {
                        match stdin_rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(answer) => {
                                let _ = stdin_pipe.write_all(format!("{answer}\n").as_bytes());
                                let _ = stdin_pipe.flush();
                                break;
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                });
            }

            let deadline = Instant::now() + LOGIN_DEADLINE;
            let mut expired = false;
            let exit_ok = loop {
                if cancelled.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                match child.try_wait() {
                    Ok(Some(status)) => break status.success(),
                    Ok(None) if Instant::now() >= deadline => {
                        expired = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(_) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                }
            };
            if let Some(h) = out_thread {
                let _ = h.join();
            }
            if let Some(h) = err_thread {
                let _ = h.join();
            }

            let final_save = if exit_ok && !cancelled.load(Ordering::Relaxed) {
                let now_ms = crate::usage_runtime::epoch_ms_now();
                Some(save_current(&config_root, now_ms))
            } else {
                None
            };
            let saved = matches!(&final_save, Some(Ok(_)));

            let mut guard = login_slot()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(flow) = guard.as_mut().filter(|f| f.flow_id == flow_id_bg) {
                if cancelled.load(Ordering::Relaxed) {
                    flow.phase = "cancelled".to_string();
                } else if expired {
                    flow.phase = "expired".to_string();
                    flow.error = Some("Google 로그인 제한 시간(5분)이 지났습니다.".to_string());
                } else if let Some(Ok(_)) = final_save {
                    flow.phase = "signed_in".to_string();
                } else if let Some(Err(err)) = final_save {
                    flow.phase = "failed".to_string();
                    flow.error = Some(err);
                } else {
                    flow.phase = "failed".to_string();
                    flow.error = Some("agy 로그인이 완료되지 않았습니다.".to_string());
                }
                flow.stdin_tx = None;
            }
            drop(guard);
            if saved {
                on_saved();
            }
        })
        .map_err(|error| error.to_string())?;

    Ok(login_status())
}

pub(crate) fn complete_login(
    flow_id: &str,
    pasted: &str,
) -> Result<AntigravityLoginStatus, String> {
    let answer = extract_agy_login_answer(pasted).ok_or_else(|| {
        "Google 로그인 후 받은 인증 코드 또는 리다이렉트 URL을 붙여넣으세요.".to_string()
    })?;
    let mut guard = login_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let flow = guard
        .as_mut()
        .filter(|f| f.flow_id == flow_id)
        .ok_or_else(|| "진행 중인 Antigravity 로그인을 찾지 못했습니다.".to_string())?;
    let tx = flow
        .stdin_tx
        .take()
        .ok_or_else(|| "이미 인증 코드를 전달했습니다. 완료될 때까지 기다려 주세요.".to_string())?;
    tx.send(answer)
        .map_err(|_| "agy 로그인 프로세스가 이미 종료되었습니다.".to_string())?;
    flow.phase = "verifying".to_string();
    Ok(AntigravityLoginStatus {
        phase: flow.phase.clone(),
        flow_id: Some(flow.flow_id.clone()),
        url: flow.url.clone(),
        error: flow.error.clone(),
    })
}

pub(crate) fn cancel_login() -> AntigravityLoginStatus {
    let mut guard = login_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(flow) = guard.as_mut() {
        flow.cancelled.store(true, Ordering::Relaxed);
        flow.phase = "cancelled".to_string();
        flow.stdin_tx = None;
    }
    match guard.as_ref() {
        Some(flow) => AntigravityLoginStatus {
            phase: flow.phase.clone(),
            flow_id: Some(flow.flow_id.clone()),
            url: flow.url.clone(),
            error: flow.error.clone(),
        },
        None => AntigravityLoginStatus {
            phase: "idle".to_string(),
            flow_id: None,
            url: None,
            error: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential_store::{MemorySecretStore, SecretStore};

    fn vault_with_store(store: Arc<dyn SecretStore>) -> VerifiedSecretStore {
        VerifiedSecretStore::with_store(store)
    }

    struct FakeNativeSlot {
        state: Mutex<(
            AgyCredentialPresence,
            Option<String>,
            Option<KeychainRevision>,
        )>,
        /// A write leaves the entry unsettled until it has been read once (macOS `mdat` is 1 s).
        lagging: bool,
        attributes: Attributes,
    }

    /// What the store answers when asked for its keychain item's attributes.
    #[derive(Clone, Copy)]
    enum Attributes {
        /// A macOS keychain item: every write changes them.
        Item,
        /// No keychain item — Windows' and Linux's stores, macOS's token file:
        /// nothing marks a login that changed.
        None,
        /// A keychain item whose attributes cannot be read.
        Unreadable,
    }

    impl FakeNativeSlot {
        fn lagging(secret: Option<&str>) -> Self {
            Self {
                lagging: true,
                ..Self::new(secret)
            }
        }

        fn with_attributes(attributes: Attributes, secret: Option<&str>) -> Self {
            Self {
                attributes,
                ..Self::new(secret)
            }
        }

        fn new(secret: Option<&str>) -> Self {
            Self {
                lagging: false,
                attributes: Attributes::Item,
                state: Mutex::new((
                    if secret.is_some() {
                        AgyCredentialPresence::Present
                    } else {
                        AgyCredentialPresence::Absent
                    },
                    secret.map(str::to_string),
                    secret.map(|s| KeychainRevision {
                        fingerprint: format!("fp-{}", s.len()),
                        created_at: Some("20261204000000Z".to_string()),
                        keychain_path: None,
                        stable_from_ms: 0,
                        settled: true,
                    }),
                )),
            }
        }
    }

    impl NativeSlot for FakeNativeSlot {
        fn presence(&self) -> AgyCredentialPresence {
            self.state.lock().unwrap().0
        }

        fn revision(&self) -> Result<Option<KeychainRevision>, String> {
            match self.attributes {
                Attributes::Item => {}
                Attributes::None => return Ok(None),
                Attributes::Unreadable => return Err("the keychain did not answer".to_string()),
            }
            let mut guard = self.state.lock().unwrap();
            let seen = guard.2.clone();
            if let Some(rev) = guard.2.as_mut() {
                rev.settled = true;
            }
            Ok(seen)
        }

        fn read_secret(&self) -> Result<Option<Zeroizing<String>>, String> {
            Ok(self
                .state
                .lock()
                .unwrap()
                .1
                .as_ref()
                .map(|s| Zeroizing::new(s.clone())))
        }

        fn write_secret(&self, contents: &str) -> Result<(), String> {
            let mut guard = self.state.lock().unwrap();
            guard.0 = AgyCredentialPresence::Present;
            guard.1 = Some(contents.to_string());
            guard.2 = Some(KeychainRevision {
                fingerprint: format!("fp-{}", contents.len()),
                created_at: Some("20261204000000Z".to_string()),
                keychain_path: None,
                stable_from_ms: 0,
                settled: !self.lagging,
            });
            Ok(())
        }
    }

    /// A Google that renews no token — as a build without the client, which
    /// sends nothing.
    fn no_renewal(_: &str, _: i64) -> Result<String, google_login::Unrenewed> {
        Err(google_login::Unrenewed::NoClient)
    }

    fn credential_json(access: &str, refresh: &str) -> String {
        serde_json::json!({
            "auth_method": "oauth-personal",
            "token": {
                "access_token": access,
                "refresh_token": refresh,
                "expiry": "2026-12-04T02:00:00Z"
            }
        })
        .to_string()
    }

    #[test]
    fn save_swap_and_remove_multi_profile_accounts_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(MemorySecretStore::default());
        let vault = vault_with_store(mem);
        let slot = FakeNativeSlot::new(Some(&credential_json("tok-a", "ref-a")));

        let lookup_a = |_: &str, _: i64| Ok((Some("sub-a".into()), Some("a@example.com".into())));
        let a = save_current_with(dir.path(), &slot, &vault, 1000, &lookup_a, &no_renewal).unwrap();
        assert_eq!(a.email.as_deref(), Some("a@example.com"));

        // Switch native slot to a second login B and save it too.
        slot.write_secret(&credential_json("tok-bbbb", "ref-b"))
            .unwrap();
        let lookup_b = |_: &str, _: i64| Ok((Some("sub-b".into()), Some("b@example.com".into())));
        let b = save_current_with(dir.path(), &slot, &vault, 2000, &lookup_b, &no_renewal).unwrap();
        assert_ne!(a.id, b.id);

        // Select A back -> native slot receives A's payload.
        select_account_with(dir.path(), &slot, &vault, &a.id).unwrap();
        assert!(slot.read_secret().unwrap().unwrap().contains("tok-a"));

        let report = build_report_with(dir.path(), &slot, true, false, "ask");
        assert_eq!(report.accounts.len(), 2);
        assert_eq!(report.active.as_deref(), Some(a.id.as_str()));
        assert!(report.current.saved);
        assert_eq!(report.current.email.as_deref(), Some("a@example.com"));

        // Remove B -> only A remains.
        remove_account_with(dir.path(), &vault, &b.id).unwrap();
        assert_eq!(read_store(dir.path()).accounts.len(), 1);
    }

    #[test]
    fn card_reads_the_account_just_switched_to_as_saved_even_if_the_keychain_entry_is_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault_with_store(Arc::new(MemorySecretStore::default()));
        let slot = FakeNativeSlot::lagging(Some(&credential_json("tok-a", "ref-a")));
        let lookup = |_: &str, _: i64| Ok((Some("sub-a".into()), Some("a@example.com".into())));
        let a = save_current_with(dir.path(), &slot, &vault, 1000, &lookup, &no_renewal).unwrap();

        select_account_with(dir.path(), &slot, &vault, &a.id).unwrap();

        let report = build_report_with(dir.path(), &slot, true, false, "ask");
        assert!(report.current.saved, "{:?}", report.current);
        assert!(!report.current.unread);
    }

    #[test]
    fn saving_same_subject_updates_existing_profile_instead_of_duplicating() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(MemorySecretStore::default());
        let vault = vault_with_store(mem);
        let slot = FakeNativeSlot::new(Some(&credential_json("tok-1", "ref-1")));
        let lookup =
            |_: &str, _: i64| Ok((Some("sub-same".into()), Some("same@example.com".into())));

        let first =
            save_current_with(dir.path(), &slot, &vault, 1000, &lookup, &no_renewal).unwrap();
        slot.write_secret(&credential_json("tok-2", "ref-2"))
            .unwrap();
        let second =
            save_current_with(dir.path(), &slot, &vault, 2000, &lookup, &no_renewal).unwrap();

        assert_eq!(first.id, second.id);
        assert_eq!(read_store(dir.path()).accounts.len(), 1);
    }

    #[test]
    fn token_file_round_trip_writes_private_file_and_validates_payload() {
        let dir = tempfile::tempdir().unwrap();
        let path = token_file_path_from_home(dir.path());
        assert_eq!(read_token_file(&path).unwrap(), None);

        let payload = credential_json("tok-file", "ref-file");
        write_token_file(&path, &payload).unwrap();
        assert_eq!(
            read_token_file(&path)
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(payload.as_str())
        );
    }

    /// A bot bound to an account runs only as the account `agy` is signed in
    /// as — the login Settings calls current — and not merely the one the
    /// window last selected: someone may have signed `agy` into another
    /// account outside ZeroCode (review 1.1.200, round 2, item 1).
    #[test]
    fn a_bound_turn_runs_only_as_the_account_agy_is_signed_in_as() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault_with_store(Arc::new(MemorySecretStore::default()));
        let slot = FakeNativeSlot::new(Some(&credential_json("tok-a", "ref-a")));
        let lookup_a = |_: &str, _: i64| Ok((Some("sub-a".into()), Some("a@example.com".into())));
        let a = save_current_with(dir.path(), &slot, &vault, 1000, &lookup_a, &no_renewal).unwrap();
        slot.write_secret(&credential_json("tok-bbbb", "ref-b"))
            .unwrap();
        let lookup_b = |_: &str, _: i64| Ok((Some("sub-b".into()), Some("b@example.com".into())));
        let b = save_current_with(dir.path(), &slot, &vault, 2000, &lookup_b, &no_renewal).unwrap();
        select_account_with(dir.path(), &slot, &vault, &a.id).unwrap();
        require_signed_in_as_with(dir.path(), &slot, &a.id, 2500, &lookup_a, &no_renewal)
            .expect("A is selected and agy is signed in as A");

        // `agy` signed in as B outside ZeroCode; A stays selected.
        slot.write_secret(&credential_json("tok-bbbb", "ref-b"))
            .unwrap();
        // The keychain item changed since ZeroCode last read it: whose it is
        // cannot be told without a keychain prompt, so the turn waits.
        assert!(
            require_signed_in_as_with(dir.path(), &slot, &a.id, 2800, &lookup_b, &no_renewal)
                .is_err(),
            "a turn bound to A ran on a login nobody has read since it changed"
        );
        // Read in Settings, the login is B's.
        read_current_with(dir.path(), &slot, 3000, &lookup_b, &no_renewal).unwrap();
        assert_eq!(
            active_account(&read_store(dir.path())).map(|account| account.id.clone()),
            Some(a.id.clone()),
            "reading the current login changed the selection"
        );
        let refused =
            require_signed_in_as_with(dir.path(), &slot, &a.id, 3500, &lookup_b, &no_renewal)
                .expect_err("a turn bound to A ran while agy is signed in as B");
        assert!(
            refused.contains(&b.id),
            "the refusal does not say whose login agy holds: {refused}"
        );

        // Signed out of agy altogether.
        let signed_out = FakeNativeSlot::new(None);
        assert!(
            require_signed_in_as_with(dir.path(), &signed_out, &a.id, 4000, &lookup_a, &no_renewal)
                .is_err(),
            "a turn bound to A ran while agy is signed out"
        );
    }

    /// A turn reads who `agy` is signed in as when it starts, the way Settings
    /// reads it, and never takes the login read last for it: Windows' and
    /// Linux's stores, and macOS's token file, mark no change, and a keychain
    /// whose attributes cannot be read tells nobody (review 1.1.200, round 3,
    /// item 1).
    #[test]
    fn a_bound_turn_reads_the_login_agy_holds_now_on_every_store() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault_with_store(Arc::new(MemorySecretStore::default()));
        let slot = FakeNativeSlot::with_attributes(
            Attributes::None,
            Some(&credential_json("tok-a", "ref-a")),
        );
        let lookup = |access: &str, _: i64| -> Result<(Option<String>, Option<String>), String> {
            Ok(if access == "tok-a" {
                (Some("sub-a".into()), Some("a@example.com".into()))
            } else {
                (Some("sub-b".into()), Some("b@example.com".into()))
            })
        };
        let a = save_current_with(dir.path(), &slot, &vault, 1000, &lookup, &no_renewal).unwrap();
        slot.write_secret(&credential_json("tok-bbbb", "ref-b"))
            .unwrap();
        let b = save_current_with(dir.path(), &slot, &vault, 2000, &lookup, &no_renewal).unwrap();
        select_account_with(dir.path(), &slot, &vault, &a.id).unwrap();
        require_signed_in_as_with(dir.path(), &slot, &a.id, 3000, &lookup, &no_renewal)
            .expect("A is selected and agy is signed in as A");

        // `agy` signed in as B outside ZeroCode, and nobody read it in Settings.
        slot.write_secret(&credential_json("tok-bbbb", "ref-b"))
            .unwrap();
        let refused = require_signed_in_as_with(
            dir.path(),
            &slot,
            &a.id,
            4000,
            &lookup,
            &no_renewal,
        )
        .expect_err(
            "a turn bound to A ran as B: the login read last stood in for the one agy holds",
        );
        assert!(
            refused.contains(&b.id),
            "the refusal does not say whose login agy holds: {refused}"
        );

        // Signed back in as A, the turn runs again: read, not remembered.
        slot.write_secret(&credential_json("tok-a", "ref-a"))
            .unwrap();
        require_signed_in_as_with(dir.path(), &slot, &a.id, 5000, &lookup, &no_renewal)
            .expect("agy is signed in as A again");

        // A keychain whose attributes cannot be read tells nobody.
        let unreadable = FakeNativeSlot::with_attributes(
            Attributes::Unreadable,
            Some(&credential_json("tok-a", "ref-a")),
        );
        assert!(
            require_signed_in_as_with(dir.path(), &unreadable, &a.id, 6000, &lookup, &no_renewal)
                .is_err(),
            "a turn bound to A ran on a keychain nobody could read, as the login read last"
        );
    }

    /// An access token lasts an hour, and a login that carries no ID token
    /// says who it is only to Google, which refuses a spent token. A turn
    /// bound to A whose access token is spent asks with a fresh one, renewed
    /// from its refresh token on the road the Google login card renews by:
    /// A runs, B does not, and a login nobody can renew is still nobody
    /// known (review 1.1.200, round 4, item 2).
    #[test]
    fn a_bound_turn_renews_a_spent_access_token_before_it_asks_who() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault_with_store(Arc::new(MemorySecretStore::default()));
        let slot = FakeNativeSlot::with_attributes(
            Attributes::None,
            Some(&credential_json("tok-a", "ref-a")),
        );
        let spent_from = parse_native_credential(&credential_json("tok-a", "ref-a"))
            .unwrap()
            .expires_at_ms
            .expect("the token's expiry");
        // Google: a stored access token answers until it is spent, a refresh
        // token is swapped for a fresh access token, and a fresh one answers.
        type Who = Result<(Option<String>, Option<String>), String>;
        let userinfo = move |access: &str, now_ms: i64| -> Who {
            if access.starts_with("tok-") && now_ms >= spent_from {
                return Err("HTTP 401".to_string());
            }
            match access {
                "tok-a" | "fresh-a" => Ok((Some("sub-a".into()), Some("a@example.com".into()))),
                "tok-bbbb" | "fresh-b" => Ok((Some("sub-b".into()), Some("b@example.com".into()))),
                _ => Err("HTTP 401".to_string()),
            }
        };
        let renew = |refresh: &str, _: i64| match refresh {
            "ref-a" => Ok("fresh-a".to_string()),
            "ref-b" => Ok("fresh-b".to_string()),
            _ => Err(google_login::Unrenewed::Failed),
        };
        let a = save_current_with(dir.path(), &slot, &vault, 1000, &userinfo, &renew).unwrap();
        slot.write_secret(&credential_json("tok-bbbb", "ref-b"))
            .unwrap();
        let b = save_current_with(dir.path(), &slot, &vault, 2000, &userinfo, &renew).unwrap();
        select_account_with(dir.path(), &slot, &vault, &a.id).unwrap();

        // An hour on, A's access token is spent; its refresh token is not.
        let later = spent_from + 3_600_000;
        require_signed_in_as_with(dir.path(), &slot, &a.id, later, &userinfo, &renew)
            .expect("a turn bound to A was refused because A's access token was spent");

        // `agy` signed in as B outside ZeroCode, B's access token spent too.
        slot.write_secret(&credential_json("tok-bbbb", "ref-b"))
            .unwrap();
        let refused = require_signed_in_as_with(dir.path(), &slot, &a.id, later, &userinfo, &renew)
            .expect_err("a turn bound to A ran as B");
        assert!(
            refused.contains(&b.id),
            "the refusal does not say whose login agy holds: {refused}"
        );

        // A spent token nobody can renew tells nobody.
        slot.write_secret(&credential_json("tok-a", "ref-a"))
            .unwrap();
        assert!(
            require_signed_in_as_with(dir.path(), &slot, &a.id, later, &userinfo, &no_renewal)
                .is_err(),
            "a turn bound to A ran on a login nobody could tell"
        );
    }
}
