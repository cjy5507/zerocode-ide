//! Keeping a window run for a test or a measurement out of the person's way.
//!
//! A program started from a shell that declared itself an accessory app was
//! still made the front process by LaunchServices as it finished launching —
//! 1.63 s holding the person's keyboard (11-28, an earlier measuring tool).
//! Declared `.prohibited` from the start, it never was. GPUI offers only
//! regular and accessory, and sets one itself as it launches (gpui-pre-macos
//! `platform.rs`: before the run loop for accessory, and again in
//! `did_finish_launching`). So for a test or a measurement, every activation
//! policy the app sets becomes `.prohibited` — GPUI's own calls included,
//! the first one before the run loop starts. Such an app cannot be activated
//! and never takes the keyboard. The window the shell opens for the person is
//! not touched: only `out_of_the_way` does this.

#[cfg(target_os = "macos")]
use std::sync::OnceLock;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Application};
#[cfg(target_os = "macos")]
use objc2::runtime::Imp;

/// `NSApplicationActivationPolicyProhibited`.
pub const PROHIBITED: isize = 2;

#[cfg(target_os = "macos")]
static ORIGINAL: OnceLock<Imp> = OnceLock::new();
#[cfg(target_os = "macos")]
static SET_REFUSED: AtomicBool = AtomicBool::new(false);

/// Checks whether the AppKit activation-policy hook could be resolved.
pub fn check_hook_lookup(method_found: bool) -> Result<(), String> {
    if method_found {
        Ok(())
    } else {
        Err("NSApplication setActivationPolicy: method was not found".into())
    }
}

/// Checks whether the app is actively held at `.prohibited` without AppKit refusal.
pub fn check_prohibited_state(
    hook_installed: bool,
    set_refused: bool,
    current_policy: Option<isize>,
) -> Result<(), String> {
    if !hook_installed {
        return Err("activation policy hook was not installed".into());
    }
    if set_refused {
        return Err("AppKit refused setActivationPolicy:(.prohibited)".into());
    }
    match current_policy {
        Some(PROHIBITED) => Ok(()),
        Some(other) => Err(format!(
            "expected activation policy {PROHIBITED} (.prohibited), got {other}"
        )),
        None => Err("NSApplication activation policy could not be read".into()),
    }
}

/// Checks a LaunchServices `SETFRONT` log against the PIDs observed during a run.
/// Fails when zero processes were observed or when any observed PID appears on a
/// `SETFRONT` line.
pub fn verify_no_front_switch(observed_pids: &[u32], setfront_log: &str) -> Result<(), String> {
    if observed_pids.is_empty() {
        return Err("front-process check observed 0 window processes".into());
    }
    for line in setfront_log.lines() {
        if !line.contains("SETFRONT") {
            continue;
        }
        for &pid in observed_pids {
            if contains_pid_token(line, pid) {
                return Err(format!("pid {pid} was made the front process"));
            }
        }
    }
    Ok(())
}

/// The run's check: the window pids come from the `terminal-window pid N` lines
/// the test and capture runs print; they are held against the `SETFRONT` log.
pub fn verify_front_logs(run_logs: &str, setfront_log: &str) -> Result<(), String> {
    let pids: Vec<u32> = run_logs
        .lines()
        .filter_map(|line| {
            let rest = line.split("terminal-window pid ").nth(1)?;
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect();
    verify_no_front_switch(&pids, setfront_log)
}

fn contains_pid_token(line: &str, pid: u32) -> bool {
    let needle = pid.to_string();
    let bytes = line.as_bytes();
    let mut offset = 0;
    while let Some(pos) = line[offset..].find(&needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
        if left_ok && right_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

/// An app whose activation policy is `.prohibited` from its first setting.
/// Its windows still open; asked to be shown, they are shown.
pub fn out_of_the_way() -> Result<Application, String> {
    hold_prohibited()?;
    Ok(windowing(gpui_platform::application()))
}

/// On macOS the headless request sets nothing but the policy, and it sets it
/// before the run loop starts — which is when it is made `.prohibited`.
#[cfg(target_os = "macos")]
fn windowing(app: Application) -> Application {
    app.with_windowing(gpui::WindowingRequest::Headless)
}

/// Elsewhere headless means no windows at all (on Windows no DirectX, and
/// opening a window fails): the app stays windowed, its windows never shown.
#[cfg(not(target_os = "macos"))]
fn windowing(app: Application) -> Application {
    app
}

/// The app's activation policy as AppKit holds it now
/// (`NSApplicationActivationPolicy`: 0 regular, 1 accessory, 2 prohibited).
/// Takes `&App` to enforce that callers are on GPUI's main thread.
#[cfg(target_os = "macos")]
pub fn current(_cx: &App) -> Option<isize> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: reads the shared application's policy on GPUI's main thread.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return None;
        }
        let policy: isize = msg_send![app, activationPolicy];
        Some(policy)
    }
}

#[cfg(not(target_os = "macos"))]
pub fn current(_cx: &App) -> Option<isize> {
    None
}

/// Confirms on GPUI's main thread that `.prohibited` took effect without AppKit
/// refusing `setActivationPolicy:`.
#[cfg(target_os = "macos")]
pub fn verify_prohibited(cx: &App) -> Result<(), String> {
    check_prohibited_state(
        ORIGINAL.get().is_some(),
        SET_REFUSED.load(Ordering::Acquire),
        current(cx),
    )
}

#[cfg(not(target_os = "macos"))]
pub fn verify_prohibited(_cx: &App) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn hold_prohibited() -> Result<(), String> {
    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::sel;

    type SetPolicy = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, isize) -> Bool;

    unsafe extern "C-unwind" fn always_prohibited(
        this: *mut AnyObject,
        sel: Sel,
        _: isize,
    ) -> Bool {
        let Some(original) = ORIGINAL.get() else {
            SET_REFUSED.store(true, Ordering::Release);
            return Bool::NO;
        };
        // SAFETY: the implementation this replaced, called with its own
        // signature (`-[NSApplication setActivationPolicy:]`).
        let ok = unsafe {
            let original = std::mem::transmute::<Imp, SetPolicy>(*original);
            original(this, sel, PROHIBITED)
        };
        if !ok.as_bool() {
            SET_REFUSED.store(true, Ordering::Release);
        }
        ok
    }

    if ORIGINAL.get().is_some() {
        return Ok(());
    }
    let method = AnyClass::get(c"NSApplication")
        .and_then(|class| class.instance_method(sel!(setActivationPolicy:)));
    check_hook_lookup(method.is_some())?;
    let method = method.expect("checked above");
    if ORIGINAL.set(method.implementation()).is_err() {
        return Ok(());
    }
    // SAFETY: the replacement takes and returns what the method does; the
    // original is kept above before it is replaced, and the app is not
    // running yet, so nothing calls the method meanwhile.
    unsafe {
        method.set_implementation(std::mem::transmute::<SetPolicy, Imp>(always_prohibited));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn hold_prohibited() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_activation_policy_method_is_an_error() {
        assert!(check_hook_lookup(true).is_ok());
        assert!(
            check_hook_lookup(false).is_err(),
            "missing setActivationPolicy: must fail rather than return silently"
        );
    }

    #[test]
    fn refused_or_non_prohibited_activation_policy_is_an_error() {
        assert!(check_prohibited_state(true, false, Some(PROHIBITED)).is_ok());
        assert!(check_prohibited_state(false, false, Some(PROHIBITED)).is_err());
        assert!(check_prohibited_state(true, true, Some(PROHIBITED)).is_err());
        assert!(check_prohibited_state(true, false, Some(0)).is_err());
        assert!(check_prohibited_state(true, false, Some(1)).is_err());
        assert!(check_prohibited_state(true, false, None).is_err());
    }

    #[test]
    fn front_log_check_reads_pids_from_run_logs_and_fails_on_none() {
        assert!(verify_front_logs("no pid line here\n", "").is_err());
        assert!(verify_front_logs("terminal-window pid 42\n", "").is_ok());
        assert!(verify_front_logs("terminal-window pid 42\n", "x SETFRONT pid=42 y\n").is_err());
        assert!(verify_front_logs("terminal-window pid 42\n", "x SETFRONT pid=420 y\n").is_ok());
    }

    #[test]
    fn front_process_check_rejects_zero_observed_pids_and_catches_setfront_hit() {
        assert!(
            verify_no_front_switch(&[], "").is_err(),
            "observing zero window processes must not pass the front-process check"
        );
        assert!(verify_no_front_switch(&[42], "SETFRONT pid=42\n").is_err());
        assert!(verify_no_front_switch(&[42], "SETFRONT pid=420\n").is_ok());
    }
}
