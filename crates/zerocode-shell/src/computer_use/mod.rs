//! The window-owned Computer Use runtime.
//!
//! One provider session per window, whichever platform stands behind it. The
//! agent shims send typed commands to the window rather than launching
//! anything themselves, so the element indexes one observation handed out
//! are still meaningful to the action that follows: the snapshot cache lives
//! with the session, and the session lives here.
//!
//! What a session IS differs by platform, and only there:
//! - macOS (`macos`): a signed helper app the window launches through
//!   LaunchServices and talks to over an authenticated UNIX socket — the
//!   helper, not the window, is what TCC judges (module comment there).
//! - Windows (`windows`): a dedicated COM thread inside this process — there
//!   is no permission identity to keep separate, and the foreground-window
//!   rights an in-process provider inherits from the window are exactly what
//!   `--restore-window` needs.
//! - Anywhere else (`unsupported`): an honest refusal.
//!
//! Every session speaks [`session::ProviderSession`]; the code in this file
//! is the part that is the same everywhere: hold one, start it lazily, drop
//! it on a transport failure so the next request gets a clean start, keep it
//! on a provider refusal so the snapshots survive.

pub(crate) mod acted;
pub mod arena;
pub(crate) mod browser_route;
mod permissions;
pub mod repeat;
mod screenshot_export;
mod session;
// The Windows session's platform-neutral halves: pointer arithmetic, a
// provider on a thread, a PNG within budget and the window an act's input
// was seen to reach (`took_input`). Compiled into every test build so their
// tests run on the developer's machine, and into the Windows binary that
// uses them.
#[cfg(any(target_os = "windows", test))]
mod clipboard_formats;
pub mod compare;
pub mod confirm;
pub(crate) mod cover;
pub mod enter;
pub mod errand;
pub mod evidence;
pub mod eye;
#[cfg(any(target_os = "windows", test))]
mod geometry;
pub mod guard;
pub mod guarded;
pub(crate) mod input_policy;
pub mod listen;
pub mod marks;
pub mod observe;
mod own_window;
mod pinned_window;
pub(crate) mod pressed_reading;
pub mod recipe_run;
pub mod recipes;
pub mod reflex;
pub mod report;
pub(crate) mod screenshot_png;
pub(crate) mod self_surface;
pub mod sequence;
pub(crate) mod share;
pub(crate) mod sheet;
pub mod state;
pub(crate) mod surface_execution;
#[cfg(any(target_os = "windows", test))]
mod thread;
#[cfg(any(target_os = "windows", test))]
mod took_input;
#[cfg(any(target_os = "windows", test))]
mod typed_text;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
/// The signed helper stood in for by a thread of the test process (t-66753):
/// the window's own road to it, with nothing launched.
#[cfg(all(test, target_os = "macos"))]
pub(crate) use macos::stand_in;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod unsupported;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use unsupported as platform;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;
use zerocode_core::computer_use::{
    ComputerPermissionId, ComputerPermissionReport, ComputerPermissionReset,
    ComputerPermissionRowAction, ComputerPermissionSetup,
};

pub use screenshot_export::{export_screenshot, screenshot_png};
/// The provider's refusal type is the shared contract's; the window keeps
/// its old name for it.
pub use zerocode_core::computer_use_protocol::ProviderError as ComputerUseError;

use session::{ProviderSession as _, SessionFailure};

static RESOURCE_DIR: OnceLock<PathBuf> = OnceLock::new();
/// The session that stands. The lock is held to read this or to start a session,
/// never across a request: requests to different apps run at once.
static CLIENT: OnceLock<Mutex<Option<Arc<platform::Session>>>> = OnceLock::new();
static SESSION_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(super) fn session_epoch() -> u64 {
    SESSION_EPOCH.load(Ordering::Acquire)
}

/// Where the bundled resources are, when the app knows.
pub fn initialize(resource_dir: Option<PathBuf>) {
    if let Some(resource_dir) = resource_dir {
        let _ = RESOURCE_DIR.set(resource_dir);
    }
}

/// The resource directory `initialize` was told about.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn resource_dir() -> Option<&'static Path> {
    RESOURCE_DIR.get().map(PathBuf::as_path)
}

fn held_client() -> &'static Mutex<Option<Arc<platform::Session>>> {
    CLIENT.get_or_init(|| Mutex::new(None))
}

/// The session that stands, started if none does.
fn standing_session() -> Result<Arc<platform::Session>, ComputerUseError> {
    let mut held = held_client()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    input_policy::ensure_current()?;
    if let Some(session) = held.as_ref() {
        return Ok(Arc::clone(session));
    }
    let session = Arc::new(platform::Session::start()?);
    guard::remember_helper(session.helper_pid());
    SESSION_EPOCH.fetch_add(1, Ordering::AcqRel);
    *held = Some(Arc::clone(&session));
    Ok(session)
}

/// Only a request in flight defers panel startup. Poison still grants the
/// lock, as it does for the other session callers; it must not keep retrying.
#[cfg(any(target_os = "macos", test))]
fn panel_lock_unless_busy<T>(result: std::sync::TryLockResult<T>) -> Option<T> {
    match result {
        Ok(held) => Some(held),
        Err(std::sync::TryLockError::Poisoned(held)) => Some(held.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

#[test]
fn panel_lock_recovers_poison_and_only_defers_a_busy_request() {
    use std::sync::{PoisonError, TryLockError};

    assert_eq!(panel_lock_unless_busy(Ok(1)), Some(1));
    assert_eq!(
        panel_lock_unless_busy::<u8>(Err(TryLockError::WouldBlock)),
        None
    );
    assert_eq!(
        panel_lock_unless_busy(Err(TryLockError::Poisoned(PoisonError::new(2)))),
        Some(2)
    );
}

/// A shared page needs its native person-only panel even when the page route
/// handles all actions. Starting the helper posts no input and takes no focus.
#[cfg(all(target_os = "macos", not(test)))]
fn ensure_share_panel() -> bool {
    let Some(mut held) = panel_lock_unless_busy(held_client().try_lock()) else {
        // A provider may already be starting; this is not a failed launch.
        return false;
    };
    if let Some(session) = held.as_ref().filter(|session| session.panel_watch_ended()) {
        // Its helper goes before another is started (t-109578).
        session.dismiss();
        discard_session(&mut held);
    }
    if held.is_none()
        && let Ok(session) = platform::Session::start()
    {
        guard::remember_helper(session.helper_pid());
        SESSION_EPOCH.fetch_add(1, Ordering::AcqRel);
        *held = Some(Arc::new(session));
    }
    // The panel worker remembers an attempted launch, including a failure.
    true
}

/// Call the persistent provider. Transport failures discard the session so a
/// later request gets one clean restart; provider refusals keep its snapshots.
pub fn call(method: &str, params: Value) -> Result<Value, ComputerUseError> {
    input_policy::ensure_current()?;
    // A request admitted to a window the person since took back goes no
    // further (t-73906).
    share::ensure_current()?;
    // A press at a point pinned to the window its look saw goes only while
    // that window stands there, on every road below (CU speed 163, A1).
    let params = pinned_window::stands_first(method, params, listed_windows)?;
    // ZeroCode's own app is the page's to answer, before any helper road
    // (t-73906): no OS event is made in the window the person works in.
    if let Some(answer) = self_surface::route(method, &params) {
        return answer;
    }
    let params = input_policy::current().prepare_provider(method, params)?;
    let (mut params, card_held_the_borrow) = keep_off_the_desk(params, confirm::asking())?;
    guarded_submit::apply_outbound(method, &mut params);
    REQUEST_SCOPE.with(|slot| {
        if let Some(scope) = slot.borrow().as_ref() {
            scope.owners.pin(&mut params);
        }
    });
    if let Some(params) = params.as_object() {
        zerocode_core::computer_use_protocol::execution::validate(method, params)?;
    }
    #[cfg(test)]
    if test_helper::standing() {
        if let Some(params_obj) = params.as_object() {
            zerocode_core::computer_use_protocol::execution::require_guarded_key_support(
                test_helper::supports_guarded_key_delivery(),
                method,
                params_obj,
            )?;
        }
        if let Some(answer) = test_helper::answer(method, &params) {
            return answer.map(|mut value| {
                guarded_submit::capture_from_answer(&mut value);
                value
            });
        }
    }
    let session = standing_session()?;
    if let Some(params) = params.as_object() {
        zerocode_core::computer_use_protocol::execution::require_support(
            session.supports_background(),
            params,
        )?;
        zerocode_core::computer_use_protocol::execution::require_guarded_key_support(
            session.supports_guarded_key_delivery(),
            method,
            params,
        )?;
    }
    surface_execution::record_provider(session_epoch());
    // ZeroCode's own window under a point the request presses at — or a
    // point whose window cannot be read — is refused here first: the helper
    // reads the pointer's own picture, where the window server lists one, as
    // the window there (t-12979). A road that broke while listing is the
    // request's own break: the session goes as it would below.
    #[cfg(target_os = "macos")]
    {
        let mut broke = None;
        let refused = own_window::own_window_first(method, &params, &mut || {
            marks::desktop_windows(&mut |asked, with| {
                session
                    .request(asked, with)
                    .map_err(|failure| match failure {
                        SessionFailure::Provider(error) => error,
                        SessionFailure::Transport(error) => {
                            broke = Some(error.clone());
                            error
                        }
                    })
            })
            .ok()
        });
        if let Some(error) = broke {
            return Err(discard(&session, error));
        }
        if let Some(refused) = refused {
            return Err(refused);
        }
    }
    input_policy::ensure_current()?;
    let acts = acts_on_something(method);
    let background = params
        .as_object()
        .is_some_and(zerocode_core::computer_use_protocol::execution::requested);
    match session.request(method, params) {
        Ok(mut answer) => {
            guarded_submit::capture_from_answer(&mut answer);
            // A look's answer names the app it read: where that app is in
            // use, the share counts the look as a use of it (t-109874).
            share::heard(&answer);
            // An act's answer says where it went: the step's evidence is
            // framed by that, not by its words (I-t123731-rc1).
            acted::heard(method, background, &answer);
            Ok(answer)
        }
        Err(SessionFailure::Provider(error)) => {
            Err(said_of_delivery(error, acts, card_held_the_borrow))
        }
        // The request may have gone out before the road broke, and the old helper
        // may still be carrying it out.
        Err(SessionFailure::Transport(error)) => Err(discard(&session, error).with_delivery(
            acts.then_some(zerocode_core::computer_use_protocol::DELIVERY_UNCERTAIN),
        )),
    }
}

/// An app's windows as the helper lists them (`listWindows`), for a pinned
/// press to be held to. A road that broke while listing is the request's own
/// break: the session goes as it would for the request itself.
fn listed_windows(app: &str) -> Result<Value, ComputerUseError> {
    let asked = serde_json::json!({ "app": app });
    #[cfg(test)]
    if let Some(answer) = test_helper::answer("listWindows", &asked) {
        return answer;
    }
    let session = standing_session()?;
    session
        .request("listWindows", asked)
        .map_err(|failure| match failure {
            SessionFailure::Provider(error) => error,
            SessionFailure::Transport(error) => discard(&session, error),
        })
}

/// Whether a helper method changes something, so that its answer must say
/// whether it landed.
pub(super) fn acts_on_something(method: &str) -> bool {
    use zerocode_core::computer_use::ComputerMethod;
    ComputerMethod::ALL
        .iter()
        .any(|known| known.provider_name() == Some(method) && known.acts())
}

/// While the person answers a card, nothing takes the pointer or the keyboard: a
/// raised app or a moved pointer could take what they type. An act goes on in the
/// background, or waits for them. `true`: the borrow was taken away.
fn keep_off_the_desk(mut params: Value, asking: bool) -> Result<(Value, bool), ComputerUseError> {
    use zerocode_core::computer_use_protocol::execution::{BACKGROUND, MAY_BORROW_DESKTOP};
    let on = |params: &Value, key: &str| params.get(key) == Some(&Value::Bool(true));
    if !asking || !on(&params, MAY_BORROW_DESKTOP) {
        return Ok((params, false));
    }
    if !on(&params, BACKGROUND) {
        return Err(person_has_the_desk());
    }
    if let Some(params) = params.as_object_mut() {
        params.remove(MAY_BORROW_DESKTOP);
    }
    Ok((params, true))
}

fn person_has_the_desk() -> ComputerUseError {
    ComputerUseError::new(
        zerocode_core::computer_use_protocol::error_code::PERSON_ASKED,
        "the person is answering a question, and this act needs the pointer or the keyboard; nothing was done. Wait for their answer, then try again",
    )
}

/// A helper's refusal, saying whether anything landed where the helper did not.
fn said_of_delivery(
    error: ComputerUseError,
    acts: bool,
    card_held_the_borrow: bool,
) -> ComputerUseError {
    use zerocode_core::computer_use_protocol::{
        NOT_DELIVERED, delivery_of_refusal, error_code, execution::REQUIRES_FOREGROUND,
    };
    let nothing_sent = error
        .delivery
        .as_deref()
        .is_none_or(|said| said == NOT_DELIVERED);
    // Only the desktop could do this one, and the person has it for now.
    if card_held_the_borrow
        && nothing_sent
        && matches!(
            error.code.as_str(),
            REQUIRES_FOREGROUND | "focus_changed" | error_code::VALUE_NOT_SETTABLE
        )
    {
        return person_has_the_desk();
    }
    if acts && error.delivery.is_none() {
        let delivery = delivery_of_refusal(&error.code);
        return error.with_delivery(Some(delivery));
    }
    error
}

/// A broken road's end: the session is discarded so the next call starts a
/// clean one, and the break is the answer. Other requests may have seen the same
/// break, or a new session may already stand: only the session this request used
/// goes.
fn discard(session: &Arc<platform::Session>, error: ComputerUseError) -> ComputerUseError {
    // Its helper goes first, before a new session can stand: a request of
    // another group may still hold this session, and the window's stop is
    // aimed at the session that stands (t-109578). Before the lock: sending a
    // helper away can take a moment, and other requests wait on that lock.
    session.dismiss();
    let mut held = held_client()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if held
        .as_ref()
        .is_some_and(|standing| Arc::ptr_eq(standing, session))
    {
        discard_session(&mut held);
    }
    error
}

fn discard_session(held: &mut Option<Arc<platform::Session>>) {
    *held = None;
    SESSION_EPOCH.fetch_add(1, Ordering::AcqRel);
    guard::remember_helper(None);
    evidence::end_session();
}

/// Whether a provider session stands right now — without starting one.
#[must_use]
pub fn session_stands() -> bool {
    held_client()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some()
}

/// Opaque handle to a specific standing session instance so a permission
/// settlement only shuts down the exact session generation it inspected.
#[cfg(target_os = "macos")]
pub(super) struct StandingSessionToken(Arc<platform::Session>);

#[cfg(target_os = "macos")]
pub(super) type GrantedAtStart = Vec<(
    zerocode_core::computer_use::ComputerPermissionId,
    zerocode_core::computer_use::ComputerPermissionStatus,
)>;

/// Snapshot the standing helper instance and the grants it reported at startup
/// handshake, or `None` if no session stands.
#[cfg(target_os = "macos")]
pub(super) fn standing_session_snapshot() -> Option<(StandingSessionToken, Option<GrantedAtStart>)>
{
    held_client()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|session| {
            (
                StandingSessionToken(Arc::clone(session)),
                session.granted_at_start().map(ToOwned::to_owned),
            )
        })
}

/// Shut down the standing session only if it is still the exact instance
/// captured by `token`, avoiding killing a newer replacement helper.
#[cfg(target_os = "macos")]
pub(super) fn shutdown_session(token: StandingSessionToken) {
    if let Some(client) = CLIENT.get() {
        let mut held = client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(session) = held
            .as_ref()
            .filter(|current| Arc::ptr_eq(current, &token.0))
        {
            session.dismiss();
            discard_session(&mut held);
        }
    }
}

#[derive(Clone)]
pub(crate) struct CapturedRequestScope {
    owners: sequence::Owners,
    deadline_at: std::time::Instant,
    caller_alive: Arc<dyn Fn() -> bool + Send + Sync>,
}

thread_local! {
    static REQUEST_SCOPE: std::cell::RefCell<Option<CapturedRequestScope>> =
        const { std::cell::RefCell::new(None) };
}

tokio::task_local! {
    /// Request scope carried strictly across async one-time code entry
    /// (`LiveTyper::browser` and `LiveTyper::emulator`), so normal browser and
    /// emulator calls never observe it.
    static CODE_ENTRY_SCOPE: CapturedRequestScope;
}

impl CapturedRequestScope {
    #[must_use]
    pub(crate) fn is_ended(&self) -> bool {
        !(self.caller_alive)()
            || self
                .deadline_at
                .saturating_duration_since(std::time::Instant::now())
                .is_zero()
    }
}

pub(crate) const ENDED_BEFORE_INPUT_REASON: &str =
    "request deadline elapsed or caller disconnected before sending input; nothing was sent";

/// Shared host clock for macOS input deadlines, native receipts and fixture
/// events. Wall-clock corrections cannot extend a pending write.
#[cfg(target_os = "macos")]
pub(crate) fn host_uptime_ns() -> Result<u64, ComputerUseError> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes one timespec into this live local.
    if unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &raw mut now) } != 0 {
        return Err(ended_before_input());
    }
    let seconds = u64::try_from(now.tv_sec).map_err(|_| ended_before_input())?;
    let nanos = u64::try_from(now.tv_nsec).map_err(|_| ended_before_input())?;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|n| n.checked_add(nanos))
        .ok_or_else(ended_before_input)
}

#[must_use]
pub(crate) fn ended_before_input() -> ComputerUseError {
    ComputerUseError::new(
        zerocode_core::computer_use_protocol::error_code::ACTION_TIMEOUT,
        ENDED_BEFORE_INPUT_REASON,
    )
    .with_delivery(Some(zerocode_core::computer_use_protocol::NOT_DELIVERED))
}

pub(crate) async fn with_code_entry_scope<T>(
    scope: Option<CapturedRequestScope>,
    future: impl std::future::Future<Output = T>,
) -> T {
    match scope {
        Some(scope) => CODE_ENTRY_SCOPE.scope(scope, future).await,
        None => future.await,
    }
}

#[must_use]
pub(crate) fn current_code_entry_scope() -> Option<CapturedRequestScope> {
    CODE_ENTRY_SCOPE.try_with(Clone::clone).ok()
}

#[must_use]
pub(crate) fn code_entry_ended() -> bool {
    CODE_ENTRY_SCOPE
        .try_with(CapturedRequestScope::is_ended)
        .unwrap_or(false)
}

#[cfg(all(target_os = "macos", feature = "chromium-browser"))]
#[derive(Clone)]
pub(crate) struct CodeEntrySend {
    scope: Option<CapturedRequestScope>,
    state: Arc<std::sync::atomic::AtomicU8>,
}

#[cfg(all(target_os = "macos", feature = "chromium-browser"))]
impl CodeEntrySend {
    const WAITING: u8 = 0;
    const STARTED: u8 = 1;
    const CANCELLED: u8 = 2;

    #[must_use]
    pub(crate) fn current() -> Self {
        Self::with(current_code_entry_scope())
    }

    #[must_use]
    pub(crate) fn with(scope: Option<CapturedRequestScope>) -> Self {
        Self {
            scope,
            state: Arc::new(std::sync::atomic::AtomicU8::new(Self::WAITING)),
        }
    }

    pub(crate) fn start(&self) -> Result<(), String> {
        let Some(scope) = self.scope.as_ref() else {
            return Ok(());
        };
        if scope.is_ended()
            || self
                .state
                .compare_exchange(
                    Self::WAITING,
                    Self::STARTED,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
        {
            return Err(ENDED_BEFORE_INPUT_REASON.to_string());
        }
        Ok(())
    }

    #[must_use]
    pub(crate) fn cancel(&self) -> bool {
        self.scope.is_some()
            && self
                .state
                .compare_exchange(
                    Self::WAITING,
                    Self::CANCELLED,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
    }
}

pub(crate) struct RequestScopeGuard(Option<CapturedRequestScope>);

impl Drop for RequestScopeGuard {
    fn drop(&mut self) {
        REQUEST_SCOPE.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

pub(crate) fn enter_request_scope(
    received_at: std::time::Instant,
    deadline_ms: u64,
    caller_alive: impl Fn() -> bool + Send + Sync + 'static,
) -> RequestScopeGuard {
    let deadline_at = received_at
        .checked_add(std::time::Duration::from_millis(deadline_ms))
        .unwrap_or(received_at);
    let next = CapturedRequestScope {
        owners: sequence::Owners::default(),
        deadline_at,
        caller_alive: Arc::new(caller_alive),
    };
    let prev = REQUEST_SCOPE.with(|slot| slot.borrow_mut().replace(next));
    RequestScopeGuard(prev)
}

/// The same reservations follow the request into every parallel group.
pub(crate) fn bind_request_owners(owners: sequence::Owners) {
    REQUEST_SCOPE.with(|slot| {
        if let Some(scope) = slot.borrow_mut().as_mut() {
            scope.owners = owners;
        }
    });
}

#[must_use]
pub(crate) fn capture_request_scope() -> Option<CapturedRequestScope> {
    REQUEST_SCOPE.with(|slot| slot.borrow().clone())
}

pub(crate) fn enter_captured_request_scope(scope: &CapturedRequestScope) -> RequestScopeGuard {
    let prev = REQUEST_SCOPE.with(|slot| slot.borrow_mut().replace(scope.clone()));
    RequestScopeGuard(prev)
}

#[must_use]
pub(crate) fn caller_disconnected() -> bool {
    REQUEST_SCOPE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|scope| !(scope.caller_alive)())
    })
}

#[must_use]
pub(crate) fn remaining_request_duration() -> Option<std::time::Duration> {
    REQUEST_SCOPE.with(|slot| {
        slot.borrow().as_ref().map(|scope| {
            scope
                .deadline_at
                .saturating_duration_since(std::time::Instant::now())
        })
    })
}

#[must_use]
pub(crate) fn remaining_request_ms() -> Option<u64> {
    remaining_request_duration().map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[must_use]
pub(crate) fn request_expired() -> bool {
    remaining_request_duration().is_some_and(|d| d.is_zero())
}

/// Whether a provider session stands, never waiting behind a request in
/// flight (t-62469 B2): a request that holds the session is a session
/// standing. An agent's stop asks it before its signal, and the signal is
/// what ends that request.
#[must_use]
pub fn session_stands_now() -> bool {
    match held_client().try_lock() {
        Ok(held) => held.is_some(),
        Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner().is_some(),
        Err(std::sync::TryLockError::WouldBlock) => true,
    }
}

/// Whether a request holds the session's lock right now — not whether a
/// session stands: one left standing by an earlier test, as a Windows
/// process keeps its in-process provider, is idle and holds nothing.
#[cfg(test)]
pub(crate) fn session_lock_held_now() -> bool {
    matches!(
        held_client().try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    )
}

/// Hold the session's lock for as long as `hold` runs, as [`call`] holds it
/// across a request in flight — a test's request that reaches no helper.
#[cfg(test)]
pub(crate) fn while_a_request_holds_the_session<T>(hold: impl FnOnce() -> T) -> T {
    let _held = held_client()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    hold()
}

/// The helper's `status` now, or nothing: no session stands, a request holds
/// the session, or the helper did not answer. Whoever asks never waits behind
/// a request in flight, as the stop's signal never does (t-62872); a road that
/// broke drops the session, as [`call`] does.
pub fn status_unless_busy() -> Option<Value> {
    input_policy::ensure_current().ok()?;
    #[cfg(test)]
    if let Some(answer) = test_helper::answer("status", &Value::Null) {
        return answer.ok();
    }
    let held = match held_client().try_lock() {
        Ok(held) => held,
        Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    let session = Arc::clone(held.as_ref()?);
    drop(held);
    match session.request("status", Value::Object(serde_json::Map::new())) {
        Ok(answer) => Some(answer),
        Err(SessionFailure::Provider(_)) => None,
        Err(SessionFailure::Transport(error)) => {
            discard(&session, error);
            None
        }
    }
}

/// End the session, if one stands. The next `call` starts a fresh one.
pub fn shutdown() {
    if let Some(client) = CLIENT.get() {
        let mut held = client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(session) = held.take() {
            // Its helper goes with it, before the next call can start
            // another: a request of another agent may still hold this
            // session, and the window's stop is aimed at the one that stands
            // (t-109578).
            session.dismiss();
            SESSION_EPOCH.fetch_add(1, Ordering::AcqRel);
        }
    }
    guard::remember_helper(None);
    evidence::end_session();
}

#[must_use]
pub fn permission_status() -> ComputerPermissionReport {
    platform::permission_status()
}

pub fn open_permission(
    permission_id: Option<ComputerPermissionId>,
) -> Result<ComputerPermissionSetup, ComputerUseError> {
    platform::open_permission(permission_id)
}

pub fn setup_permission(
    id: Option<ComputerPermissionId>,
    reset: bool,
) -> Result<ComputerPermissionSetup, ComputerUseError> {
    if reset {
        let _id = id.ok_or_else(|| {
            ComputerUseError::invalid_argument("permissions --reset requires --id")
        })?;
        #[cfg(target_os = "macos")]
        platform::reset_permission(_id)?;
    }
    open_permission(id)
}

pub fn reset_permissions() -> Result<ComputerPermissionReset, ComputerUseError> {
    platform::reset_permissions()
}

/// A TCC row's button, pressed by the person on the settings page — never by
/// anything else: `action` on `bundle_id`'s row of `id`'s service, answered
/// with the report read after it.
pub fn tcc_row_action(
    id: ComputerPermissionId,
    bundle_id: &str,
    action: ComputerPermissionRowAction,
) -> Result<ComputerPermissionReport, ComputerUseError> {
    platform::tcc_row_action(id, bundle_id, action)
}

/// Ephemeral single-batch transport for native guarded-submit proof: carries
/// the actual receiver pin + expected-value digest from a verified field edit
/// to an explicit dependent Return/Enter inside `run_batch`, while stripping
/// the raw proof from provider answers so digests never enter step records.
pub(crate) mod guarded_submit {
    use std::cell::RefCell;

    use serde_json::{Map, Value};
    use zerocode_core::computer_use::MARK_PIN_TOLERANCE_POINTS;
    use zerocode_core::computer_use_protocol::marks::{
        PIN_CONTEXT_KEY, PIN_FRAME_KEY, PIN_NAME_KEY, PIN_SIGNATURE_KEY, PIN_TOLERANCE_KEY,
    };

    pub(crate) const NATIVE_PROOF_KEY: &str = "guardedKeyProof";
    pub(crate) const REQUEST_PROOF_KEY: &str = "requestGuardedKeyProof";

    #[derive(Debug, Clone)]
    pub(crate) struct GuardedKeyProof {
        pub(crate) params: Map<String, Value>,
    }

    impl GuardedKeyProof {
        pub(crate) fn from_value(value: Value) -> Option<Self> {
            let map = value.as_object()?.clone();
            let sha = map.get("expectedValueSha256")?.as_str()?;
            if sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return None;
            }
            for key in [
                PIN_SIGNATURE_KEY,
                PIN_NAME_KEY,
                PIN_CONTEXT_KEY,
                PIN_FRAME_KEY,
            ] {
                if !map.contains_key(key) {
                    return None;
                }
            }
            let wid = map.get("windowId").and_then(Value::as_u64)?;
            if wid == 0 {
                return None;
            }
            Some(Self { params: map })
        }

        pub(crate) fn window_id(&self) -> Option<u64> {
            self.params
                .get("windowId")
                .and_then(Value::as_u64)
                .filter(|id| *id > 0)
        }
    }

    #[derive(Default)]
    struct State {
        depth: usize,
        request_proof: bool,
        expect_proof: bool,
        captured: Option<GuardedKeyProof>,
        outbound: Option<GuardedKeyProof>,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State::default());
    }

    pub(crate) struct Scope(());

    impl Scope {
        pub(crate) fn enter() -> Self {
            STATE.with(|slot| {
                let mut state = slot.borrow_mut();
                state.depth += 1;
                state.request_proof = false;
                state.expect_proof = false;
                state.captured = None;
                state.outbound = None;
            });
            Self(())
        }
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            STATE.with(|slot| {
                let mut state = slot.borrow_mut();
                state.depth = state.depth.saturating_sub(1);
                if state.depth == 0 {
                    state.request_proof = false;
                    state.expect_proof = false;
                    state.captured = None;
                    state.outbound = None;
                }
            });
        }
    }

    pub(crate) struct ProofRequestGuard(());

    impl Drop for ProofRequestGuard {
        fn drop(&mut self) {
            STATE.with(|slot| {
                let mut state = slot.borrow_mut();
                state.request_proof = false;
                state.expect_proof = false;
            });
        }
    }

    pub(crate) fn with_proof_request() -> ProofRequestGuard {
        STATE.with(|slot| {
            let mut state = slot.borrow_mut();
            if state.depth > 0 {
                state.request_proof = true;
                state.expect_proof = true;
            }
        });
        ProofRequestGuard(())
    }

    pub(crate) struct OutboundGuard(());

    impl Drop for OutboundGuard {
        fn drop(&mut self) {
            STATE.with(|slot| {
                slot.borrow_mut().outbound = None;
            });
        }
    }

    pub(crate) fn with_outbound(proof: &GuardedKeyProof) -> OutboundGuard {
        STATE.with(|slot| {
            let mut state = slot.borrow_mut();
            if state.depth > 0 {
                state.outbound = Some(proof.clone());
            }
        });
        OutboundGuard(())
    }

    pub(crate) fn take_captured() -> Option<GuardedKeyProof> {
        STATE.with(|slot| slot.borrow_mut().captured.take())
    }

    pub(crate) fn strip_proof(value: &mut Value) -> Option<GuardedKeyProof> {
        let top = value
            .as_object_mut()
            .and_then(|obj| obj.remove(NATIVE_PROOF_KEY));
        let nested = value
            .get_mut("action")
            .and_then(Value::as_object_mut)
            .and_then(|action| action.remove(NATIVE_PROOF_KEY));
        top.or(nested).and_then(GuardedKeyProof::from_value)
    }

    pub(super) fn capture_from_answer(answer: &mut Value) {
        let proof = strip_proof(answer);
        STATE.with(|slot| {
            let mut state = slot.borrow_mut();
            if state.depth > 0 && state.expect_proof {
                state.captured = proof;
            }
        });
    }

    fn apply_key_proof(proof: &GuardedKeyProof, params: &mut Value) {
        let Some(obj) = params.as_object_mut() else {
            return;
        };
        for key in [
            "expectedValueSha256",
            PIN_SIGNATURE_KEY,
            PIN_NAME_KEY,
            PIN_CONTEXT_KEY,
            PIN_FRAME_KEY,
            "elementIndex",
        ] {
            if let Some(val) = proof.params.get(key) {
                obj.insert(key.into(), val.clone());
            }
        }
        obj.insert(
            PIN_TOLERANCE_KEY.into(),
            Value::from(MARK_PIN_TOLERANCE_POINTS),
        );
        if !obj.contains_key("windowId")
            && let Some(wid) = proof.params.get("windowId")
        {
            obj.insert("windowId".into(), wid.clone());
        }
    }

    pub(crate) fn apply_outbound_key(method: &str, params: &mut Value) {
        if !matches!(method, "pressKey" | "hotkey" | "key" | "holdKey") {
            return;
        }
        let proof = STATE.with(|slot| slot.borrow_mut().outbound.take());
        if let Some(proof) = proof {
            apply_key_proof(&proof, params);
        }
    }

    pub(super) fn apply_outbound(method: &str, params: &mut Value) {
        if matches!(method, "typeText" | "setValue" | "pasteText") {
            let request = STATE.with(|slot| {
                let mut state = slot.borrow_mut();
                let want = state.depth > 0 && state.request_proof;
                state.request_proof = false;
                want
            });
            if request && let Some(obj) = params.as_object_mut() {
                obj.insert(REQUEST_PROOF_KEY.into(), Value::Bool(true));
            }
            return;
        }
        apply_outbound_key(method, params);
    }
}

/// A test's helper, on the thread that stood it (t-66760): it answers
/// [`call`] and [`status_unless_busy`] in place of a session until the
/// handle drops, so a test can look, wait and be stopped without a helper.
#[cfg(test)]
pub(crate) mod test_helper {
    use std::cell::RefCell;

    use serde_json::Value;

    use super::ComputerUseError;

    type Answers = Box<dyn FnMut(&str, &Value) -> Result<Value, ComputerUseError>>;

    thread_local! {
        static STANDING: RefCell<Option<Answers>> = const { RefCell::new(None) };
        static SUPPORTS_GUARDED_KEY_DELIVERY: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    }

    /// The helper stands while this lives.
    pub(crate) struct Standing(());

    impl Drop for Standing {
        fn drop(&mut self) {
            STANDING.with(|standing| standing.borrow_mut().take());
            SUPPORTS_GUARDED_KEY_DELIVERY.with(|flag| flag.set(true));
        }
    }

    pub(crate) fn stand(
        answers: impl FnMut(&str, &Value) -> Result<Value, ComputerUseError> + 'static,
    ) -> Standing {
        SUPPORTS_GUARDED_KEY_DELIVERY.with(|flag| flag.set(true));
        STANDING.with(|standing| *standing.borrow_mut() = Some(Box::new(answers)));
        Standing(())
    }

    pub(crate) fn set_guarded_key_delivery(supported: bool) {
        SUPPORTS_GUARDED_KEY_DELIVERY.with(|flag| flag.set(supported));
    }

    pub(super) fn supports_guarded_key_delivery() -> bool {
        SUPPORTS_GUARDED_KEY_DELIVERY.with(std::cell::Cell::get)
    }

    /// Whether a test stands a helper on this thread.
    pub(crate) fn standing() -> bool {
        STANDING.with(|standing| standing.borrow().is_some())
    }

    pub(super) fn answer(method: &str, params: &Value) -> Option<Result<Value, ComputerUseError>> {
        STANDING.with(|standing| {
            standing
                .borrow_mut()
                .as_mut()
                .map(|answers| answers(method, params))
        })
    }
}

#[cfg(test)]
mod desk_and_delivery_tests {
    use super::*;
    use serde_json::json;
    use zerocode_core::computer_use_protocol::{DELIVERY_UNCERTAIN, NOT_DELIVERED, error_code};

    #[test]
    fn a_card_keeps_a_background_act_in_the_background() {
        let asked = json!({"app": "Notes", "background": true, "mayBorrowDesktop": true});
        let (held, took) = keep_off_the_desk(asked.clone(), true).unwrap();
        assert!(took);
        assert!(held.get("mayBorrowDesktop").is_none());
        assert_eq!(held["background"], true);
        // With no card nothing changes.
        let (same, took) = keep_off_the_desk(asked.clone(), false).unwrap();
        assert!(!took);
        assert_eq!(same, asked);
    }

    #[test]
    fn a_card_stops_an_act_that_can_only_borrow() {
        let asked = json!({"x": 1, "y": 1, "mayBorrowDesktop": true, "borrowApp": "Notes"});
        let refused = keep_off_the_desk(asked, true).unwrap_err();
        assert_eq!(refused.code, error_code::PERSON_ASKED);
    }

    #[test]
    fn what_only_the_desktop_could_do_waits_for_the_person_answering() {
        let error = ComputerUseError::new("requires_foreground", "no background road")
            .with_delivery(Some(NOT_DELIVERED));
        let said = said_of_delivery(error, true, true);
        assert_eq!(said.code, error_code::PERSON_ASKED);
        // Without a card it is the refusal it was.
        let error = ComputerUseError::new("requires_foreground", "no background road");
        assert_eq!(
            said_of_delivery(error, true, false).code,
            "requires_foreground"
        );
    }

    #[test]
    fn a_silent_failure_of_an_act_may_have_landed_and_a_refusal_before_input_did_not() {
        let failed = ComputerUseError::new(error_code::ACCESSIBILITY_ERROR, "half a click");
        assert_eq!(
            said_of_delivery(failed, true, false).delivery.as_deref(),
            Some(DELIVERY_UNCERTAIN)
        );
        let refused = ComputerUseError::new(error_code::ELEMENT_NOT_FOUND, "gone");
        assert_eq!(
            said_of_delivery(refused, true, false).delivery.as_deref(),
            Some(NOT_DELIVERED)
        );
        // A look says nothing of delivery.
        let look = ComputerUseError::new(error_code::ACCESSIBILITY_ERROR, "no answer");
        assert_eq!(said_of_delivery(look, false, false).delivery, None);
    }

    #[test]
    fn only_a_verb_that_changes_something_counts_as_acting() {
        assert!(acts_on_something("click"));
        assert!(acts_on_something("typeText"));
        assert!(!acts_on_something("getAppState"));
        assert!(!acts_on_something("status"));
    }
}
