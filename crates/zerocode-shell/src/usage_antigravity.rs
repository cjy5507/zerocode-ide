//! Antigravity (`agy`) plan usage read through the `agy` CLI itself.
//!
//! ZeroCode does not call Google's private Code Assist quota endpoints or reuse
//! `zo`'s Google OAuth login here. Instead, when the user opts in
//! (`antigravity_usage_enabled`), this reader runs the installed `agy` CLI
//! (`agy usage --json` on >= 1.5.22, or `agy -p /usage --output-format json` on
//! 1.1.11 .. 1.5.21) after verifying non-interactively that `agy` holds a
//! credential on this host.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use zerocode_core::antigravity_account::{
    MIN_USAGE_VERSION, USAGE_SUBCOMMAND_VERSION, parse_agy_usage_stdout, parse_cli_version,
    read_agy_error_envelope, stderr_shows_interactive_sign_in, stdout_shows_model_turn,
    version_at_least,
};
use zerocode_core::usage_limit::FailureKind;

use crate::antigravity_accounts::{self, AgyCredentialPresence};
use crate::usage::{NamedWindow, ProviderUsage, UsageWindow};
use crate::{person_home, shell_path};

const AGY_BINARY: &str = "agy";
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
const USAGE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_OUTPUT_BYTES: usize = 512 * 1024;
const SIGN_IN_HOLD_MS: i64 = 365 * 86_400_000;
const PROBE_AUTO_UPDATE_ENV: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// Latched per process when an `agy` build turns `/usage` into a billed model turn.
static UNSUPPORTED_RUNTIME: AtomicBool = AtomicBool::new(false);

type CachedBinaryVersion = (String, u64, u128, String);
static VERSION_CACHE: Mutex<Option<CachedBinaryVersion>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub(crate) struct AgyExecResult {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) timed_out: bool,
}

pub(crate) trait AgyUsageWire {
    fn presence(&self) -> AgyCredentialPresence;
    fn resolve_binary(&self) -> Option<PathBuf>;
    fn probe_version(&self, binary: &Path) -> Result<Option<String>, String>;
    fn run_usage(&self, binary: &Path, args: &[&str]) -> Result<AgyExecResult, String>;
}

struct LiveAgyWire;

fn augmented_path_string() -> Option<String> {
    let _ = shell_path::hydrate(false);
    let mut entries: Vec<PathBuf> = shell_path::launch_path()
        .map(|os| std::env::split_paths(&os).collect())
        .unwrap_or_default();
    if let Some(home) = person_home::person_home() {
        let local_bin = home.join(".local").join("bin");
        if !entries.contains(&local_bin) {
            entries.push(local_bin);
        }
    }
    std::env::join_paths(entries)
        .ok()
        .and_then(|joined| joined.into_string().ok())
}

fn resolve_agy_on_path() -> Option<PathBuf> {
    let path_str = augmented_path_string()?;
    #[cfg(windows)]
    let candidates = ["agy.exe", "agy.cmd", "agy"];
    #[cfg(not(windows))]
    let candidates = ["agy"];

    for dir in std::env::split_paths(&path_str) {
        for name in candidates {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn binary_fingerprint(binary: &Path) -> Option<(String, u64, u128)> {
    let meta = std::fs::metadata(binary).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some((binary.to_string_lossy().into_owned(), meta.len(), modified))
}

fn read_bounded<R: std::io::Read>(mut reader: R) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk) {
        if n == 0 {
            break;
        }
        let room = MAX_OUTPUT_BYTES.saturating_sub(buf.len());
        if room == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n.min(room)]);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn exec_agy(binary: &Path, args: &[&str], timeout: Duration) -> Result<AgyExecResult, String> {
    use std::process::Stdio;

    let path_env = augmented_path_string();
    let mut cmd = crate::proc::quiet_command_on_path(binary, path_env.as_deref());
    cmd.args(args)
        .env(PROBE_AUTO_UPDATE_ENV.0, PROBE_AUTO_UPDATE_ENV.1)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(home) = person_home::person_home() {
        cmd.current_dir(home);
    }

    let mut child = cmd.spawn().map_err(|error| error.to_string())?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || stdout_pipe.map(read_bounded).unwrap_or_default());
    let err_handle = std::thread::spawn(move || stderr_pipe.map(read_bounded).unwrap_or_default());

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
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
    };
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(AgyExecResult {
        code: status.and_then(|s| s.code()),
        stdout,
        stderr,
        timed_out,
    })
}

impl AgyUsageWire for LiveAgyWire {
    fn presence(&self) -> AgyCredentialPresence {
        antigravity_accounts::credential_presence()
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        resolve_agy_on_path()
            .or_else(|| crate::usage_runtime::agent_program(AGY_BINARY).map(PathBuf::from))
    }

    fn probe_version(&self, binary: &Path) -> Result<Option<String>, String> {
        let fp = binary_fingerprint(binary);
        if let Some((ref path, len, modified)) = fp
            && let Ok(guard) = VERSION_CACHE.lock()
            && let Some((c_path, c_len, c_mod, version)) = guard.as_ref()
            && *c_path == *path
            && *c_len == len
            && *c_mod == modified
        {
            return Ok(Some(version.clone()));
        }
        let res = exec_agy(binary, &["--version"], VERSION_TIMEOUT)?;
        if res.timed_out || res.code != Some(0) {
            return Ok(None);
        }
        let combined = if res.stdout.trim().is_empty() {
            &res.stderr
        } else {
            &res.stdout
        };
        let parsed = parse_cli_version(combined);
        if let (Some(version), Some((path, len, modified))) = (&parsed, fp)
            && let Ok(mut guard) = VERSION_CACHE.lock()
        {
            *guard = Some((path, len, modified, version.clone()));
        }
        Ok(parsed)
    }

    fn run_usage(&self, binary: &Path, args: &[&str]) -> Result<AgyExecResult, String> {
        exec_agy(binary, args, USAGE_TIMEOUT)
    }
}

fn answer(
    status: &str,
    error: Option<String>,
    failure_kind: Option<FailureKind>,
    retry_at_ms: Option<i64>,
    now: i64,
) -> ProviderUsage {
    ProviderUsage {
        provider: "antigravity".to_string(),
        session: None,
        weekly: None,
        fable_weekly: None,
        monthly: None,
        buckets: None,
        updated_at: now,
        error,
        status: status.to_string(),
        failure_kind,
        retry_at_ms,
        plan_type: None,
        reset_credits: None,
        account: None,
    }
}

fn to_usage_window(bucket: &zerocode_core::antigravity_account::ParsedAgyBucket) -> UsageWindow {
    UsageWindow {
        used_percent: bucket.used_percent,
        window_minutes: bucket.window_minutes,
        resets_at: bucket.resets_at,
        reset_description: None,
    }
}

/// Args chosen by `agy` version: `agy usage --json` on >= 1.5.22, else `agy -p /usage`.
pub(crate) fn usage_command_args(version: &str) -> &'static [&'static str] {
    if version_at_least(version, USAGE_SUBCOMMAND_VERSION) {
        &["usage", "--json"]
    } else {
        &[
            "-p",
            "/usage",
            "--output-format",
            "json",
            "--print-timeout",
            "20s",
        ]
    }
}

pub(crate) fn scan_with(
    wire: &dyn AgyUsageWire,
    unsupported_latch: &AtomicBool,
    now: i64,
) -> ProviderUsage {
    if unsupported_latch.load(Ordering::Relaxed) {
        return answer(
            "unavailable",
            Some(
                "이 버전의 agy는 /usage 명령을 모델 대화로 처리해 사용량 조회를 멈췄습니다."
                    .to_string(),
            ),
            Some(FailureKind::UsageUnavailable),
            None,
            now,
        );
    }

    match wire.presence() {
        AgyCredentialPresence::Present => {}
        AgyCredentialPresence::Absent => {
            return answer(
                "signed_out",
                Some("agy 로그인이 필요합니다 — 설정 > AI 제공자 계정 > Antigravity".to_string()),
                Some(FailureKind::MissingCredentials),
                None,
                now,
            );
        }
        #[cfg(any(test, target_os = "macos"))]
        AgyCredentialPresence::Locked => {
            return answer(
                "error",
                Some(
                    "시스템 키체인이 잠겨 있어 Antigravity 사용량을 읽을 수 없습니다."
                        .to_string(),
                ),
                Some(FailureKind::KeychainUnavailable),
                None,
                now,
            );
        }
        #[cfg(any(test, all(unix, not(target_os = "macos"))))]
        AgyCredentialPresence::KeyringToolMissing => {
            return answer(
                "unavailable",
                Some(
                    "secret-tool이 없어 Antigravity 자격 증명을 확인할 수 없습니다.".to_string(),
                ),
                Some(FailureKind::KeychainUnavailable),
                None,
                now,
            );
        }
    }

    let Some(binary) = wire.resolve_binary() else {
        return answer(
            "unavailable",
            Some("agy CLI를 PATH에서 찾지 못했습니다.".to_string()),
            Some(FailureKind::CliUnavailable),
            None,
            now,
        );
    };

    let version = match wire.probe_version(&binary) {
        Ok(Some(version)) => version,
        Ok(None) => {
            return answer(
                "unavailable",
                Some(format!(
                    "agy 버전을 확인하지 못했습니다 ({MIN_USAGE_VERSION} 이상 필요)."
                )),
                Some(FailureKind::UsageUnavailable),
                None,
                now,
            );
        }
        Err(error) => {
            return answer(
                "error",
                Some(format!("agy 실행에 실패했습니다 ({error})")),
                Some(FailureKind::CliUnavailable),
                None,
                now,
            );
        }
    };

    if !version_at_least(&version, MIN_USAGE_VERSION) {
        return answer(
            "unavailable",
            Some(format!(
                "Antigravity 사용량 조회에는 agy {MIN_USAGE_VERSION} 이상이 필요합니다 (현재 {version})."
            )),
            Some(FailureKind::UsageUnavailable),
            None,
            now,
        );
    }

    let args = usage_command_args(&version);
    let exec = match wire.run_usage(&binary, args) {
        Ok(res) => res,
        Err(error) => {
            return answer(
                "error",
                Some(format!("agy 사용량 조회에 실패했습니다 ({error})")),
                Some(FailureKind::CliUnavailable),
                None,
                now,
            );
        }
    };

    let parsed = parse_agy_usage_stdout(&exec.stdout);
    if parsed.is_none()
        && (exec.timed_out || exec.code != Some(0))
        && stderr_shows_interactive_sign_in(&exec.stderr)
    {
        return answer(
            "signed_out",
            Some("agy 로그인이 필요합니다 — 설정 > AI 제공자 계정 > Antigravity".to_string()),
            Some(FailureKind::MissingCredentials),
            Some(now.saturating_add(SIGN_IN_HOLD_MS)),
            now,
        );
    }

    if parsed.is_none() && stdout_shows_model_turn(&exec.stdout) {
        unsupported_latch.store(true, Ordering::Relaxed);
        return answer(
            "unavailable",
            Some("이 버전의 agy는 /usage 명령을 지원하지 않아 조회를 중단했습니다.".to_string()),
            Some(FailureKind::UsageUnavailable),
            None,
            now,
        );
    }

    if exec.timed_out {
        return answer(
            "error",
            Some("agy CLI 사용량 응답 시간이 초과되었습니다.".to_string()),
            Some(FailureKind::UsageUnavailable),
            None,
            now,
        );
    }

    let Some(reading) = parsed else {
        let message = read_agy_error_envelope(&exec.stdout)
            .map(|msg| format!("agy 오류: {msg}"))
            .unwrap_or_else(|| "agy CLI가 사용량 데이터를 반환하지 않았습니다.".to_string());
        return answer("error", Some(message), Some(FailureKind::Parse), None, now);
    };

    if reading.buckets.is_empty() {
        return answer(
            "unavailable",
            Some("agy 계정에 표시할 사용량 버킷이 없습니다.".to_string()),
            Some(FailureKind::UsageUnavailable),
            None,
            now,
        );
    }

    let buckets = reading
        .buckets
        .iter()
        .map(|bucket| NamedWindow {
            name: bucket.name.clone(),
            window: to_usage_window(bucket),
        })
        .collect();

    ProviderUsage {
        provider: "antigravity".to_string(),
        session: reading.session.as_ref().map(to_usage_window),
        weekly: reading.weekly.as_ref().map(to_usage_window),
        fable_weekly: None,
        monthly: None,
        buckets: Some(buckets),
        updated_at: now,
        error: None,
        status: "ok".to_string(),
        failure_kind: None,
        retry_at_ms: None,
        plan_type: None,
        reset_credits: None,
        account: None,
    }
}

/// Read the currently active `agy` profile's usage quota on the caller's clock.
pub(crate) fn scan(now: i64) -> ProviderUsage {
    scan_with(&LiveAgyWire, &UNSUPPORTED_RUNTIME, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeAgyWire {
        presence: AgyCredentialPresence,
        binary: Option<PathBuf>,
        version: Option<String>,
        result: AgyExecResult,
        seen_args: RefCell<Vec<Vec<String>>>,
    }

    impl AgyUsageWire for FakeAgyWire {
        fn presence(&self) -> AgyCredentialPresence {
            self.presence
        }

        fn resolve_binary(&self) -> Option<PathBuf> {
            self.binary.clone()
        }

        fn probe_version(&self, _binary: &Path) -> Result<Option<String>, String> {
            Ok(self.version.clone())
        }

        fn run_usage(&self, _binary: &Path, args: &[&str]) -> Result<AgyExecResult, String> {
            self.seen_args
                .borrow_mut()
                .push(args.iter().map(|s| (*s).to_string()).collect());
            Ok(self.result.clone())
        }
    }

    fn ok_stdout() -> String {
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini","buckets":[{"id":"g-5h","name":"5h","window":"5h","remaining_fraction":0.6,"reset_time":"2026-12-04T05:00:00Z"},{"id":"g-w","name":"Weekly","window":"weekly","remaining_fraction":0.25,"reset_time":"2026-12-10T00:00:00Z"}]}]}}}"#.to_string()
    }

    #[test]
    fn uses_usage_subcommand_on_new_agy_and_print_mode_on_older_agy() {
        let latch = AtomicBool::new(false);
        let new_wire = FakeAgyWire {
            presence: AgyCredentialPresence::Present,
            binary: Some(PathBuf::from("/usr/local/bin/agy")),
            version: Some("1.5.23".to_string()),
            result: AgyExecResult {
                code: Some(0),
                stdout: ok_stdout(),
                stderr: String::new(),
                timed_out: false,
            },
            seen_args: RefCell::new(Vec::new()),
        };
        let usage = scan_with(&new_wire, &latch, 1_700_000_000_000);
        assert_eq!(usage.status, "ok");
        assert_eq!(usage.session.unwrap().used_percent, 40);
        assert_eq!(usage.weekly.unwrap().used_percent, 75);
        assert_eq!(new_wire.seen_args.borrow()[0], vec!["usage", "--json"]);

        let old_wire = FakeAgyWire {
            presence: AgyCredentialPresence::Present,
            binary: Some(PathBuf::from("/usr/local/bin/agy")),
            version: Some("1.2.11".to_string()),
            result: AgyExecResult {
                code: Some(0),
                stdout: ok_stdout(),
                stderr: String::new(),
                timed_out: false,
            },
            seen_args: RefCell::new(Vec::new()),
        };
        let old_usage = scan_with(&old_wire, &latch, 1_700_000_000_000);
        assert_eq!(old_usage.status, "ok");
        assert_eq!(
            old_wire.seen_args.borrow()[0],
            vec![
                "-p",
                "/usage",
                "--output-format",
                "json",
                "--print-timeout",
                "20s"
            ]
        );
    }

    #[test]
    fn absent_or_locked_credentials_never_spawn_agy() {
        let latch = AtomicBool::new(false);
        let absent = FakeAgyWire {
            presence: AgyCredentialPresence::Absent,
            binary: Some(PathBuf::from("/usr/local/bin/agy")),
            version: Some("1.5.23".to_string()),
            result: AgyExecResult {
                code: Some(0),
                stdout: ok_stdout(),
                stderr: String::new(),
                timed_out: false,
            },
            seen_args: RefCell::new(Vec::new()),
        };
        let res = scan_with(&absent, &latch, 100);
        assert_eq!(res.status, "signed_out");
        assert!(absent.seen_args.borrow().is_empty());

        let locked = FakeAgyWire {
            presence: AgyCredentialPresence::Locked,
            ..absent
        };
        let res_locked = scan_with(&locked, &AtomicBool::new(false), 100);
        assert_eq!(res_locked.status, "error");
        assert_eq!(
            res_locked.failure_kind,
            Some(FailureKind::KeychainUnavailable)
        );

        let missing_keyring = FakeAgyWire {
            presence: AgyCredentialPresence::KeyringToolMissing,
            ..locked
        };
        let res_missing = scan_with(&missing_keyring, &AtomicBool::new(false), 100);
        assert_eq!(res_missing.status, "unavailable");
        assert!(missing_keyring.seen_args.borrow().is_empty());
    }

    #[test]
    fn interactive_sign_in_and_model_turn_latches_prevent_loops() {
        let latch = AtomicBool::new(false);
        let sign_in_wire = FakeAgyWire {
            presence: AgyCredentialPresence::Present,
            binary: Some(PathBuf::from("/usr/local/bin/agy")),
            version: Some("1.5.23".to_string()),
            result: AgyExecResult {
                code: Some(1),
                stdout: String::new(),
                stderr: "Please visit https://accounts.google.com/o/oauth2/v2/auth".to_string(),
                timed_out: false,
            },
            seen_args: RefCell::new(Vec::new()),
        };
        let hold = scan_with(&sign_in_wire, &latch, 1_000);
        assert_eq!(hold.status, "signed_out");
        assert!(hold.retry_at_ms.unwrap() > 1_000);

        let billed_wire = FakeAgyWire {
            presence: AgyCredentialPresence::Present,
            binary: Some(PathBuf::from("/usr/local/bin/agy")),
            version: Some("1.2.11".to_string()),
            result: AgyExecResult {
                code: Some(0),
                stdout: r#"{"conversation_id":"conv-1","num_turns":1}"#.to_string(),
                stderr: String::new(),
                timed_out: false,
            },
            seen_args: RefCell::new(Vec::new()),
        };
        let first = scan_with(&billed_wire, &latch, 1_000);
        assert_eq!(first.status, "unavailable");
        assert!(latch.load(Ordering::Relaxed));

        let second = scan_with(&billed_wire, &latch, 2_000);
        assert_eq!(second.status, "unavailable");
        assert_eq!(billed_wire.seen_args.borrow().len(), 1);
    }

    #[test]
    fn rejects_agy_versions_below_min_usage_version() {
        let wire = FakeAgyWire {
            presence: AgyCredentialPresence::Present,
            binary: Some(PathBuf::from("/usr/local/bin/agy")),
            version: Some("1.1.10".to_string()),
            result: AgyExecResult {
                code: Some(0),
                stdout: ok_stdout(),
                stderr: String::new(),
                timed_out: false,
            },
            seen_args: RefCell::new(Vec::new()),
        };
        let res = scan_with(&wire, &AtomicBool::new(false), 1_000);
        assert_eq!(res.status, "unavailable");
        assert!(wire.seen_args.borrow().is_empty());
    }
}
