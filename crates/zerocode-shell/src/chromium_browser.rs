//! Embedded Chromium runtime for the macOS browser pane.
//!
//! CEF objects stay on the AppKit/CEF UI thread. `BrowserPane` is the Send-safe
//! label handle stored by the rest of the shell; every operation resolves that
//! label in the thread-local native registry.

mod macos_app;
pub(crate) mod shield;

use base64::Engine as _;
use cef::*;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ffi::CString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    AppState, ShellStateExt,
    browser_cookie_import::{self, CookieReply, Dropped, SetOutcome, StagedCookie, StagingSlot},
    browser_cookies::SameSite,
    browser_runtime::{BrowserDownload, BrowserNav, BrowserTitle, browsable_target},
    cmd::browser::PageBox,
};

const FRAMEWORK: &str = "Chromium Embedded Framework.framework/Chromium Embedded Framework";
const HELPER_APP: &str = "ZeroCode Helper.app/Contents/MacOS/ZeroCode Helper";
const UI_WAIT: Duration = Duration::from_secs(10);
const DEVTOOLS_DEADLINE: Duration = Duration::from_secs(30);
/// What the hang watchdog names the main thread while it runs Chromium's work
/// (`crumbs::MainScope`). Without a name that time reads `native_event_loop`,
/// which is also what WebKit's and AppKit's own work reads, so a main thread
/// held by the message pump, the engine's start, a pane operation or a cookie
/// flush could not be told from any other native stretch (the 7.4 s hang of
/// 2026-10-01 17:28 was filed as `main_scope=native_event_loop`).
const SCOPE_PUMP: &str = "cef_message_loop";
const SCOPE_START: &str = "cef_initialize";
const SCOPE_OPERATION: &str = "cef_pane_operation";
const SCOPE_COOKIES: &str = "cef_cookie_flush";
/// Chromium's cookie key normally lives in the login keychain under one
/// generic "Chromium Safe Storage" item shared with every Chromium-based app
/// on the machine. macOS lets a caller read it silently only when the
/// caller's Team ID is on the item's partition list; a locally signed
/// ZeroCode has no Team ID, so each BUILD is a fresh `cdhash:` partition and
/// every launch asked again — four `always allow` approvals in one day, two
/// of them inside a single process (securityd kcacl log, 2026-09-09). With
/// the mock keychain Chromium keeps the key beside the profile: no prompt,
/// and no sharing another app's item. Cookies at rest are then guarded by the
/// profile directory's own permissions, as Linux's basic store already is. A
/// Developer ID build carries a Team ID and may drop this switch.
const CEF_SWITCH_USE_MOCK_KEYCHAIN: &str = "use-mock-keychain";
/// The Chromium features the built-in browser turns off, as the
/// `--disable-features` switch carries them. `HttpsUpgrades` (and the balanced
/// HTTPS-First mode that rides it) silently rewrites a typed `http://` address
/// to `https://` and only falls back when the secure connection is REFUSED —
/// an intranet admin whose :443 is dropped by a firewall (measured 2026-09-15
/// against one such company admin: plain http answered 200 in 33 ms while the
/// pane `ERR_TIMED_OUT` on the https it invented) never falls back and
/// never loads. This browser exists for exactly those signed-in company pages,
/// so the address a person types is the address the pane loads.
///
/// `WebBluetooth` is off as well (t-45873). One road that opens the Bluetooth
/// adapter is a page asking for a Bluetooth device, and the adapter reads the
/// devices paired with this Mac, the call macOS ends the window for without a
/// usage description. With the feature off, pages do not get
/// `navigator.bluetooth`. CEF 152 has no `disable-bluetooth` switch (checked
/// against the framework's strings), so this list is where the feature goes.
/// The trigger of the 2026-10-11 crash was not traced; the usage description
/// covers any other road that reaches the adapter.
///
/// `PMProcessPriorityPolicy` is off so that an agent's tab that is kept awake
/// ([`BrowserPane::stay_awake`]) is let run as well. With it on, Chromium's
/// performance manager sets the priority of every page's process by whether
/// the tab is on the screen, over what the tab itself says
/// (`RenderProcessHostImpl::SetPriorityOverride`): an awake page kept the
/// lowest one, 4 (measured 2026-12-25), at which the same piece of work took
/// 2.39 s instead of 0.42 s on a Mac with little to do (2026-12-24). Off,
/// `RenderProcessHostImpl` goes by its own older rule: a page nobody sees and
/// no agent works on stays at the lowest, one that is seen, awake or playing
/// something does not.
///
/// `MacAppCodeSignClone` is deliberately NOT in this list (t-20243). At every
/// start Chromium copies the whole app bundle into the per-user `X` folder
/// (`<bundle id>.code_sign_clone`) and hard-links the running executable into
/// it, and deletes the copy only after an orderly shutdown — the restart road
/// (`exit(0)`), a crash and a force quit leave it: 0.4 GiB each. But that hard
/// link is a second name for the executable, and without one macOS no longer
/// recognises a window whose installed bundle an update has renamed away and
/// deleted (`codesign --verify +pid`: "host has no guest with the requested
/// attributes") — which is every window that outlives two installs. The
/// copies nothing runs are swept instead, once the window has painted
/// (`code_sign_clone::sweep_after_first_paint`).
const CEF_SWITCH_DISABLE_FEATURES: &str = "disable-features";
const CEF_DISABLED_FEATURES: &str =
    "HttpsUpgrades,HttpsFirstBalancedMode,WebBluetooth,PMProcessPriorityPolicy";
/// Chromium's own popup blocker is off, and the window keeps its rule in
/// [`crate::cmd::browser::admit_popup`]: one window for one press. The blocker
/// stops a window that no person's press asked for before `on_before_popup`
/// hears of it, and an agent's press is sent by script: every link that opens a
/// tab did nothing under an agent's hand, and the press said it was sent
/// (measured 2026-12-24, five kinds of link, none opened). Telling Chromium that
/// the press is a person's (`userGesture`) would let the page at more than a
/// window: the person's clipboard, a file panel, the whole screen.
const CEF_SWITCH_DISABLE_POPUP_BLOCKING: &str = "disable-popup-blocking";
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static EXIT_PENDING: AtomicBool = AtomicBool::new(false);
static LOADED: AtomicBool = AtomicBool::new(false);
static NEXT_DEVTOOLS_ID: AtomicI32 = AtomicI32::new(1);
static OPEN_BROWSERS: AtomicUsize = AtomicUsize::new(0);
/// Pane births CEF was asked for and has not handed over yet
/// (`on_after_created`), t-175865.
static BIRTHS: AtomicUsize = AtomicUsize::new(0);
static PUMP: OnceLock<Arc<PumpScheduler>> = OnceLock::new();
static LIVE_PANES: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn live_panes() -> &'static Mutex<HashSet<String>> {
    LIVE_PANES.get_or_init(|| Mutex::new(HashSet::new()))
}

fn mark_pane_live(label: &str) {
    live_panes()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(label.to_string());
}

fn unmark_pane_live(label: &str) {
    live_panes()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(label);
}

fn clear_live_panes() {
    live_panes()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}
/// Where the engine's profile root is, kept from boot until the engine is
/// started. Starting Chromium costs the main thread 0.3 s on an ordinary
/// machine and about 1.5 s on a low-spec one (t-20078), and nothing on the
/// first screen needs it, so the window starts it after its first paint — or
/// at the first browser pane, whichever comes first.
static DEFERRED_ROOT: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn install_application() -> Result<(), String> {
    let framework = framework_path()?;
    let path = CString::new(framework.as_os_str().to_string_lossy().as_bytes())
        .map_err(|_| "CEF framework path contains a NUL byte".to_string())?;
    let loaded = unsafe { load_library(Some(&*path.as_ptr())) };
    if loaded != 1 {
        return Err(format!(
            "CEF framework를 로드하지 못했습니다: {}",
            framework.display()
        ));
    }
    LOADED.store(true, Ordering::Release);
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    crate::boot_timeline::mark(crate::boot_timeline::Phase::EngineLoaded);
    Ok(())
}

fn packaged_framework(executable: &Path) -> Option<PathBuf> {
    executable
        .parent()?
        .join("../Frameworks")
        .join(FRAMEWORK)
        .canonicalize()
        .ok()
}

fn framework_path() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    packaged_framework(&executable)
        .or_else(|| cef::sys::get_cef_dir().map(|root| root.join(FRAMEWORK)))
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            "Chromium Embedded Framework를 찾을 수 없습니다. 앱 번들을 다시 설치하거나 CEF_PATH를 확인하세요."
                .to_string()
        })
}

fn helper_path() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    executable
        .parent()
        .map(|dir| dir.join("../Frameworks").join(HELPER_APP))
        .filter(|path| path.is_file())
        .or_else(|| {
            std::env::var_os("CEF_HELPER_PATH")
                .map(PathBuf::from)
                .filter(|path| path.is_file())
        })
        .or_else(|| {
            executable
                .ancestors()
                .skip(1)
                .take(4)
                .map(|dir| {
                    dir.join("crates/zerocode-shell/bin/chromium/Frameworks")
                        .join(HELPER_APP)
                })
                .find(|path| path.is_file())
        })
        .ok_or_else(|| {
            "Chromium helper 앱이 Contents/Frameworks에 없습니다. 패키징 검사를 다시 실행하세요."
                .to_string()
        })
}

struct PumpState {
    deadline: Option<Instant>,
    stopped: bool,
}

struct PumpScheduler {
    app: AppHandle,
    state: Mutex<PumpState>,
    wake: Condvar,
    queued_on_main: AtomicBool,
    in_work: AtomicBool,
}

impl PumpScheduler {
    fn start(app: AppHandle) -> Arc<Self> {
        let scheduler = Arc::new(Self {
            app,
            state: Mutex::new(PumpState {
                deadline: None,
                stopped: false,
            }),
            wake: Condvar::new(),
            queued_on_main: AtomicBool::new(false),
            in_work: AtomicBool::new(false),
        });
        let worker = scheduler.clone();
        std::thread::Builder::new()
            .name("cef-message-pump".into())
            .spawn(move || worker.worker())
            .expect("start CEF message scheduler");
        scheduler
    }

    fn schedule(self: &Arc<Self>, delay_ms: i64) {
        let delay = Duration::from_millis(delay_ms.clamp(0, 1_000) as u64);
        let deadline = Instant::now() + delay;
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.stopped {
            return;
        }
        if state.deadline.is_none_or(|current| deadline < current) {
            state.deadline = Some(deadline);
            self.wake.notify_one();
        }
    }

    fn worker(self: Arc<Self>) {
        loop {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            while !state.stopped && state.deadline.is_none() {
                if !INITIALIZED.load(Ordering::Acquire) || !keeps_pumping() {
                    state = self
                        .wake
                        .wait(state)
                        .unwrap_or_else(|error| error.into_inner());
                    continue;
                }
                let (next, _) = self
                    .wake
                    .wait_timeout(state, Duration::from_millis(15))
                    .unwrap_or_else(|error| error.into_inner());
                state = next;
                if state.deadline.is_none()
                    && INITIALIZED.load(Ordering::Acquire)
                    && keeps_pumping()
                {
                    break;
                }
            }
            if state.stopped {
                return;
            }
            let now = Instant::now();
            if let Some(deadline) = state.deadline
                && deadline > now
            {
                let (next, _) = self
                    .wake
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|error| error.into_inner());
                drop(next);
                continue;
            }
            state.deadline = None;
            drop(state);
            if self.queued_on_main.swap(true, Ordering::AcqRel) {
                self.schedule(15);
                continue;
            }
            let scheduler = self.clone();
            if self
                .app
                .run_on_main_thread(move || {
                    scheduler.queued_on_main.store(false, Ordering::Release);
                    if scheduler.in_work.swap(true, Ordering::AcqRel) {
                        scheduler.schedule(0);
                        return;
                    }
                    if INITIALIZED.load(Ordering::Acquire) {
                        let _scope = crate::crumbs::MainScope::enter(SCOPE_PUMP);
                        objc2::rc::autoreleasepool(|_| cef::do_message_loop_work());
                    }
                    scheduler.in_work.store(false, Ordering::Release);
                })
                .is_err()
            {
                self.queued_on_main.store(false, Ordering::Release);
            }
        }
    }

    fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.stopped = true;
        state.deadline = None;
        self.wake.notify_all();
    }
}

/// Whether the pump runs every 15 ms on its own, or sleeps until CEF asks
/// for work. It runs while a browser is open or being born (t-175865): CEF's
/// own pump ends a turn after 10 ms whatever work is left and does not ask
/// again, so a birth begun with no browser open stood still until the next
/// birth woke the pump. With nothing open and nothing being born it sleeps,
/// as 185928bf3 made it.
fn keeps_pumping() -> bool {
    pumps_unasked(
        || OPEN_BROWSERS.load(Ordering::Acquire),
        || BIRTHS.load(Ordering::Acquire),
        || EXIT_PENDING.load(Ordering::Acquire),
    )
}

/// [`keeps_pumping`] on its three reads, births first (t-176431).
/// `on_after_created` raises the open count and only then lowers the birth
/// count, so a birth read as gone was already counted open when the open
/// count is read after it. Read the other way round, the handover can fall
/// between the two reads, both read 0, and the pump sleeps with a browser open.
fn pumps_unasked(
    open_browsers: impl FnOnce() -> usize,
    births: impl FnOnce() -> usize,
    exit_pending: impl FnOnce() -> bool,
) -> bool {
    births() > 0 || open_browsers() > 0 || exit_pending()
}

wrap_browser_process_handler! {
    struct ChromiumBrowserProcessHandler {
        scheduler: Arc<PumpScheduler>,
    }
    impl BrowserProcessHandler {
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            self.scheduler.schedule(delay_ms);
        }
    }
}

wrap_app! {
    struct ChromiumCefApp {
        scheduler: Arc<PumpScheduler>,
    }
    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(ChromiumBrowserProcessHandler::new(self.scheduler.clone()))
        }
        // Every process type gets the switch; only the browser process reads
        // the cookie key, and Chromium forwards its own switches to helpers.
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            if let Some(command_line) = command_line {
                command_line.append_switch(Some(&CefString::from(CEF_SWITCH_USE_MOCK_KEYCHAIN)));
                command_line
                    .append_switch(Some(&CefString::from(CEF_SWITCH_DISABLE_POPUP_BLOCKING)));
                command_line.append_switch_with_value(
                    Some(&CefString::from(CEF_SWITCH_DISABLE_FEATURES)),
                    Some(&CefString::from(CEF_DISABLED_FEATURES)),
                );
            }
        }
    }
}

/// Remember where the engine will live, without starting it.
pub(crate) fn defer_initialize(root_cache: &Path) {
    let _ = DEFERRED_ROOT.set(root_cache.to_path_buf());
}

/// Start the engine if it has not been started and a root was deferred. Main
/// thread only (CEF's own rule); idempotent. The first browser pane is what
/// starts it (low-spec 3) — a window that never opens one never pays for it.
pub(crate) fn ensure_initialized(app: &AppHandle) -> Result<(), String> {
    if INITIALIZED.load(Ordering::Acquire) {
        return Ok(());
    }
    let _scope = crate::crumbs::MainScope::enter(SCOPE_START);
    let root = DEFERRED_ROOT
        .get()
        .ok_or_else(|| "Chromium has no profile root to start in".to_string())?;
    let started = initialize(app, root);
    crate::boot_timeline::mark(crate::boot_timeline::Phase::ChromiumReady);
    started
}

fn initialize(app: &AppHandle, root_cache: &Path) -> Result<(), String> {
    if INITIALIZED.load(Ordering::Acquire) {
        return Ok(());
    }
    let framework = framework_path()?;
    if !LOADED.load(Ordering::Acquire) {
        return Err("CEF framework was not loaded before Tauri initialization".to_string());
    }
    macos_app::install()?;

    std::fs::create_dir_all(root_cache)
        .map_err(|error| format!("Chromium profile root를 만들지 못했습니다: {error}"))?;
    let root_cache = root_cache
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let helper = helper_path()?;
    let args = cef::args::Args::new();
    let scheduler = PumpScheduler::start(app.clone());
    let mut cef_app = ChromiumCefApp::new(scheduler.clone());
    let settings = Settings {
        no_sandbox: 0,
        browser_subprocess_path: CefString::from(helper.to_string_lossy().as_ref()),
        framework_dir_path: CefString::from(
            framework
                .parent()
                .unwrap_or(&framework)
                .to_string_lossy()
                .as_ref(),
        ),
        external_message_pump: 1,
        multi_threaded_message_loop: 0,
        windowless_rendering_enabled: 0,
        root_cache_path: CefString::from(root_cache.to_string_lossy().as_ref()),
        cache_path: CefString::from(root_cache.to_string_lossy().as_ref()),
        persist_session_cookies: 1,
        remote_debugging_port: 0,
        // Any program of this user can start the window with words of its own:
        // as Chromium's switches they open a debugging port or another proxy.
        command_line_args_disabled: 1,
        ..Default::default()
    };
    // The engine puts in a SIGCHLD handler that does nothing (measured
    // 2026-12-24; `disable_signal_handlers` does not stop it). tokio puts its
    // own in once, with its first child: after a folder panel and then this,
    // some panels closed unheard, and the window took them for still standing
    // for up to a quarter of an hour. So tokio's is given back — unless it was
    // not in yet: it may go in while the engine starts, and that one stays.
    // SAFETY: zeros are a valid `sigaction`, and the call only reads into it.
    let mut on_child_end: libc::sigaction = unsafe { std::mem::zeroed() };
    unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut on_child_end) };
    let started = cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut cef_app),
        std::ptr::null_mut(),
    );
    if on_child_end.sa_sigaction != libc::SIG_DFL {
        // SAFETY: the handler read above, written back.
        unsafe { libc::sigaction(libc::SIGCHLD, &on_child_end, std::ptr::null_mut()) };
    }
    if started != 1 {
        let _ = unload_library();
        scheduler.stop();
        return Err("CEF browser process initialization failed".to_string());
    }
    let _ = PUMP.set(scheduler);
    INITIALIZED.store(true, Ordering::Release);
    Ok(())
}

pub(crate) fn defer_exit(app: &AppHandle, code: i32) -> bool {
    if !INITIALIZED.load(Ordering::Acquire)
        || OPEN_BROWSERS.load(Ordering::Acquire) == 0
        || EXIT_PENDING.swap(true, Ordering::AcqRel)
    {
        return false;
    }
    let panes: Vec<NativePane> =
        PANES.with(|panes| panes.borrow_mut().drain().map(|(_, pane)| pane).collect());
    clear_live_panes();
    for mut pane in panes {
        pane.fail_pending("Chromium is shutting down");
        if let Some(host) = pane.browser.host() {
            host.close_browser(1);
        }
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(5);
        while OPEN_BROWSERS.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        app.exit(code);
    });
    true
}

pub(crate) fn shutdown() {
    if !INITIALIZED.swap(false, Ordering::AcqRel) {
        return;
    }
    let panes: Vec<NativePane> =
        PANES.with(|panes| panes.borrow_mut().drain().map(|(_, pane)| pane).collect());
    clear_live_panes();
    for mut pane in panes {
        pane.fail_pending("Chromium is shutting down");
        if let Some(host) = pane.browser.host() {
            host.close_browser(1);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while OPEN_BROWSERS.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
        objc2::rc::autoreleasepool(|_| cef::do_message_loop_work());
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(pump) = PUMP.get() {
        pump.stop();
    }
    let remaining = OPEN_BROWSERS.load(Ordering::Acquire);
    if remaining != 0 {
        eprintln!(
            "zerocode-shell: Chromium 종료 제한시간 안에 닫히지 않은 브라우저 {remaining}개; 안전을 위해 CEF를 언로드하지 않습니다"
        );
        return;
    }
    cef::shutdown();
    let _ = unload_library();
    LOADED.store(false, Ordering::Release);
}

#[derive(Clone)]
pub(crate) struct BrowserPane {
    app: AppHandle,
    label: String,
}

impl BrowserPane {
    pub(crate) fn new(app: &AppHandle, label: String) -> Self {
        Self {
            app: app.clone(),
            label,
        }
    }

    pub(crate) fn exists(&self) -> bool {
        live_panes()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(&self.label)
    }

    /// [`Self::exists`] for a caller already on the main thread, where a closed
    /// pane and a slow answer cannot be mistaken for each other.
    pub(crate) fn stands_here(&self) -> bool {
        PANES.with(|panes| panes.borrow().contains_key(&self.label))
    }

    pub(crate) fn eval(&self, script: impl Into<String>) -> Result<(), String> {
        let script = script.into();
        on_ui(&self.app, &self.label, move |pane| {
            let frame = pane
                .browser
                .main_frame()
                .ok_or_else(|| "Chromium main frame is unavailable".to_string())?;
            frame.execute_java_script(
                Some(&CefString::from(script.as_str())),
                Some(&CefString::from("zerocode://browser-eval")),
                1,
            );
            Ok(())
        })
    }

    pub(crate) fn eval_with_callback<F>(
        &self,
        script: impl Into<String>,
        callback: F,
    ) -> Result<(), String>
    where
        F: FnOnce(String) + Send + 'static,
    {
        let script = script.into();
        let callback: EvalCallback = Box::new(callback);
        let send = crate::computer_use::CodeEntrySend::current();
        let on_main = send.clone();
        on_ui(&self.app, &self.label, move |pane| {
            on_main.start()?;
            pane.devtools(
                "Runtime.evaluate",
                json!({
                    "expression": script,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": false
                }),
                Pending::Eval(callback),
            )
        })
        .map_err(|error| {
            if send.cancel() {
                crate::computer_use::ENDED_BEFORE_INPUT_REASON.to_string()
            } else {
                error
            }
        })
    }

    pub(crate) fn devtools_json<F>(
        &self,
        method: &'static str,
        params: Value,
        callback: F,
    ) -> Result<(), String>
    where
        F: FnOnce(String) + Send + 'static,
    {
        let callback: EvalCallback = Box::new(callback);
        on_ui(&self.app, &self.label, move |pane| {
            pane.devtools(method, params, Pending::Json(callback))
        })
    }

    /// Let the page run as one a person looks at, though its tab stands behind
    /// the window — its timers, its frames, the priority of its process — or
    /// let it go again. What Playwright asks of every page it drives; Chromium
    /// counts such a tab as one being captured
    /// (`EmulationHandler::SetFocusEmulationEnabled`). The priority follows only
    /// while `PMProcessPriorityPolicy` is off ([`CEF_DISABLED_FEATURES`]).
    ///
    /// Chromium holds back what a page would play until somebody has looked at
    /// it, and an awake page counts as looked at: until a person does, its
    /// sound is off.
    pub(crate) fn stay_awake(&self, awake: bool) -> Result<(), String> {
        on_ui(&self.app, &self.label, move |pane| {
            if !pane.seen.get()
                && let Some(host) = pane.browser.host()
            {
                host.set_audio_muted(1);
            }
            pane.devtools(
                "Emulation.setFocusEmulationEnabled",
                json!({ "enabled": awake }),
                Pending::Eval(Box::new(|_| {})),
            )
        })
    }

    pub(crate) fn navigate_known(
        &self,
        url: tauri::Url,
        number: u64,
        check: crate::browser_workspace::EvidenceCheck,
    ) -> Result<(), crate::cmd::browser::BrowserRefusal> {
        if !browsable_target(&url) {
            crate::cmd::browser::navigation_withdrawn(
                &self.app.state::<AppState>(),
                &self.label,
                number,
            );
            return Err(crate::cmd::browser::BrowserRefusal::Unsent(
                "허용되지 않은 브라우저 주소입니다".to_string(),
            ));
        }
        on_ui(&self.app, &self.label, move |pane| {
            Ok(pane.send_navigation(url.as_str(), number, &check))
        })
        .map_err(crate::cmd::browser::BrowserRefusal::Sent)?
    }

    pub(crate) fn settle_navigation(&self) -> Result<crate::NavProof, String> {
        on_ui(&self.app, &self.label, |pane| {
            let loading = pane.browser.is_loading() == 1;
            Ok(crate::cmd::browser::navigation_settled(
                &pane.app.state::<AppState>(),
                &pane.label,
                loading,
            ))
        })
    }

    pub(crate) fn navigate_after_cookies(
        &self,
        slot: StagingSlot,
        cookies: Vec<StagedCookie>,
        url: tauri::Url,
        number: u64,
    ) -> Result<(), String> {
        if cookies.is_empty() {
            return self
                .navigate_known(url, number, Default::default())
                .map_err(String::from);
        }
        // 저장소가 몇 번을 물어도 같은 답을 줄 쿠키는 시도하지 않는다 —
        // 버린 수는 마지막 주입 결과에 함께 적힌다.
        let (cookies, dropped) =
            browser_cookie_import::keep_acceptable(cookies, browser_cookie_import::now_unix());
        if cookies.is_empty() {
            // 앉힐 것이 하나도 남지 않았다 — 붙들고 있어도 다음 판이 받을
            // 답은 같다.
            let settled = browser_cookie_import::settle_staging(
                &slot,
                &[],
                &[],
                dropped,
                true,
                browser_cookie_import::now_unix(),
            );
            crate::note_window_event(
                self.app.state::<AppState>().local_data_root(),
                &settled.log_line(slot.profile_id()),
            );
            return self
                .navigate_known(url, number, Default::default())
                .map_err(String::from);
        }
        let app = self.app.clone();
        let label = self.label.clone();
        on_ui(&self.app, &self.label, move |pane| {
            let manager = pane
                .request_context
                .cookie_manager(None)
                .ok_or_else(|| "Chromium cookie manager is unavailable".to_string())?;
            let batch = Arc::new(CookieBatch {
                remaining: AtomicUsize::new(cookies.len()),
                outcomes: Mutex::new(vec![SetOutcome::Unsent; cookies.len()]),
                flushed: AtomicBool::new(true),
                cookies,
                dropped,
                app,
                label,
                url,
                number,
                slot,
            });
            for (index, staged) in batch.cookies.iter().enumerate() {
                // 콜백이 답 없이 놓여도 이 쿠키는 한 번 센다(`CookieReply`).
                let owner = batch.clone();
                let reply = Arc::new(CookieReply::new(move |outcome| {
                    owner.finished(index, outcome);
                }));
                // 주소를 지을 수 없는 쿠키는 저장소에 물을 것도 없이 받지 않은 것이다.
                let Ok(address) = cookie_url(staged) else {
                    reply.give(SetOutcome::Refused);
                    continue;
                };
                let cookie = cef_cookie(staged);
                let mut callback = CookieSetCallback::new(reply.clone());
                if manager.set_cookie(
                    Some(&CefString::from(address.as_str())),
                    Some(&cookie),
                    Some(&mut callback),
                ) != 1
                {
                    reply.give(SetOutcome::Unsent);
                }
            }
            Ok(())
        })
    }

    pub(crate) fn reload(&self) -> Result<(), String> {
        on_ui(&self.app, &self.label, |pane| {
            pane.browser.reload();
            Ok(())
        })
    }

    pub(crate) fn stop(&self) -> Result<(), String> {
        on_ui(&self.app, &self.label, |pane| {
            pane.browser.stop_load();
            Ok(())
        })
    }

    pub(crate) fn go_back(&self) -> Result<(), String> {
        on_ui(&self.app, &self.label, |pane| {
            pane.browser.go_back();
            Ok(())
        })
    }

    pub(crate) fn go_forward(&self) -> Result<(), String> {
        on_ui(&self.app, &self.label, |pane| {
            pane.browser.go_forward();
            Ok(())
        })
    }

    pub(crate) fn set_zoom(&self, factor: f64) -> Result<(), String> {
        let level = zoom_level(factor)?;
        on_ui(&self.app, &self.label, move |pane| {
            pane.browser
                .host()
                .ok_or_else(|| "Chromium browser host is unavailable".to_string())?
                .set_zoom_level(level);
            Ok(())
        })
    }

    pub(crate) fn toggle_devtools(&self) -> Result<(), String> {
        on_ui(&self.app, &self.label, |pane| {
            let host = pane
                .browser
                .host()
                .ok_or_else(|| "Chromium browser host is unavailable".to_string())?;
            if host.has_dev_tools() == 1 {
                host.close_dev_tools();
            } else {
                let mut client = BrowserDevToolsClient::new();
                host.show_dev_tools(None, Some(&mut client), None, None);
            }
            Ok(())
        })
    }

    /// Place the pane where the window says, shown only as its tab's state
    /// allows at this very operation: for the person's hand, or — when they
    /// watch it (`watch`, the shield's dress) — for their eyes only, under the
    /// shield (t-66513). Only a pane in their hands keeps the keyboard.
    pub(crate) fn place(
        &self,
        bounds: [f64; 4],
        shown: bool,
        watch: Option<shield::Dress>,
        revision: Option<u64>,
        main_webview: tauri::Webview,
    ) -> Result<(), String> {
        let app = self.app.clone();
        let label = self.label.clone();
        on_ui(&self.app, &self.label, move |pane| {
            let view = pane.native_view()?;
            let owned = unsafe { crate::browser_runtime::browser_view_owns_first_responder(view) };
            pane.set_hidden(true)?;
            let mut displayed = None;
            let watching = watch.is_some();
            let result = app
                .state::<AppState>()
                .shell_runtime()
                .browser_workspaces
                .with_placement(&label, revision, watching, |placement| {
                    let mut stage = Staged {
                        pane,
                        dress: watch.as_ref(),
                    };
                    if crate::browser_workspace::stage_pane(&mut stage, placement, bounds, shown)? {
                        displayed = Some(placement);
                    } else if shown {
                        return Err(
                            "workspace_paused: 직접 조작은 제어권 전환 후 가능합니다".to_string()
                        );
                    }
                    Ok(())
                });
            if (displayed != Some(crate::browser_workspace::Placement::Control) || result.is_err())
                && owned
            {
                let _ = main_webview.set_focus();
            }
            result
        })
    }

    pub(crate) fn hide(&self, main_webview: tauri::Webview) -> Result<(), String> {
        on_ui(&self.app, &self.label, move |pane| {
            let view = pane.native_view()?;
            let owned = unsafe { crate::browser_runtime::browser_view_owns_first_responder(view) };
            pane.set_hidden(true)?;
            pane.shield.lower();
            if owned {
                let _ = main_webview.set_focus();
            }
            Ok(())
        })
    }

    /// The agent pressed in this pane (t-66513): the shield moves its mark to
    /// the pressed element's centre — a hop to the main thread nobody waits
    /// for, so a press never waits on a drawing.
    pub(crate) fn mark_press(&self, rect: [f64; 4], dpr: f64) {
        let label = self.label.clone();
        let _ = self.app.run_on_main_thread(move || {
            let _scope = crate::crumbs::MainScope::enter(SCOPE_OPERATION);
            PANES.with(|panes| {
                if let Ok(mut panes) = panes.try_borrow_mut()
                    && let Some(pane) = panes.get_mut(&label)
                {
                    pane.shield.pressed(rect, dpr);
                }
            });
        });
    }

    pub(crate) fn close(&self) -> Result<(), String> {
        self.close_after(|_| ())
    }

    /// [`Self::close`], handing back what `look` read of the pane on the main
    /// thread just before it went: a failed birth's last sight (t-169218).
    fn close_after<T: Send + 'static>(
        &self,
        look: impl FnOnce(&NativePane) -> T + Send + 'static,
    ) -> Result<T, String> {
        let label = self.label.clone();
        run_ui(&self.app, move || {
            let mut pane = PANES.with(|panes| panes.borrow_mut().remove(&label));
            unmark_pane_live(&label);
            let Some(mut pane) = pane.take() else {
                return Err("브라우저 판이 이미 닫혔습니다".to_string());
            };
            let seen = look(&pane);
            pane.fail_pending("Chromium pane was closed");
            take_down(&mut Going {
                app: &pane.app,
                browser: &pane.browser,
            })?;
            Ok(seen)
        })
    }

    pub(crate) fn snapshot_png<F>(
        &self,
        check: crate::browser_workspace::EvidenceCheck,
        callback: F,
    ) -> Result<(), String>
    where
        F: FnOnce(Result<Vec<u8>, String>) + Send + 'static,
    {
        let callback: SnapshotCallback = Box::new(callback);
        on_ui(&self.app, &self.label, move |pane| {
            check.start(|| {
                pane.devtools(
                    "Page.captureScreenshot",
                    json!({"format": "png", "fromSurface": true, "captureBeyondViewport": false}),
                    Pending::Snapshot(callback),
                )
            })
        })
    }
}

/// The native moves that take a Chromium pane down (t-175865); the tests
/// stand a fake here to pin their order ([`take_down`]).
trait TakeDown {
    /// Give the keyboard back to the window, if the pane's view holds it.
    fn hand_keys_back(&mut self);
    /// Hide the pane's view.
    fn hide(&mut self) -> Result<(), String>;
    /// Ask Chromium to close the browser.
    fn close(&mut self) -> Result<(), String>;
}

/// A pane's browser on its way down, and the app whose window takes the keys
/// back.
struct Going<'a> {
    app: &'a AppHandle,
    browser: &'a Browser,
}

impl TakeDown for Going<'_> {
    fn hand_keys_back(&mut self) {
        return_keys(self.app, self.browser);
    }

    fn hide(&mut self) -> Result<(), String> {
        set_browser_hidden(self.browser, true)
    }

    fn close(&mut self) -> Result<(), String> {
        self.browser
            .host()
            .ok_or_else(|| "Chromium browser host is unavailable".to_string())?
            .close_browser(1);
        Ok(())
    }
}

/// Hides a pane, then asks Chromium to close it (t-175865). Chromium can
/// take minutes over the close of a pane whose birth failed — on 2026-12-12
/// one closed at its document's timeout heard its close 8 min 41 s later —
/// and until the close comes (`do_close` takes the view away) the view stands
/// where it was born, white, over whatever the window shows there. A view
/// that is already gone does not hold the close back. A view that holds the
/// keyboard gives it back to the window before it goes out of sight, as
/// `BrowserPane::hide` asks before it hides (t-176431).
fn take_down(pane: &mut impl TakeDown) -> Result<(), String> {
    pane.hand_keys_back();
    let _ = pane.hide();
    pane.close()
}

fn zoom_level(factor: f64) -> Result<f64, String> {
    if !factor.is_finite() || factor <= 0.0 {
        return Err("브라우저 확대 비율이 올바르지 않습니다".to_string());
    }
    Ok(factor.log(1.2))
}

struct CookieBatch {
    remaining: AtomicUsize,
    /// 쿠키마다 저장소가 준 답 — `cookies`와 같은 차례.
    outcomes: Mutex<Vec<SetOutcome>>,
    /// 저장소가 디스크에 쓰겠다고 답했는가.
    flushed: AtomicBool,
    cookies: Vec<StagedCookie>,
    dropped: Dropped,
    app: AppHandle,
    label: String,
    url: tauri::Url,
    number: u64,
    slot: StagingSlot,
}

impl CookieBatch {
    fn finished(self: &Arc<Self>, index: usize, outcome: SetOutcome) {
        if let Ok(mut outcomes) = self.outcomes.lock()
            && let Some(slot) = outcomes.get_mut(index)
        {
            *slot = outcome;
        }
        if self.remaining.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        let batch = self.clone();
        let app = self.app.clone();
        let _ = app.run_on_main_thread(move || {
            let _scope = crate::crumbs::MainScope::enter(SCOPE_COOKIES);
            let manager = PANES.with(|panes| {
                panes
                    .borrow()
                    .get(&batch.label)
                    .and_then(|pane| pane.request_context.cookie_manager(None))
            });
            let Some(manager) = manager else {
                // 주입이 도는 사이 판이 닫혔다. 받은 쿠키가 디스크에 쓰였는지
                // 알 수 없으니 받지 않은 것과 같이 다시 시도하도록 남기고,
                // 결과는 로그에 한 줄 적는다.
                batch.flushed.store(false, Ordering::Release);
                batch.finish_navigation();
                return;
            };
            let mut callback = CookieFlushCallback::new(batch.clone());
            if manager.flush_store(Some(&mut callback)) != 1 {
                batch.flushed.store(false, Ordering::Release);
                batch.finish_navigation();
            }
        });
    }

    fn finish_navigation(self: &Arc<Self>) {
        let batch = self.clone();
        let app = self.app.clone();
        let _ = app.run_on_main_thread(move || {
            // 받은 것과 받지 않은 것은 스테이징에서 빠지고, 저장소에 닿지
            // 못한 것만 다음 판을 기다린다(`settle_staging`).
            let outcomes = batch
                .outcomes
                .lock()
                .map(|outcomes| outcomes.clone())
                .unwrap_or_default();
            let settled = browser_cookie_import::settle_staging(
                &batch.slot,
                &batch.cookies,
                &outcomes,
                batch.dropped,
                batch.flushed.load(Ordering::Acquire),
                browser_cookie_import::now_unix(),
            );
            let state = batch.app.state::<AppState>();
            crate::note_window_event(
                state.local_data_root(),
                &settled.log_line(batch.slot.profile_id()),
            );
            let apply = &settled.apply;
            let counts = json!({
                "label": batch.label,
                "profile": batch.slot.profile_id(),
                "applied": apply.applied,
                "refused": apply.refused,
                "retained": apply.retained,
                "dropped": apply.dropped,
            });
            let _ = batch
                .app
                .emit_to("main", "browser:cookie-import-applied", counts.clone());
            if apply.refused + apply.retained > 0 {
                let mut said = counts;
                said["message"] = json!(format!(
                    "가져온 쿠키 {}개를 적용했습니다. {}개는 Chromium이 받지 않았고 {}개는 다음에 다시 시도합니다. 받지 않은 쿠키의 이름은 창 로그에 적었습니다.",
                    apply.applied, apply.refused, apply.retained
                ));
                let _ = batch
                    .app
                    .emit_to("main", "browser:cookie-import-error", said);
            }
            let result: Result<(), String> = PANES.with(|panes| {
                let mut panes = panes.borrow_mut();
                let pane = panes
                    .get_mut(&batch.label)
                    .ok_or_else(|| "cookie import finished after pane close".to_string())?;
                pane.send_navigation(batch.url.as_str(), batch.number, &Default::default())
                    .map_err(String::from)
            });
            if let Err(error) = result {
                eprintln!("zerocode-shell: Chromium cookie-first navigation failed: {error}");
            }
        });
    }
}

wrap_completion_callback! {
    struct CookieFlushCallback {
        batch: Arc<CookieBatch>,
    }
    impl CompletionCallback {
        fn on_complete(&self) {
            self.batch.finish_navigation();
        }
    }
}

wrap_set_cookie_callback! {
    struct CookieSetCallback {
        reply: Arc<CookieReply>,
    }
    impl SetCookieCallback {
        fn on_complete(&self, success: i32) {
            let outcome = if success == 1 {
                SetOutcome::Seated
            } else {
                SetOutcome::Refused
            };
            self.reply.give(outcome);
        }
    }
}

fn cookie_url(cookie: &StagedCookie) -> Result<String, String> {
    if cookie.url.starts_with("http://") || cookie.url.starts_with("https://") {
        return Ok(cookie.url.clone());
    }
    let domain = cookie.domain.trim().trim_start_matches('.');
    if domain.is_empty() {
        return Err("가져온 쿠키에 URL과 도메인이 없습니다".to_string());
    }
    let scheme = if cookie.secure { "https" } else { "http" };
    Ok(format!("{scheme}://{domain}/"))
}

fn cef_cookie(cookie: &StagedCookie) -> Cookie {
    let expires = cookie.expires_unix.map(|seconds| Basetime {
        val: seconds
            .saturating_mul(1_000_000)
            .saturating_add(11_644_473_600_000_000),
    });
    Cookie {
        name: CefString::from(cookie.name.as_str()),
        value: CefString::from(cookie.value.as_str()),
        // 호스트 전용 쿠키는 Domain 없이 — 서 있으면 CEF가 하위 도메인
        // 쿠키로 넓히고, `__Host-` 쿠키는 거절한다.
        domain: CefString::from(browser_cookie_import::domain_attribute(cookie)),
        path: CefString::from(if cookie.path.is_empty() {
            "/"
        } else {
            &cookie.path
        }),
        secure: cookie.secure as i32,
        httponly: cookie.http_only as i32,
        has_expires: expires.is_some() as i32,
        expires: expires.unwrap_or_default(),
        same_site: match cookie.same_site.unwrap_or(SameSite::Unspecified) {
            SameSite::Unspecified => CookieSameSite::UNSPECIFIED,
            SameSite::NoRestriction => CookieSameSite::NO_RESTRICTION,
            SameSite::Lax => CookieSameSite::LAX_MODE,
            SameSite::Strict => CookieSameSite::STRICT_MODE,
        },
        priority: CookiePriority::MEDIUM,
        ..Default::default()
    }
}

type EvalCallback = Box<dyn FnOnce(String) + Send>;
type NavigationCallback = Box<dyn FnOnce(crate::NavAnswer)>;
type Navigations = Rc<RefCell<NavigationReply>>;
type SnapshotCallback = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

#[derive(Default)]
struct NavigationReply {
    pending: Option<(i32, NavigationCallback)>,
}

impl NavigationReply {
    fn insert(&mut self, message_id: i32, callback: NavigationCallback) {
        self.pending = Some((message_id, callback));
    }

    fn remove(&mut self, message_id: &i32) -> Option<NavigationCallback> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending_id, _)| pending_id == message_id)
        {
            self.pending.take().map(|(_, callback)| callback)
        } else {
            None
        }
    }
}

enum Pending {
    Eval(EvalCallback),
    Json(EvalCallback),
    Snapshot(SnapshotCallback),
    /// A birth's initialization answer, with what the pane was as it came.
    Ready(std::sync::mpsc::Sender<Result<Option<Sight>, String>>),
}

impl Pending {
    fn fail(self, reason: &str) {
        match self {
            Self::Eval(callback) | Self::Json(callback) => callback("null".to_string()),
            Self::Snapshot(callback) => callback(Err(reason.to_string())),
            Self::Ready(callback) => {
                let _ = callback.send(Err(reason.to_string()));
            }
        }
    }
}

struct PendingCall {
    deadline: Instant,
    timeout: tauri::async_runtime::JoinHandle<()>,
    action: Pending,
}

struct NativePane {
    app: AppHandle,
    label: String,
    browser: Browser,
    request_context: RequestContext,
    /// The agent the pane wears, which a popup it opens inherits.
    user_agent: Option<String>,
    _observer: Registration,
    pending: Rc<RefCell<HashMap<i32, PendingCall>>>,
    navigations: Navigations,
    /// The view the window stands over the pane while the person watches it
    /// (t-66513); it goes with the pane.
    shield: shield::Shield,
    /// Whether anybody has looked at it yet ([`BrowserPane::stay_awake`]).
    seen: Cell<bool>,
}

/// A Chromium pane's native moves for one placement (t-66513), in the order
/// `stage_pane` makes them.
struct Staged<'a> {
    pane: &'a mut NativePane,
    dress: Option<&'a shield::Dress>,
}

impl crate::browser_workspace::PaneStage for Staged<'_> {
    fn bounds(&mut self, bounds: [f64; 4]) -> Result<(), String> {
        self.pane
            .set_bounds(bounds[0], bounds[1], bounds[2], bounds[3])
    }

    fn shield(&mut self, raised: bool) -> Result<(), String> {
        let dress = match (raised, self.dress) {
            (false, _) => {
                self.pane.shield.lower();
                return Ok(());
            }
            (true, Some(dress)) => dress,
            (true, None) => return Err(crate::cmd::browser::WATCH_UNSUPPORTED.to_string()),
        };
        let view = self.pane.native_view()?;
        // SAFETY: the pane's native view is a live NSView on this, the main,
        // thread for the length of this operation.
        let view = unsafe { &*view.cast::<objc2_app_kit::NSView>() };
        self.pane.shield.raise(view, dress)
    }

    fn show(&mut self) -> Result<(), String> {
        self.pane.set_hidden(false)
    }
}

impl NativePane {
    fn send_navigation(
        &mut self,
        url: &str,
        number: u64,
        check: &crate::browser_workspace::EvidenceCheck,
    ) -> Result<(), crate::cmd::browser::BrowserRefusal> {
        let app = self.app.clone();
        let label = self.label.clone();
        let state = app.state::<AppState>();
        let id = NEXT_DEVTOOLS_ID.fetch_add(1, Ordering::Relaxed);
        let prepared = serde_json::to_vec(
            &json!({"id": id, "method": "Page.navigate", "params": {"url": url}}),
        )
        .map_err(|error| error.to_string())
        .and_then(|message| {
            self.browser
                .host()
                .map(|host| (host, message))
                .ok_or_else(|| "Chromium browser host is unavailable".to_string())
        });
        let sent = prepared.and_then(|(host, message)| {
            check.start(|| {
                if !crate::cmd::browser::navigation_sent(&state, &label, number) {
                    return Err(crate::cmd::browser::NAVIGATION_SUPERSEDED.to_string());
                }
                let answer_app = app.clone();
                let answer_label = label.clone();
                self.navigations.borrow_mut().insert(
                    id,
                    Box::new(move |answer| {
                        crate::cmd::browser::navigation_answered(
                            &answer_app.state::<AppState>(),
                            &answer_label,
                            number,
                            answer,
                        );
                    }),
                );
                if host.send_dev_tools_message(Some(&message)) != 1 {
                    self.navigations.borrow_mut().remove(&id);
                    crate::cmd::browser::navigation_answered(
                        &state,
                        &label,
                        number,
                        crate::NavAnswer::Resolved,
                    );
                    return Err("Chromium DevTools method was rejected: Page.navigate".to_string());
                }
                Ok(())
            })
        });
        sent.map_err(|why| {
            crate::cmd::browser::navigation_withdrawn(&state, &label, number);
            crate::cmd::browser::BrowserRefusal::Unsent(why)
        })
    }

    fn devtools(&mut self, method: &str, params: Value, pending: Pending) -> Result<(), String> {
        let id = NEXT_DEVTOOLS_ID.fetch_add(1, Ordering::Relaxed);
        let message = serde_json::to_vec(&json!({"id": id, "method": method, "params": params}))
            .map_err(|error| error.to_string())?;
        self.expire_pending();
        let app = self.app.clone();
        let label = self.label.clone();
        let timeout = tauri::async_runtime::spawn(async move {
            tokio::time::sleep(DEVTOOLS_DEADLINE).await;
            let _ = app.run_on_main_thread(move || {
                let call = PANES.with(|panes| {
                    panes
                        .borrow()
                        .get(&label)
                        .and_then(|pane| pane.pending.borrow_mut().remove(&id))
                });
                if let Some(call) = call {
                    call.action.fail("Chromium renderer callback timed out");
                }
            });
        });
        self.pending.borrow_mut().insert(
            id,
            PendingCall {
                deadline: Instant::now() + DEVTOOLS_DEADLINE,
                timeout,
                action: pending,
            },
        );
        let sent = self
            .browser
            .host()
            .ok_or_else(|| "Chromium browser host is unavailable".to_string())?
            .send_dev_tools_message(Some(&message));
        if sent != 1 {
            if let Some(call) = self.pending.borrow_mut().remove(&id) {
                call.timeout.abort();
                call.action
                    .fail(&format!("Chromium DevTools method was rejected: {method}"));
            }
            return Err(format!("Chromium DevTools method was rejected: {method}"));
        }
        Ok(())
    }

    fn expire_pending(&mut self) {
        let now = Instant::now();
        let expired: Vec<PendingCall> = {
            let mut pending = self.pending.borrow_mut();
            let ids: Vec<i32> = pending
                .iter()
                .filter_map(|(id, call)| (call.deadline <= now).then_some(*id))
                .collect();
            ids.into_iter()
                .filter_map(|id| pending.remove(&id))
                .collect()
        };
        for call in expired {
            call.timeout.abort();
            call.action.fail("Chromium renderer callback timed out");
        }
    }

    fn fail_pending(&mut self, reason: &str) {
        let calls: Vec<PendingCall> = self
            .pending
            .borrow_mut()
            .drain()
            .map(|(_, call)| call)
            .collect();
        for call in calls {
            call.timeout.abort();
            call.action.fail(reason);
        }
    }

    fn set_bounds(&self, x: f64, y: f64, width: f64, height: f64) -> Result<(), String> {
        let view = self.native_view()?;
        unsafe {
            let parent: *mut objc2::runtime::AnyObject = objc2::msg_send![view, superview];
            if parent.is_null() {
                return Err("Chromium parent view is unavailable".to_string());
            }
            let flipped: bool = objc2::msg_send![parent, isFlipped];
            let bounds: objc2_foundation::NSRect = objc2::msg_send![parent, bounds];
            let y = if flipped {
                y
            } else {
                bounds.size.height - y - height.max(1.0)
            };
            let frame = objc2_foundation::NSRect::new(
                objc2_foundation::NSPoint::new(x, y),
                objc2_foundation::NSSize::new(width.max(1.0), height.max(1.0)),
            );
            let _: () = objc2::msg_send![view, setFrame: frame];
        }
        Ok(())
    }

    fn set_hidden(&self, hidden: bool) -> Result<(), String> {
        set_browser_hidden(&self.browser, hidden)?;
        if !hidden
            && !self.seen.replace(true)
            && let Some(host) = self.browser.host()
        {
            host.set_audio_muted(0);
        }
        Ok(())
    }

    fn native_view(&self) -> Result<*mut objc2::runtime::AnyObject, String> {
        browser_view(&self.browser)
    }
}

/// A browser's NSView, while Chromium has one.
fn browser_view(browser: &Browser) -> Result<*mut objc2::runtime::AnyObject, String> {
    let handle = browser
        .host()
        .ok_or_else(|| "Chromium browser host is unavailable".to_string())?
        .window_handle();
    if handle.is_null() {
        Err("Chromium NSView is unavailable".to_string())
    } else {
        Ok(handle.cast())
    }
}

fn set_browser_hidden(browser: &Browser, hidden: bool) -> Result<(), String> {
    let view = browser_view(browser)?;
    // SAFETY: CEF calls and runs pane operations on its UI thread, which is
    // the main thread, and a live browser's view is live.
    unsafe {
        let _: () = objc2::msg_send![view, setHidden: hidden];
    }
    Ok(())
}

/// Gives the keyboard back to the window when the browser's view holds it:
/// keys left with a view that goes reach nothing until the next click.
fn return_keys(app: &AppHandle, browser: &Browser) {
    let owned = browser_view(browser).is_ok_and(|view| unsafe {
        crate::browser_runtime::browser_view_owns_first_responder(view)
    });
    if owned && let Some(main) = app.get_webview("main") {
        let _ = main.set_focus();
    }
}

thread_local! {
    static PANES: RefCell<HashMap<String, NativePane>> = RefCell::new(HashMap::new());
}

pub(crate) struct CreatePane {
    pub(crate) app: AppHandle,
    pub(crate) label: String,
    pub(crate) profile_cache: Option<PathBuf>,
    pub(crate) user_agent: Option<String>,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) hidden: bool,
    pub(crate) initialization_scripts: Vec<String>,
}

/// A newly attached DevTools session starts with the Page domain disabled.
/// Without enabling it, script registration succeeds but document-start
/// scripts never run. The acknowledgement count and dispatch share this plan.
fn initialization_commands(
    scripts: &[String],
    user_agent: Option<&str>,
) -> Vec<(&'static str, Value)> {
    let mut commands = vec![("Page.enable", json!({}))];
    commands.extend(scripts.iter().map(|source| {
        (
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": source }),
        )
    }));
    if let Some(agent) = user_agent {
        commands.push((
            "Network.setUserAgentOverride",
            json!({ "userAgent": agent }),
        ));
    }
    commands
}

/// What Chromium reads of a pane to rank its renderer (Chromium 152
/// `web_contents_view_cocoa.mm:525-528`): whether the pane's view counts as
/// hidden (marked hidden, under a hidden view, or in no window), whether its
/// window is occluded, and whether the app is in front (t-169218).
#[derive(Clone, Copy, Debug)]
struct Sight {
    hidden: bool,
    occluded: bool,
    active: bool,
}

impl Sight {
    /// What the main thread sees of `view`, a pane's own view or the one it
    /// is about to be born into marked `hidden`.
    ///
    /// # Safety
    /// `view` is a live `NSView` and this runs on the main thread.
    unsafe fn of(view: *mut objc2::runtime::AnyObject, hidden: bool) -> Self {
        use objc2_app_kit::NSWindowOcclusionState;
        let window: *mut objc2::runtime::AnyObject = unsafe { objc2::msg_send![view, window] };
        let under_hidden: bool = unsafe { objc2::msg_send![view, isHiddenOrHasHiddenAncestor] };
        let occluded = window.is_null() || {
            let state: NSWindowOcclusionState = unsafe { objc2::msg_send![window, occlusionState] };
            !state.contains(NSWindowOcclusionState::Visible)
        };
        Self {
            hidden: hidden || under_hidden || window.is_null(),
            occluded,
            active: crate::pick_runtime::current_app_is_active(),
        }
    }

    /// What the main thread sees of `browser`'s pane, while it has a view.
    fn of_browser(browser: &Browser) -> Option<Self> {
        let view = browser.host()?.window_handle();
        // SAFETY: CEF calls and runs pane operations on its UI thread, which is
        // the main thread, and a live browser's view is live.
        (!view.is_null()).then(|| unsafe { Self::of(view.cast(), false) })
    }
}

/// One value the kernel names, read without a subprocess.
fn sysctl<T: Copy>(name: &std::ffi::CStr) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let mut size = std::mem::size_of::<T>();
    // SAFETY: the kernel writes at most `size` bytes into `value`.
    let answered = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    // SAFETY: read only when the kernel wrote the whole value.
    (answered == 0 && size == std::mem::size_of::<T>()).then(|| unsafe { value.assume_init() })
}

/// The machine as a birth ends (t-169218), or as a hang is seen: the one-minute
/// load average, the kernel's memory pressure level (1 normal, 2 warn, 4
/// critical) and the swap in use. A value the machine does not give reads `-`.
pub(crate) fn machine() -> String {
    let load =
        crate::orchestration::desk::load_average().map(|load| format!("{:.1}", load.one_minute));
    let pressure = sysctl::<libc::c_int>(c"kern.memorystatus_vm_pressure_level")
        .map(|level| level.to_string());
    let swap = sysctl::<libc::xsw_usage>(c"vm.swapusage")
        .map(|swap| format!("{} MB", swap.xsu_used / (1024 * 1024)));
    format!(
        "load {} pressure {} swap {}",
        load.as_deref().unwrap_or("-"),
        pressure.as_deref().unwrap_or("-"),
        swap.as_deref().unwrap_or("-"),
    )
}

/// One pane's birth, timed step by step (t-169015). A birth that fails says
/// its steps on the window's log line, so the next failure names the step it
/// stood in: `ui` (the main thread ran the create call), `profile` (CEF built
/// the browser), each initialization answer in turn, and `close` after a
/// failure. Beside them it says what the main thread saw as the birth began
/// and as it ended — at its last answer, or at the close of a birth that
/// failed (t-169218).
struct BirthClock {
    born: Instant,
    mark: Instant,
    asked: usize,
    answered: usize,
    steps: Vec<String>,
    began: Option<Sight>,
    ended: Option<Sight>,
}

impl BirthClock {
    fn new(asked: usize) -> Self {
        Self::since(Instant::now(), asked)
    }

    /// A clock whose birth began at `born`.
    fn since(born: Instant, asked: usize) -> Self {
        Self {
            born,
            mark: born,
            asked,
            answered: 0,
            steps: Vec::new(),
            began: None,
            ended: None,
        }
    }

    /// The step that just ended, with the ms since the one before it.
    fn step(&mut self, name: impl std::fmt::Display) {
        let ms = self.mark.elapsed().as_millis();
        self.steps.push(format!("{name} {ms} ms"));
        self.mark = Instant::now();
    }

    /// The answers that came and the ms of each step.
    fn account(&self) -> String {
        format!(
            "answers {}/{}; {}",
            self.answered,
            self.asked,
            self.steps.join(", ")
        )
    }

    /// What the window and the machine were: each of the pane's three as the
    /// birth began → as it ended (`0`, `1`, or `-` where the main thread did
    /// not get to read it), then the machine now.
    fn seen(&self) -> String {
        let bit = |sight: Option<Sight>, pick: fn(Sight) -> bool| match sight.map(pick) {
            Some(true) => "1",
            Some(false) => "0",
            None => "-",
        };
        let pair = |pick: fn(Sight) -> bool| {
            format!("{}→{}", bit(self.began, pick), bit(self.ended, pick))
        };
        format!(
            "hidden {} occluded {} active {} {}",
            pair(|sight| sight.hidden),
            pair(|sight| sight.occluded),
            pair(|sight| sight.active),
            machine()
        )
    }

    fn fail(&self, error: String) -> BirthFailure {
        BirthFailure {
            error,
            steps: self.account(),
            seen: self.seen(),
        }
    }
}

/// A pane that was not born: the error the window shows, and the timed steps
/// and what was seen, which only the window's log line says.
pub(crate) struct BirthFailure {
    pub(crate) error: String,
    pub(crate) steps: String,
    seen: String,
}

impl BirthFailure {
    /// The window's log line for this failure.
    pub(crate) fn line(&self, label: &str) -> String {
        format!(
            "Chromium pane {label} creation failed: {} ({}; {})",
            self.error, self.steps, self.seen
        )
    }
}

/// Past this a birth that stood is written down too (t-169218): failures are
/// rare, and a birth slowed by the same cause is likelier.
const SLOW_BIRTH: Duration = Duration::from_secs(2);

/// One line on the window's log, in the failure line's shape, for a birth that
/// stood but took longer than [`SLOW_BIRTH`]; a quicker one writes nothing.
fn note_slow_birth(local_data_root: &Path, label: &str, clock: &BirthClock) {
    if clock.mark.duration_since(clock.born) > SLOW_BIRTH {
        crate::note_window_event(
            local_data_root,
            &format!(
                "Chromium pane {label} slow birth: ({}; {})",
                clock.account(),
                clock.seen()
            ),
        );
    }
}

/// The initialization answers a birth asked for, all within `wait`, each one
/// a step on `clock`; the last answer's word comes back.
fn await_answers<T>(
    clock: &mut BirthClock,
    answers: &std::sync::mpsc::Receiver<Result<T, String>>,
    wait: Duration,
) -> Result<Option<T>, String> {
    let deadline = Instant::now() + wait;
    let mut last = None;
    while clock.answered < clock.asked {
        let answer = answers
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| "Chromium document initialization timed out".to_string())
            .and_then(|answer| answer);
        clock.step(format_args!("answer {}", clock.answered + 1));
        last = Some(answer?);
        clock.answered += 1;
    }
    Ok(last)
}

pub(crate) fn create_pane(options: CreatePane) -> Result<BrowserPane, BirthFailure> {
    let mut clock = BirthClock::new(
        initialization_commands(
            &options.initialization_scripts,
            options.user_agent.as_deref(),
        )
        .len(),
    );
    // Renderer initialization acknowledgements need the main loop to remain free.
    if crate::crumbs::is_main_thread() {
        return Err(
            clock.fail("Chromium pane creation must be requested off the UI thread".to_string())
        );
    }
    let app = options.app.clone();
    let label = options.label.clone();
    let (ready, acknowledgements) = std::sync::mpsc::channel();
    let (created, creation) = std::sync::mpsc::channel();
    let begun = run_ui(&app, move || begin_create_pane(options, ready, created));
    clock.step("ui");
    clock.began = Some(begun.map_err(|error| clock.fail(error))?);
    let born = creation
        .recv_timeout(UI_WAIT)
        .map_err(|_| "Chromium profile initialization timed out".to_string())
        .and_then(|pane| pane);
    clock.step("profile");
    let pane = born.map_err(|error| clock.fail(error))?;
    match await_answers(&mut clock, &acknowledgements, UI_WAIT) {
        Ok(last) => clock.ended = last.flatten(),
        Err(error) => {
            clock.ended = pane
                .close_after(|pane| Sight::of_browser(&pane.browser))
                .ok()
                .flatten();
            clock.step("close");
            return Err(clock.fail(error));
        }
    }
    note_slow_birth(app.state::<AppState>().local_data_root(), &label, &clock);
    Ok(pane)
}

/// Where a popup stands until the window places it, hidden. An agent's stays so
/// at this size, which is why it is the size an agent's own tab is born at
/// (`AGENT_PAGE_SIZE`, ui/shell-browser.js).
const POPUP_BIRTH_SEAT: Rect = Rect {
    x: 0,
    y: 0,
    width: 1280,
    height: 800,
};

/// What a popup carries from `on_before_popup` to its own `on_after_created`.
struct PopupBirth {
    admitted: crate::cmd::browser::AdmittedPopup,
    /// The opener's list of popups still being built.
    opener: Shared<HashMap<i32, String>>,
    popup_id: i32,
    user_agent: Option<String>,
}

/// A popup's navigation starts before CEF hands the popup over, so its first
/// request would leave without the agent the opener wears. It waits here until the
/// popup's commands have been sent, and an agent's popup until `with_agent_popup`
/// has settled it too, so a refused popup sends nothing: no POST and no cookie. A
/// pane the window opens itself is born on about:blank and never waits, so its
/// gate starts open.
pub(crate) struct FirstRequest {
    state: AtomicU8,
    waiting: Mutex<Vec<WaitingRequest>>,
}

/// Hears true to go on, false to be cancelled.
type WaitingRequest = Box<dyn FnOnce(bool) + Send>;

const FIRST_REQUEST_HELD: u8 = 0;
const FIRST_REQUEST_OPEN: u8 = 1;
const FIRST_REQUEST_REFUSED: u8 = 2;

/// What a request meets at the gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FirstRequestAnswer {
    Go,
    Wait,
    Refuse,
}

impl Default for FirstRequest {
    fn default() -> Self {
        Self {
            state: AtomicU8::new(FIRST_REQUEST_OPEN),
            waiting: Mutex::new(Vec::new()),
        }
    }
}

impl FirstRequest {
    fn held() -> Self {
        Self {
            state: AtomicU8::new(FIRST_REQUEST_HELD),
            waiting: Mutex::new(Vec::new()),
        }
    }

    fn is_open(&self) -> bool {
        self.state.load(Ordering::Acquire) == FIRST_REQUEST_OPEN
    }

    /// Keep `settled` for the verdict, or answer what the verdict already was.
    /// `settled` hears true to go on and false to cancel. Runs on CEF's IO thread.
    fn hold(&self, settled: impl FnOnce(bool) + Send + 'static) -> FirstRequestAnswer {
        let mut waiting = self.waiting.lock().unwrap_or_else(|held| held.into_inner());
        match self.state.load(Ordering::Acquire) {
            FIRST_REQUEST_OPEN => FirstRequestAnswer::Go,
            FIRST_REQUEST_REFUSED => FirstRequestAnswer::Refuse,
            _ => {
                waiting.push(Box::new(settled));
                FirstRequestAnswer::Wait
            }
        }
    }

    /// The first verdict stands.
    fn settle(&self, state: u8) {
        let waiting = {
            let mut waiting = self.waiting.lock().unwrap_or_else(|held| held.into_inner());
            if self
                .state
                .compare_exchange(
                    FIRST_REQUEST_HELD,
                    state,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                return;
            }
            std::mem::take(&mut *waiting)
        };
        for settled in waiting {
            settled(state == FIRST_REQUEST_OPEN);
        }
    }

    pub(crate) fn open(&self) {
        self.settle(FIRST_REQUEST_OPEN);
    }

    /// The popup is going: what waits is cancelled, and what comes later never leaves.
    pub(crate) fn refuse(&self) {
        self.settle(FIRST_REQUEST_REFUSED);
    }
}

/// A download running in a pane, and where its row goes.
struct RunningDownload {
    path: PathBuf,
    url: String,
    home: String,
    also: Option<String>,
}

/// Which tab keeps a download's row, and which tab shows it too while it runs. A
/// popup with no page in it closes when the file is done, so the row belongs to
/// the tab that opened it.
fn download_rows(own: &str, opener: Option<&str>, blank: bool) -> (String, Option<String>) {
    match opener {
        Some(opener) if blank => (opener.to_string(), Some(own.to_string())),
        _ => (own.to_string(), None),
    }
}

struct PendingPaneCreation {
    options: CreatePane,
    ready: std::sync::mpsc::Sender<Result<Option<Sight>, String>>,
    created: std::sync::mpsc::Sender<Result<BrowserPane, String>>,
    birth: Birth,
}

/// One pane birth CEF was asked for, counted in [`BIRTHS`] while it lasts
/// (t-176431). Its `PendingPaneCreation` holds it: `on_after_created` lets it
/// go once the browser is counted open, and it goes with the client when CEF
/// refuses the birth or lets the client go without `on_after_created`.
struct Birth;

impl Birth {
    fn begin() -> Self {
        BIRTHS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for Birth {
    fn drop(&mut self) {
        BIRTHS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Starts a pane's birth, and says what Chromium will see of the pane as it is
/// born (t-169218).
fn begin_create_pane(
    options: CreatePane,
    ready: std::sync::mpsc::Sender<Result<Option<Sight>, String>>,
    created: std::sync::mpsc::Sender<Result<BrowserPane, String>>,
) -> Result<Sight, String> {
    // `begin_create_pane` runs on the main thread: the first pane starts the
    // engine right here, and nothing else does (low-spec 3).
    if !INITIALIZED.load(Ordering::Acquire) {
        ensure_initialized(&options.app)?;
    }
    if !INITIALIZED.load(Ordering::Acquire) || EXIT_PENDING.load(Ordering::Acquire) {
        return Err("Chromium runtime is not available".to_string());
    }
    let window = options
        .app
        .get_window("main")
        .ok_or_else(|| "창이 없습니다".to_string())?;
    let parent_view = window.ns_view().map_err(|error| error.to_string())?;
    // SAFETY: the main window's own view, on the main thread.
    let seen = unsafe { Sight::of(parent_view.cast(), options.hidden) };

    let profile_cache = options
        .profile_cache
        .as_deref()
        .map(Path::canonicalize)
        .transpose()
        .map_err(|error| error.to_string())?;
    let context_settings = RequestContextSettings {
        cache_path: profile_cache
            .as_deref()
            .map(|path| CefString::from(path.to_string_lossy().as_ref()))
            .unwrap_or_default(),
        persist_session_cookies: options.profile_cache.is_some() as i32,
        ..Default::default()
    };
    let mut request_context = request_context_create_context(Some(&context_settings), None)
        .ok_or_else(|| "Chromium request context creation failed".to_string())?;
    let mut window = WindowInfo::default().set_as_child(
        parent_view,
        &Rect {
            x: options.x.round() as i32,
            y: options.y.round() as i32,
            width: options.width.max(1.0).round() as i32,
            height: options.height.max(1.0).round() as i32,
        },
    );
    window.hidden = i32::from(options.hidden);
    let handler = HandlerState {
        opener: None,
        app: options.app.clone(),
        label: options.label.clone(),
        closed: Arc::new(AtomicBool::new(false)),
        downloads: Shared::default(),
        creation: Arc::new(Mutex::new(Some(PendingPaneCreation {
            options,
            ready,
            created,
            birth: Birth::begin(),
        }))),
        popup_birth: Shared::default(),
        popups: Shared::default(),
        first_request: Arc::new(FirstRequest::default()),
        first_document: Shared::default(),
    };
    let mut client = BrowserClient::new(handler);
    // CEF waits for the persistent profile before invoking on_after_created.
    if browser_host_create_browser(
        Some(&window),
        Some(&mut client),
        Some(&CefString::from("about:blank")),
        Some(&BrowserSettings::default()),
        None,
        Some(&mut request_context),
    ) != 1
    {
        return Err("Chromium child browser creation was rejected".to_string());
    }
    if let Some(pump) = PUMP.get() {
        pump.schedule(0);
    }
    Ok(seen)
}

fn native_pane(
    app: AppHandle,
    label: String,
    browser: Browser,
    user_agent: Option<String>,
) -> Result<NativePane, String> {
    let request_context = browser
        .host()
        .and_then(|host| host.request_context())
        .ok_or_else(|| "Chromium request context is unavailable".to_string())?;
    let pending = Rc::new(RefCell::new(HashMap::new()));
    let navigations = Navigations::default();
    let mut observer = DevToolsObserver::new(pending.clone(), navigations.clone());
    let registration = browser
        .host()
        .and_then(|host| host.add_dev_tools_message_observer(Some(&mut observer)))
        .ok_or_else(|| "Chromium private DevTools observer creation failed".to_string())?;
    Ok(NativePane {
        app,
        label,
        browser,
        request_context,
        user_agent,
        _observer: registration,
        pending,
        navigations,
        shield: shield::Shield::default(),
        seen: Cell::new(false),
    })
}

/// The commands a popup gets as soon as it exists. `runImmediately` because a
/// page that writes into its `window.open('')` handle never loads a new document.
fn popup_commands(scripts: &[String], user_agent: Option<&str>) -> Vec<(&'static str, Value)> {
    let mut commands = initialization_commands(scripts, user_agent);
    for (method, params) in &mut commands {
        if *method == "Page.addScriptToEvaluateOnNewDocument" {
            params["runImmediately"] = json!(true);
        }
    }
    commands
}

/// A popup CEF has built: it becomes a pane like any other, and the window hears
/// of it only now that the pane is there to claim. Its commands get no wait: a
/// popup with no document answers nothing until its first navigation commits,
/// which is the very request [`FirstRequest`] is holding (measured, t-90671).
fn finish_popup(birth: PopupBirth, browser: &mut Browser, first_request: Arc<FirstRequest>) {
    held(&birth.opener).remove(&birth.popup_id);
    let label = birth.admitted.label().to_string();
    let app = birth.admitted.app().clone();
    let close = |browser: &Browser| {
        if let Some(host) = browser.host() {
            host.close_browser(1);
        }
    };
    if EXIT_PENDING.load(Ordering::Acquire) {
        first_request.refuse();
        close(browser);
        crate::cmd::browser::popup_refused(birth.admitted);
        return;
    }
    let scripts = crate::cmd::browser::chromium_guest_scripts();
    let pane = native_pane(
        app,
        label.clone(),
        browser.clone(),
        birth.user_agent.clone(),
    )
    .and_then(|mut pane| {
        pane.set_hidden(true)?;
        for (method, params) in popup_commands(&scripts, birth.user_agent.as_deref()) {
            pane.devtools(method, params, Pending::Eval(Box::new(|_| {})))?;
        }
        Ok(pane)
    });
    match pane {
        Ok(pane) => {
            mark_pane_live(&label);
            PANES.with(|panes| panes.borrow_mut().insert(label, pane));
            crate::cmd::browser::popup_born(birth.admitted, first_request);
        }
        Err(error) => {
            first_request.refuse();
            close(browser);
            crate::note_window_event(
                birth.admitted.app().state::<AppState>().local_data_root(),
                &format!("Chromium popup {label} could not become a pane: {error}"),
            );
            crate::cmd::browser::popup_refused(birth.admitted);
        }
    }
}

fn finish_create_pane(
    options: CreatePane,
    ready: std::sync::mpsc::Sender<Result<Option<Sight>, String>>,
    browser: Browser,
) -> Result<BrowserPane, String> {
    let mut pane = native_pane(
        options.app.clone(),
        options.label.clone(),
        browser,
        options.user_agent.clone(),
    )?;
    let prepared = (|| {
        pane.set_hidden(options.hidden)?;
        pane.set_bounds(options.x, options.y, options.width, options.height)?;
        for (method, params) in initialization_commands(
            &options.initialization_scripts,
            options.user_agent.as_deref(),
        ) {
            pane.devtools(method, params, Pending::Ready(ready.clone()))?;
        }
        Ok::<(), String>(())
    })();
    if let Err(error) = prepared {
        pane.fail_pending("Chromium initialization failed");
        return Err(error);
    }
    let label = options.label.clone();
    mark_pane_live(&label);
    PANES.with(|panes| {
        panes.borrow_mut().insert(label.clone(), pane);
    });
    Ok(BrowserPane::new(&options.app, label))
}

fn on_ui<T, F>(app: &AppHandle, label: &str, operation: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&mut NativePane) -> Result<T, String> + Send + 'static,
{
    let label = label.to_string();
    run_ui(app, move || {
        PANES.with(|panes| {
            let mut panes = panes.borrow_mut();
            let pane = panes
                .get_mut(&label)
                .ok_or_else(|| "브라우저 판이 이미 닫혔습니다".to_string())?;
            operation(pane)
        })
    })
}

fn run_ui<T, F>(app: &AppHandle, operation: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    if crate::crumbs::is_main_thread() {
        return operation();
    }
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _scope = crate::crumbs::MainScope::enter(SCOPE_OPERATION);
        let _ = sender.send(operation());
    })
    .map_err(|error| error.to_string())?;
    receiver
        .recv_timeout(UI_WAIT)
        .map_err(|_| "Chromium main thread did not answer in time".to_string())?
}

fn blank_document(url: &str) -> bool {
    url.is_empty() || url == "about:blank"
}

fn cef_owned_string(value: CefStringUserfree) -> String {
    CefString::from(&value).to_string()
}

/// The errors whose failure a pane's record keeps until a new document starts,
/// with the name `diagnose` says for each (t-125617): nobody answered at the
/// address. Real CEF 152 commits its own error document after each, and that
/// document's load end comes with no load start before it (measured off screen:
/// tests/fixtures/cef-failed-navigation.json). Any other error reads as it did:
/// the error document's load end ends the failure. Either way the tab hears the
/// load end as `finished`, as 1.1.172 told it (t-125903).
pub(crate) const KEPT_FAILURES: [(Errorcode, &str); 1] =
    [(Errorcode::CONNECTION_REFUSED, "ERR_CONNECTION_REFUSED")];

fn kept_failure(code: Errorcode) -> Option<&'static str> {
    KEPT_FAILURES
        .iter()
        .find(|(kept, _)| *kept == code)
        .map(|(_, name)| *name)
}

/// One main-frame call of CEF's load handler that reaches a pane's record. An
/// aborted load and a sub-frame's call never do (`on_load_error`'s first line).
#[derive(Debug, Clone, Copy)]
pub(crate) enum LoadCall {
    Start,
    End { blank: bool },
    Failed(Errorcode),
}

/// The record's reading of one call: the word the pane's tab is told, and the
/// generation a Start arms the dead clock with. The word is the call's own
/// whatever the record keeps — the engine's error document after a refusal is
/// `finished` to the tab, as 1.1.172 told it, while `tabs` and `diagnose` read
/// the refusal (t-125903). The handler's one reading of CEF's order, so the
/// order measured on real CEF replays against it.
pub(crate) fn heard(
    nav: &mut crate::NavRecord,
    call: LoadCall,
    now: std::time::Instant,
) -> (&'static str, Option<u64>) {
    match call {
        LoadCall::Start => ("started", Some(nav.started(now))),
        LoadCall::End { blank } => {
            nav.finished(blank);
            ("finished", None)
        }
        LoadCall::Failed(code) => {
            nav.failed(kept_failure(code));
            ("dead", None)
        }
    }
}

/// Whether an address the page says it has now is a move within its own
/// document: a new address of the origin the tab's has. A page being left for
/// another origin says nothing of where the tab is going.
pub(crate) fn moved_in_place(kept: &str, url: &str) -> bool {
    let origin = |url: &str| tauri::Url::parse(url).ok().map(|url| url.origin());
    kept != url && origin(kept).is_some_and(|kept| kept.is_tuple() && Some(kept) == origin(url))
}

/// What a pane's handlers hold together.
type Shared<T> = Arc<Mutex<T>>;

fn held<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(|error| error.into_inner())
}

/// CEF asks a client for its request handler on the IO thread while the main
/// thread asks for the others, and each asking clones this state. `cef` calls
/// every handler `Send + Sync` whatever it holds, so the check stands here.
const _: () = {
    const fn crosses_threads<T: Send + Sync>() {}
    crosses_threads::<HandlerState>();
};

#[derive(Clone)]
struct HandlerState {
    /// The tab that opened this pane, when CEF built it as a popup.
    opener: Option<String>,
    app: AppHandle,
    label: String,
    closed: Arc<AtomicBool>,
    downloads: Shared<HashMap<u32, RunningDownload>>,
    creation: Shared<Option<PendingPaneCreation>>,
    /// This pane as a popup CEF is still building.
    popup_birth: Shared<Option<PopupBirth>>,
    /// Popups this pane opened that CEF is still building, by CEF's popup id.
    popups: Shared<HashMap<i32, String>>,
    first_request: Arc<FirstRequest>,
    /// A popup's first document can begin before its scripts arrive; they go in
    /// once more when it has loaded. They are written to run twice.
    first_document: Shared<Option<Vec<String>>>,
}

impl HandlerState {
    fn is_empty_popup(&self, browser: &Browser) -> bool {
        self.opener.is_some()
            && browser
                .main_frame()
                .is_none_or(|frame| blank_document(&cef_owned_string(frame.url())))
    }

    /// Whether a box this page raises is the person's to answer.
    fn persons_box(&self) -> bool {
        self.app
            .state::<AppState>()
            .shell_runtime()
            .browser_workspaces
            .persons_box(&self.label)
    }

    /// A box of the page was put away: the tab's next answer tells it, and the
    /// window's log its kind alone, once for all a page raises until then.
    fn put_away(&self, kind: PageBox, url: Option<&CefString>, words: Option<&CefString>) {
        let said = |text: Option<&CefString>| text.map(CefString::to_string).unwrap_or_default();
        if crate::cmd::browser::note_box(&self.label, kind, &said(url), &said(words)) {
            crate::note_window_event(
                self.app.state::<AppState>().local_data_root(),
                &format!(
                    "Chromium pane {}: a page's box put away: {kind:?}",
                    self.label
                ),
            );
        }
    }

    /// A popup that turned out to be a file never loads a page and never hears a
    /// load end, so its tab would spin until it closes.
    fn nothing_more_will_load(&self, url: String) {
        if let Some(record) = self
            .app
            .state::<AppState>()
            .browser_records()
            .get_mut(&self.label)
        {
            record.nav.finished(false);
        }
        let _ = self.app.emit_to(
            "main",
            "browser:nav",
            BrowserNav {
                label: self.label.clone(),
                url,
                state: "finished",
            },
        );
    }

    /// A page that moves within its own document — `history.pushState`, a
    /// fragment — loads nothing: its address is told, and nothing else of the
    /// tab changes.
    fn moved(&self, frame: Option<&mut Frame>) {
        let Some(frame) = frame.filter(|frame| frame.is_main() == 1) else {
            return;
        };
        let url = cef_owned_string(frame.url());
        match self
            .app
            .state::<AppState>()
            .browser_urls()
            .get_mut(&self.label)
        {
            Some(kept) if moved_in_place(kept, &url) => kept.clone_from(&url),
            _ => return,
        }
        let _ = self.app.emit_to(
            "main",
            "browser:nav",
            BrowserNav {
                label: self.label.clone(),
                url,
                state: "moved",
            },
        );
    }

    fn emit_nav(&self, frame: Option<&mut Frame>, state: &'static str) {
        let Some(frame) = frame.filter(|frame| frame.is_main() == 1) else {
            return;
        };
        let url = cef_owned_string(frame.url());
        let app_state = self.app.state::<AppState>();
        if url == "about:blank"
            && app_state
                .browser_urls()
                .get(&self.label)
                .is_none_or(|target| target != "about:blank")
        {
            return;
        }
        app_state
            .browser_urls()
            .insert(self.label.clone(), url.clone());
        let call = if state == "started" {
            LoadCall::Start
        } else {
            LoadCall::End {
                blank: url == "about:blank",
            }
        };
        let (state, generation) = app_state
            .browser_records()
            .get_mut(&self.label)
            .map_or((state, None), |record| {
                heard(&mut record.nav, call, std::time::Instant::now())
            });
        if let Some(generation) = generation {
            crate::cmd::browser::arm_dead_display(&self.app, &self.label, generation);
        }
        let _ = self.app.emit_to(
            "main",
            "browser:nav",
            BrowserNav {
                label: self.label.clone(),
                url,
                state,
            },
        );
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BrowserContextMenu {
    label: String,
    x: i32,
    y: i32,
    link_url: String,
    selection_text: String,
}

wrap_context_menu_handler! {
    struct BrowserContextMenuHandler {
        inner: HandlerState,
    }
    impl ContextMenuHandler {
        fn run_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            _model: Option<&mut MenuModel>,
            callback: Option<&mut RunContextMenuCallback>,
        ) -> i32 {
            if let Some(callback) = callback {
                callback.cancel();
            }
            if let Some(params) = params {
                let _ = self.inner.app.emit_to(
                    "main",
                    "browser:context-menu",
                    BrowserContextMenu {
                        label: self.inner.label.clone(),
                        x: params.xcoord(),
                        y: params.ycoord(),
                        link_url: cef_owned_string(params.link_url()),
                        selection_text: cef_owned_string(params.selection_text()),
                    },
                );
            }
            1
        }
    }
}

// CEF draws a page's box (`alert`, `confirm`, `prompt`) over the whole window, and
// the page runs nothing until someone presses it: an agent's press hung on one, and
// every tab of that agent with it (2026-12-25). Where no person holds the tab it is
// put away undrawn, and the tab's next answer tells it.
wrap_jsdialog_handler! {
    struct BrowserDialogHandler {
        inner: HandlerState,
    }
    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            origin_url: Option<&CefString>,
            dialog_type: JsdialogType,
            message_text: Option<&CefString>,
            _default_prompt_text: Option<&CefString>,
            _callback: Option<&mut JsdialogCallback>,
            suppress_message: Option<&mut i32>,
        ) -> i32 {
            // Always 0: a box both suppressed and answered for ends the process (a CHECK
            // in CEF). Suppressed alone, its page hears Cancel.
            let Some(suppress) = suppress_message.filter(|_| !self.inner.persons_box()) else {
                return 0;
            };
            *suppress = 1;
            let kind = match dialog_type {
                JsdialogType::ALERT => PageBox::Alert,
                JsdialogType::CONFIRM => PageBox::Confirm,
                _ => PageBox::Prompt,
            };
            self.inner.put_away(kind, origin_url, message_text);
            0
        }

        /// Chromium asks this only of a page a person has touched, an agent's presses
        /// being no gesture of theirs: what they wrote there is kept. The answer cannot
        /// stop a tab that is closing, so that one is not asked about at all.
        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _message_text: Option<&CefString>,
            _is_reload: i32,
            callback: Option<&mut JsdialogCallback>,
        ) -> i32 {
            let closing = !BrowserPane::new(&self.inner.app, self.inner.label.clone()).exists();
            let Some(callback) = callback.filter(|_| closing || !self.inner.persons_box()) else {
                return 0;
            };
            if !closing {
                self.inner.put_away(PageBox::Leaving, None, None);
            }
            callback.cont(i32::from(closing), None);
            1
        }
    }
}

wrap_client! {
    struct BrowserClient {
        inner: HandlerState,
    }

    impl Client {
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(BrowserDialogHandler::new(self.inner.clone()))
        }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(BrowserContextMenuHandler::new(self.inner.clone()))
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(BrowserDisplayHandler::new(self.inner.clone()))
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(BrowserLifeSpanHandler::new(self.inner.clone()))
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(BrowserLoadHandler::new(self.inner.clone()))
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(BrowserDownloadHandler::new(self.inner.clone()))
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(BrowserRequestHandler::new(self.inner.clone()))
        }
    }
}

wrap_client! {
    struct BrowserDevToolsClient {}
    impl Client {}
}

wrap_download_handler! {
    struct BrowserDownloadHandler {
        inner: HandlerState,
    }
    impl DownloadHandler {
        fn can_download(&self, _browser: Option<&mut Browser>, url: Option<&CefString>, _method: Option<&CefString>) -> i32 {
            url.and_then(|url| url.to_string().parse::<tauri::Url>().ok())
                .is_some_and(|url| browsable_target(&url) || matches!(url.scheme(), "blob" | "data")) as i32
        }
        fn on_before_download(
            &self,
            browser: Option<&mut Browser>,
            item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> i32 {
            let (Some(item), Some(callback)) = (item, callback) else { return 1; };
            let wanted = suggested_name.map(CefString::to_string).unwrap_or_else(|| "download".into());
            let empty = browser.as_deref().is_some_and(|browser| self.inner.is_empty_popup(browser));
            let (home, also) = download_rows(&self.inner.label, self.inner.opener.as_deref(), empty);
            let url = cef_owned_string(item.url());
            if empty {
                self.inner.nothing_more_will_load(url.clone());
            }
            let landing = self.inner.app.path().download_dir()
                .map_err(|error| error.to_string())
                .and_then(|dir| crate::shell_runtime::reserved_download_path(&dir, &wanted));
            let Ok(landing) = landing else {
                let _ = self.inner.app.emit_to("main", "browser:download", BrowserDownload {
                    label: home, state: "failed",
                    url, path: String::new(), file: wanted, also,
                });
                // No file is coming, so nothing would ever close the empty tab.
                if empty && let Some(host) = browser.and_then(|browser| browser.host()) {
                    host.close_browser(1);
                }
                return 1;
            };
            let path = landing.to_string_lossy().into_owned();
            let file = landing.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            held(&self.inner.downloads).insert(item.id(), RunningDownload {
                path: landing, url: url.clone(), home: home.clone(), also: also.clone(),
            });
            let _ = self.inner.app.emit_to("main", "browser:download", BrowserDownload {
                label: home, state: "started",
                url, path: path.clone(), file, also,
            });
            callback.cont(Some(&CefString::from(path.as_str())), 0);
            1
        }
        fn on_download_updated(
            &self,
            browser: Option<&mut Browser>,
            item: Option<&mut DownloadItem>,
            _callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = item else { return; };
            if item.is_complete() == 0 && item.is_canceled() == 0 && item.is_interrupted() == 0 {
                return;
            }
            let Some(running) = held(&self.inner.downloads).remove(&item.id()) else { return; };
            // A link that opens in a new window and turns out to be a file leaves a
            // popup with no page in it. It closes when the file is done, not before:
            // the download belongs to this browser while it runs.
            if let Some(browser) = browser
                && self.inner.is_empty_popup(browser)
                && let Some(host) = browser.host()
            {
                host.close_browser(1);
            }
            let _ = self.inner.app.emit_to("main", "browser:download", BrowserDownload {
                label: running.home,
                state: if item.is_complete() == 1 { "finished" } else { "failed" },
                url: running.url, path: running.path.to_string_lossy().into_owned(), file: String::new(), also: running.also,
            });
        }
    }
}

wrap_display_handler! {
    struct BrowserDisplayHandler {
        inner: HandlerState,
    }
    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _url: Option<&CefString>) {
            self.inner.moved(frame);
        }
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(CefString::to_string).unwrap_or_default();
            if let Some(record) = self.inner.app.state::<AppState>().browser_records().get_mut(&self.inner.label) {
                record.title = crate::cmd::browser::terminal_safe(&title, crate::cmd::browser::BROWSER_TITLE_CAP);
            }
            let _ = self.inner.app.emit_to("main", "browser:title", BrowserTitle {
                label: self.inner.label.clone(),
                title,
            });
        }
    }
}

wrap_load_handler! {
    struct BrowserLoadHandler {
        inner: HandlerState,
    }
    impl LoadHandler {
        fn on_load_start(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            self.inner.emit_nav(frame, "started");
        }
        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: i32) {
            if let Some(main) = frame.as_ref().filter(|frame| frame.is_main() == 1) {
                let scripts = held(&self.inner.first_document).take();
                for script in scripts.iter().flatten() {
                    main.execute_java_script(Some(&CefString::from(script.as_str())), None, 1);
                }
            }
            self.inner.emit_nav(frame, "finished");
        }
        fn on_load_error(
            &self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>,
            error_code: Errorcode, _error_text: Option<&CefString>, failed_url: Option<&CefString>,
        ) {
            if error_code == Errorcode::ABORTED || frame.is_none_or(|frame| frame.is_main() != 1) {
                return;
            }
            let url = failed_url.map(CefString::to_string).unwrap_or_default();
            let state = self.inner.app.state::<AppState>();
            crate::note_window_event(state.local_data_root(), &format!(
                "Chromium pane {} navigation failed: {:?}", self.inner.label, error_code
            ));
            if state.browser_urls().get(&self.inner.label) != Some(&url) {
                return;
            }
            if let Some(record) = state.browser_records().get_mut(&self.inner.label) {
                heard(&mut record.nav, LoadCall::Failed(error_code), std::time::Instant::now());
            }
            let _ = self.inner.app.emit_to("main", "browser:nav", BrowserNav {
                label: self.inner.label.clone(), url, state: "dead",
            });
        }
    }
}

wrap_task! {
    struct CloseBrowserViewTask {
        browser: Browser,
    }
    impl Task {
        fn execute(&self) {
            let Some(host) = self.browser.host() else { return; };
            let view = host.window_handle().cast::<objc2::runtime::AnyObject>();
            if view.is_null() { return; }
            unsafe {
                let window: *mut objc2::runtime::AnyObject = objc2::msg_send![view, window];
                if crate::browser_runtime::browser_view_owns_first_responder(view) {
                    let _: bool = objc2::msg_send![window, makeFirstResponder: std::ptr::null_mut::<objc2::runtime::AnyObject>()];
                }
                let _: () = objc2::msg_send![view, removeFromSuperview];
            }
        }
    }
}

wrap_life_span_handler! {
    struct BrowserLifeSpanHandler {
        inner: HandlerState,
    }
    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return; };
            OPEN_BROWSERS.fetch_add(1, Ordering::AcqRel);
            crate::boot_timeline::mark(crate::boot_timeline::Phase::FirstBrowserTab);
            let birth = held(&self.inner.popup_birth).take();
            if let Some(birth) = birth {
                finish_popup(birth, browser, self.inner.first_request.clone());
                return;
            }
            let pending = held(&self.inner.creation).take();
            let Some(pending) = pending else {
                if let Some(host) = browser.host() { host.close_browser(1); }
                return;
            };
            // Counted open above, so the birth goes only now (`pumps_unasked`).
            drop(pending.birth);
            let result = if EXIT_PENDING.load(Ordering::Acquire) {
                Err("Chromium is shutting down".to_string())
            } else {
                finish_create_pane(pending.options, pending.ready, browser.clone())
            };
            if result.is_err() {
                let _ = take_down(&mut Going { app: &self.inner.app, browser });
            }
            if let Err(std::sync::mpsc::SendError(Ok(pane))) = pending.created.send(result) {
                let _ = pane.close();
            }
        }

        fn do_close(&self, browser: Option<&mut Browser>) -> i32 {
            // The window's own closes take the pane out of the registry first. One
            // still standing is a page's `window.close()`: the tab goes with it
            // instead of staying on the strip over a dead browser.
            let standing = PANES.with(|panes| {
                panes
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut panes| panes.remove(&self.inner.label))
            });
            if standing.is_some() {
                unmark_pane_live(&self.inner.label);
            }
            if let Some(mut pane) = standing {
                pane.fail_pending("Chromium pane was closed by its page");
                // As the window's own close does through `hide`: the keys go back
                // to the window, or they reach nothing until the next click.
                return_keys(&self.inner.app, &pane.browser);
                crate::cmd::browser::pane_closed_by_its_page(&self.inner.app, &self.inner.label);
            }
            // Detaching destroys the CEF host view; do it after DoClose unwinds.
            if let Some(browser) = browser {
                let mut task = CloseBrowserViewTask::new(browser.clone());
                if post_task(ThreadId::UI, Some(&mut task)) != 1 {
                    eprintln!("zerocode-shell: Chromium pane close task was rejected");
                }
            }
            1
        }

        /// CEF builds the popup itself: only a window it made keeps the page's
        /// `window.open` handle, its `window.opener` and a form's POST body. It
        /// starts hidden under its own label and stays out of sight until the
        /// window seats it on the strip (t-90671).
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            popup_id: i32,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            let (Some(window_info), Some(client)) = (window_info, client) else {
                return 1;
            };
            if EXIT_PENDING.load(Ordering::Acquire) {
                return 1;
            }
            let Some(parent_view) = self
                .inner
                .app
                .get_window("main")
                .and_then(|window| window.ns_view().ok())
            else {
                return 1;
            };
            let url = target_url.map(CefString::to_string).unwrap_or_default();
            let Some(admitted) = crate::cmd::browser::admit_popup(
                &self.inner.app,
                &self.inner.label,
                &url,
                user_gesture != 0,
            ) else {
                return 1;
            };
            let mut seat = WindowInfo::default().set_as_child(parent_view, &POPUP_BIRTH_SEAT);
            seat.hidden = 1;
            *window_info = seat;
            let user_agent = PANES.with(|panes| {
                panes
                    .try_borrow()
                    .ok()
                    .and_then(|panes| panes.get(&self.inner.label)?.user_agent.clone())
            });
            let label = admitted.label().to_string();
            held(&self.inner.popups).insert(popup_id, label.clone());
            *client = Some(BrowserClient::new(HandlerState {
                opener: Some(self.inner.label.clone()),
                app: self.inner.app.clone(),
                label,
                closed: Arc::new(AtomicBool::new(false)),
                downloads: Shared::default(),
                creation: Shared::default(),
                popup_birth: Arc::new(Mutex::new(Some(PopupBirth {
                    admitted,
                    opener: self.inner.popups.clone(),
                    popup_id,
                    user_agent,
                }))),
                popups: Shared::default(),
                first_request: Arc::new(FirstRequest::held()),
                first_document: Arc::new(Mutex::new(Some(
                    crate::cmd::browser::chromium_guest_scripts(),
                ))),
            }));
            0
        }

        fn on_before_popup_aborted(&self, _browser: Option<&mut Browser>, popup_id: i32) {
            let label = held(&self.inner.popups).remove(&popup_id);
            if let Some(label) = label {
                crate::cmd::browser::popup_aborted(&self.inner.app, &self.inner.label, &label);
            }
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            // Closing a browser cuts its downloads and CEF sends no last word
            // (measured, t-90671). A row kept on another tab would say "coming" for ever.
            let cut = std::mem::take(&mut *held(&self.inner.downloads));
            for running in cut.into_values() {
                if running.also.is_some() {
                    let _ = self.inner.app.emit_to("main", "browser:download", BrowserDownload {
                        label: running.home, state: "failed",
                        url: running.url, path: String::new(), file: String::new(), also: running.also,
                    });
                }
            }
            if !self.inner.closed.swap(true, Ordering::AcqRel) {
                let _ = OPEN_BROWSERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| count.checked_sub(1));
                crate::note_window_event(self.inner.app.state::<AppState>().local_data_root(),
                    &format!("Chromium pane {} closed", self.inner.label));
            }
        }
    }
}

wrap_resource_request_handler! {
    struct PopupRequestHold {
        first_request: Arc<FirstRequest>,
    }
    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(callback) = callback else {
                return ReturnValue::CONTINUE;
            };
            let waiting = callback.clone();
            let answer = self.first_request.hold(move |go| {
                if go {
                    waiting.cont();
                } else {
                    waiting.cancel();
                }
            });
            match answer {
                FirstRequestAnswer::Go => ReturnValue::CONTINUE,
                FirstRequestAnswer::Wait => ReturnValue::CONTINUE_ASYNC,
                FirstRequestAnswer::Refuse => ReturnValue::CANCEL,
            }
        }
    }
}

wrap_request_handler! {
    struct BrowserRequestHandler {
        inner: HandlerState,
    }
    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            is_navigation: i32,
            _is_download: i32,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            (is_navigation == 1 && !self.inner.first_request.is_open())
                .then(|| PopupRequestHold::new(self.inner.first_request.clone()))
        }
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: i32,
            _is_redirect: i32,
        ) -> i32 {
            let allowed = request
                .and_then(|request| cef_owned_string(request.url()).parse::<tauri::Url>().ok())
                .is_some_and(|url| {
                    browsable_target(&url)
                        || (_frame.as_ref().is_some_and(|frame| frame.is_main() == 0)
                            && (url.as_str() == "about:srcdoc" || matches!(url.scheme(), "blob" | "data")))
                });
            (!allowed) as i32
        }
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: i32,
        ) -> i32 {
            let url = target_url.map(CefString::to_string).unwrap_or_default();
            crate::cmd::browser::workspace_popup(&self.inner.app, &self.inner.label, &url);
            1
        }
    }
}

wrap_dev_tools_message_observer! {
    struct DevToolsObserver {
        pending: Rc<RefCell<HashMap<i32, PendingCall>>>,
        navigations: Navigations,
    }
    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(
            &self,
            browser: Option<&mut Browser>,
            message_id: i32,
            success: i32,
            result: Option<&[u8]>,
        ) {
            let pending = self.pending.borrow_mut().remove(&message_id);
            let Some(pending) = pending else {
                let navigation = self.navigations.borrow_mut().remove(&message_id);
                if let Some(answer) = navigation {
                    answer(navigation_answer(success, result));
                }
                return;
            };
            pending.timeout.abort();
            match pending.action {
                Pending::Ready(callback) => {
                    let answer = if success == 1 {
                        // What the pane is as its answer comes: the last one
                        // is where a birth that stands ends (t-169218).
                        Ok(browser.as_deref().and_then(Sight::of_browser))
                    } else {
                        Err("Chromium document initialization was rejected".to_string())
                    };
                    let _ = callback.send(answer);
                }
                Pending::Eval(callback) => {
                    let value = if success == 1 {
                        result
                            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
                            .and_then(|parsed| parsed.pointer("/result/value").cloned())
                            .unwrap_or(Value::Null)
                    } else {
                        Value::Null
                    };
                    callback(serde_json::to_string(&value).unwrap_or_else(|_| "null".into()));
                }
                Pending::Json(callback) => {
                    let body = if success == 1 {
                        result
                            .and_then(|bytes| std::str::from_utf8(bytes).ok())
                            .unwrap_or("null")
                            .to_string()
                    } else {
                        "null".to_string()
                    };
                    callback(body);
                }
                Pending::Snapshot(callback) => {
                    let raw = (success == 1)
                        .then(|| result.map(|bytes| bytes.to_vec()))
                        .flatten();
                    tauri::async_runtime::spawn_blocking(move || {
                        let bytes = raw
                            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                            .and_then(|parsed| {
                                parsed.get("data").and_then(Value::as_str).map(str::to_owned)
                            })
                            .ok_or_else(|| {
                                "Chromium screenshot did not return PNG data".to_string()
                            })
                            .and_then(|encoded| {
                                base64::engine::general_purpose::STANDARD
                                    .decode(encoded)
                                    .map_err(|error| {
                                        format!("Chromium screenshot decode failed: {error}")
                                    })
                            });
                        callback(bytes);
                    });
                }
            }
        }
    }
}

fn navigation_answer(success: i32, result: Option<&[u8]>) -> crate::NavAnswer {
    let parsed = result
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .unwrap_or(Value::Null);
    crate::page_navigate_answer(success == 1, &parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_superseded_navigation_releases_its_callback_without_answering() {
        let replies = Navigations::default();
        let held = Rc::new(());
        let retained = Rc::downgrade(&held);
        replies.borrow_mut().insert(
            1,
            Box::new(move |_| {
                drop(held);
                panic!("a superseded navigation must not be answered");
            }),
        );
        assert!(retained.upgrade().is_some());
        replies.borrow_mut().insert(2, Box::new(|_| {}));
        assert!(retained.upgrade().is_none());
    }

    #[test]
    fn a_late_navigation_answer_never_takes_the_current_callback() {
        let replies = Navigations::default();
        let answered = Rc::new(std::cell::Cell::new(None));
        let observed = answered.clone();
        replies.borrow_mut().insert(
            1,
            Box::new(|_| panic!("the previous navigation must not be answered")),
        );
        replies
            .borrow_mut()
            .insert(2, Box::new(move |answer| observed.set(Some(answer))));
        assert!(replies.borrow_mut().remove(&1).is_none());
        let answer = replies.borrow_mut().remove(&2).unwrap();
        answer(crate::NavAnswer::Loading);
        assert_eq!(answered.get(), Some(crate::NavAnswer::Loading));
        assert!(replies.borrow_mut().remove(&2).is_none());
    }

    #[test]
    fn initialization_enables_page_before_scripts_and_counts_every_acknowledgement() {
        let scripts = vec!["first()".into(), "second()".into()];
        let commands = initialization_commands(&scripts, Some("fixture-agent"));
        assert_eq!(
            commands
                .iter()
                .map(|(method, _)| *method)
                .collect::<Vec<_>>(),
            [
                "Page.enable",
                "Page.addScriptToEvaluateOnNewDocument",
                "Page.addScriptToEvaluateOnNewDocument",
                "Network.setUserAgentOverride"
            ]
        );
        assert_eq!(commands[1].1["source"], "first()");
        assert_eq!(commands[2].1["source"], "second()");
        assert_eq!(commands[3].1["userAgent"], "fixture-agent");
        assert_eq!(initialization_commands(&[], None).len(), 1);
    }

    /// A birth that runs out of time says on the window's log how many of its
    /// answers came and the ms of every step (t-169015), while the error the
    /// window shows stays the bare one.
    #[test]
    fn a_birth_that_runs_out_of_time_says_its_answers_and_the_ms_of_each_step() {
        let (ready, answers) = std::sync::mpsc::channel();
        let mut clock = BirthClock::new(3);
        clock.step("ui");
        clock.step("profile");
        ready.send(Ok(())).unwrap();
        let error = await_answers(&mut clock, &answers, Duration::from_millis(50)).unwrap_err();
        clock.step("close");
        let failure = clock.fail(error);
        assert_eq!(failure.error, "Chromium document initialization timed out");
        let steps = failure
            .steps
            .strip_prefix("answers 1/3; ")
            .unwrap_or_else(|| panic!("no answer count: {:?}", failure.steps));
        let timed: Vec<(&str, u128)> = steps
            .split(", ")
            .map(|step| {
                let (name, ms) = step
                    .strip_suffix(" ms")
                    .and_then(|step| step.rsplit_once(' '))
                    .unwrap_or_else(|| panic!("a step without its ms: {step:?}"));
                (name, ms.parse().unwrap())
            })
            .collect();
        assert_eq!(
            timed.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            ["ui", "profile", "answer 1", "answer 2", "close"]
        );
        assert!(
            timed[3].1 >= 50,
            "the step that ran out of time took it all: {timed:?}"
        );
    }

    /// A birth that runs out of time also says what the window and the machine
    /// were (t-169218): whether the pane counted as hidden, its window as
    /// occluded and the app as in front, as the birth began and as it failed,
    /// then the one-minute load, the memory pressure level and the swap in use.
    #[test]
    fn a_birth_that_runs_out_of_time_says_what_the_window_and_the_machine_were() {
        let (ready, answers) = std::sync::mpsc::channel();
        let mut clock = BirthClock::new(2);
        clock.began = Some(Sight {
            hidden: false,
            occluded: true,
            active: false,
        });
        clock.step("ui");
        clock.step("profile");
        ready
            .send(Ok(Some(Sight {
                hidden: false,
                occluded: true,
                active: false,
            })))
            .unwrap();
        let error = await_answers(&mut clock, &answers, Duration::from_millis(50)).unwrap_err();
        // As the close of a birth that failed reads it on the main thread.
        clock.ended = Some(Sight {
            hidden: true,
            occluded: false,
            active: true,
        });
        clock.step("close");
        let line = clock.fail(error).line("browser-6");
        println!("{line}");
        assert!(
            line.starts_with(
                "Chromium pane browser-6 creation failed: \
                 Chromium document initialization timed out (answers 1/2; ui "
            ),
            "{line}"
        );
        let seen = line
            .strip_suffix(')')
            .and_then(|line| line.rsplit_once("; "))
            .map_or("", |(_, seen)| seen);
        let words: Vec<&str> = seen.split(' ').collect();
        assert_eq!(
            words.get(..7),
            Some(&["hidden", "0→1", "occluded", "1→0", "active", "0→1", "load"][..]),
            "no window values on the line: {line}"
        );
        assert!(
            words
                .get(7)
                .and_then(|load| load.split_once('.'))
                .is_some_and(|(whole, tenth)| {
                    whole.parse::<u32>().is_ok() && tenth.len() == 1 && tenth.parse::<u8>().is_ok()
                }),
            "the load is not one decimal: {line}"
        );
        assert_eq!(words.get(8), Some(&"pressure"), "{line}");
        assert!(
            matches!(words.get(9), Some(&("1" | "2" | "4"))),
            "the pressure is not a kernel level: {line}"
        );
        assert_eq!(words.get(10), Some(&"swap"), "{line}");
        assert!(
            words.get(11).is_some_and(|mb| mb.parse::<u64>().is_ok())
                && words.get(12..) == Some(&["MB"][..]),
            "the swap is not whole MB: {line}"
        );
    }

    /// A fake engine that writes down each native move a take-down makes.
    #[derive(Default)]
    struct Down {
        moves: Vec<&'static str>,
        no_view: bool,
        holds_keys: bool,
    }

    impl TakeDown for Down {
        fn hand_keys_back(&mut self) {
            if self.holds_keys {
                self.moves.push("keys");
            }
        }

        fn hide(&mut self) -> Result<(), String> {
            self.moves.push("hide");
            if self.no_view {
                return Err("Chromium NSView is unavailable".to_string());
            }
            Ok(())
        }

        fn close(&mut self) -> Result<(), String> {
            self.moves.push("close");
            Ok(())
        }
    }

    /// A pane goes out of sight before Chromium is asked to close it
    /// (t-175865). A failed birth — its document's answers never came, or it
    /// came after its profile ran out of time — is closed at once, but on
    /// 2026-12-12 a pane closed at its document's timeout heard its close
    /// 8 min 41 s later, and its view stood where it was born until then: a
    /// white square over the person's terminal. A view already gone does not
    /// hold the close back.
    #[test]
    fn a_pane_goes_out_of_sight_before_chromium_is_asked_to_close_it() {
        let mut pane = Down::default();
        take_down(&mut pane).unwrap();
        assert_eq!(pane.moves, ["hide", "close"]);

        let mut gone = Down {
            no_view: true,
            ..Down::default()
        };
        take_down(&mut gone).unwrap();
        assert_eq!(gone.moves, ["hide", "close"]);
    }

    /// A pane taken down while its view holds the keyboard gives it back to
    /// the window before the view goes out of sight (t-176431), as the
    /// window's own hide and a page's close do. Without it a visible pane
    /// whose birth failed while it held the keys took them out of sight with
    /// it, and they reached nothing until the next click. A pane without the
    /// keys leaves them where they are (the test above).
    #[test]
    fn a_pane_taken_down_with_the_keys_gives_them_back_before_it_goes_out_of_sight() {
        let mut pane = Down {
            holds_keys: true,
            ..Down::default()
        };
        take_down(&mut pane).unwrap();
        assert_eq!(pane.moves, ["keys", "hide", "close"]);
    }

    /// The pump runs on its own while a pane is being born, not only while a
    /// browser is open (t-175865). With no browser open it slept until CEF
    /// asked for work, and CEF's own pump ends a turn after 10 ms whatever
    /// work is left (libcef `MessagePumpExternal`) without asking again. On
    /// 2026-12-12 two panes heard their close in the very second the next
    /// pane's birth woke the pump (00:59:17 · 01:03:02), and that birth then
    /// timed out itself.
    #[test]
    fn a_birth_under_way_keeps_the_pump_running_with_no_browser_open() {
        assert!(pumps_unasked(|| 0, || 1, || false));
        assert!(pumps_unasked(|| 1, || 0, || false));
        assert!(pumps_unasked(|| 0, || 0, || true));
        assert!(!pumps_unasked(|| 0, || 0, || false));
    }

    /// A birth stops counting when it goes, whichever way it goes
    /// (t-176431): let go in `on_after_created`, or with its client when CEF
    /// refuses the birth or lets the client go without `on_after_created`.
    /// Counted down by hand at the first two only, such a client left the
    /// count at 1 and the pump turning every 15 ms with nothing open.
    #[test]
    fn a_birth_stops_counting_when_it_goes() {
        let before = BIRTHS.load(Ordering::Acquire);
        let birth = Birth::begin();
        assert_eq!(BIRTHS.load(Ordering::Acquire), before + 1);
        drop(birth);
        assert_eq!(BIRTHS.load(Ordering::Acquire), before);
    }

    /// A birth handed over to the open browsers between the pump's reads
    /// keeps the pump running (t-176431). `on_after_created` raises the open
    /// count and only then lowers the birth count; a pump that read the open
    /// count before the raise and the birth count after the fall read 0 and
    /// 0, and slept with a browser open until the pane's 10 s timeout. Two
    /// threads cannot be made to meet there on call, so this lays the
    /// handover before each read in turn.
    #[test]
    fn a_birth_handed_over_between_the_pumps_reads_keeps_it_running() {
        for at in 0..3 {
            let (open, births, reads) = (
                std::cell::Cell::new(0),
                std::cell::Cell::new(1),
                std::cell::Cell::new(0),
            );
            let read = |count: &std::cell::Cell<usize>| {
                if reads.replace(reads.get() + 1) == at {
                    open.set(1);
                    births.set(0);
                }
                count.get()
            };
            assert!(
                pumps_unasked(|| read(&open), || read(&births), || false),
                "the handover fell before read {at}"
            );
        }
    }

    /// A birth that stood but took longer than two seconds writes one line on
    /// the window's log in the failure line's shape (t-169218); a quicker one
    /// writes nothing.
    #[test]
    fn a_birth_slower_than_two_seconds_writes_one_slow_birth_line_and_a_quicker_one_none() {
        let stand = |clock: &mut BirthClock| {
            let (ready, answers) = std::sync::mpsc::channel();
            clock.began = Some(Sight {
                hidden: false,
                occluded: true,
                active: false,
            });
            clock.step("ui");
            clock.step("profile");
            ready
                .send(Ok(Some(Sight {
                    hidden: false,
                    occluded: false,
                    active: true,
                })))
                .unwrap();
            clock.ended = await_answers(clock, &answers, Duration::from_secs(1))
                .unwrap()
                .flatten();
        };
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join(crate::system_runtime::WINDOW_LOG);
        let mut quick = BirthClock::new(1);
        stand(&mut quick);
        note_slow_birth(root.path(), "browser-1", &quick);
        assert!(!log.exists(), "a birth under two seconds wrote a line");
        // A fake clock: this birth began 2.5 s before its first step.
        let began = Instant::now()
            .checked_sub(Duration::from_millis(2500))
            .expect("a clock 2.5 s back");
        let mut slow = BirthClock::since(began, 1);
        stand(&mut slow);
        note_slow_birth(root.path(), "browser-2", &slow);
        let written = std::fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 1, "one slow birth, one line: {written:?}");
        let line = lines[0].split_once(' ').map_or("", |(_, line)| line);
        println!("{line}");
        assert!(
            line.starts_with("Chromium pane browser-2 slow birth: (answers 1/1; ui "),
            "{line}"
        );
        assert!(
            line.contains(" ms; hidden 0→0 occluded 1→0 active 0→1 load "),
            "{line}"
        );
    }

    #[test]
    fn a_popup_runs_its_scripts_at_once_on_the_document_it_was_born_with() {
        let scripts = vec!["first()".into()];
        let commands = popup_commands(&scripts, Some("fixture-agent"));
        assert_eq!(commands[0].0, "Page.enable");
        assert_eq!(commands[1].1["source"], "first()");
        assert_eq!(commands[1].1["runImmediately"], true);
        assert_eq!(commands[2].1["userAgent"], "fixture-agent");
        assert!(
            initialization_commands(&scripts, None)[1].1["runImmediately"].is_null(),
            "a pane the window opens is unchanged"
        );
    }

    #[test]
    fn only_a_document_with_nothing_in_it_counts_as_blank() {
        assert!(blank_document(""));
        assert!(blank_document("about:blank"));
        assert!(!blank_document("http://127.0.0.1:1/report"));
    }

    #[test]
    fn a_popups_first_request_waits_for_its_verdict_and_a_panes_never_waits() {
        assert!(FirstRequest::default().is_open());
        assert_eq!(
            FirstRequest::default().hold(|_| panic!("an open gate keeps nothing")),
            FirstRequestAnswer::Go
        );

        let gate = FirstRequest::held();
        assert!(!gate.is_open());
        let went = Arc::new(AtomicUsize::new(0));
        let counted = went.clone();
        assert_eq!(
            gate.hold(move |go| {
                assert!(go);
                counted.fetch_add(1, Ordering::AcqRel);
            }),
            FirstRequestAnswer::Wait
        );
        assert_eq!(
            went.load(Ordering::Acquire),
            0,
            "nothing leaves before the verdict"
        );
        gate.open();
        assert_eq!(went.load(Ordering::Acquire), 1);
        assert!(gate.is_open());
        assert_eq!(
            gate.hold(|_| panic!("an open gate keeps nothing")),
            FirstRequestAnswer::Go
        );
    }

    #[test]
    fn a_refused_popup_cancels_what_waits_and_sends_nothing_later() {
        let gate = FirstRequest::held();
        let cancelled = Arc::new(AtomicUsize::new(0));
        let counted = cancelled.clone();
        gate.hold(move |go| {
            assert!(!go, "a refused request never goes on");
            counted.fetch_add(1, Ordering::AcqRel);
        });
        gate.refuse();
        assert_eq!(cancelled.load(Ordering::Acquire), 1);
        assert!(!gate.is_open(), "the request handler keeps asking the gate");
        assert_eq!(
            gate.hold(|_| panic!("a refused gate keeps nothing")),
            FirstRequestAnswer::Refuse
        );
        gate.open();
        assert_eq!(
            gate.hold(|_| panic!("the first verdict stands")),
            FirstRequestAnswer::Refuse
        );
    }

    #[test]
    fn a_file_in_an_empty_popup_keeps_its_row_on_the_tab_that_opened_it() {
        assert_eq!(
            download_rows("browser-2", Some("browser-1"), true),
            ("browser-1".to_string(), Some("browser-2".to_string()))
        );
        assert_eq!(
            download_rows("browser-2", Some("browser-1"), false),
            ("browser-2".to_string(), None),
            "a popup with a page in it stays, and so does its row"
        );
        assert_eq!(
            download_rows("browser-1", None, true),
            ("browser-1".to_string(), None),
            "a pane the window opened stays too"
        );
    }

    #[test]
    fn browser_zoom_uses_chromium_levels() {
        assert_eq!(zoom_level(1.0).unwrap(), 0.0);
        assert!((zoom_level(1.2).unwrap() - 1.0).abs() < 1e-10);
        assert!(zoom_level(0.8).unwrap() < 0.0);
        for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(zoom_level(invalid).is_err());
        }
    }

    #[test]
    fn packaged_paths_point_inside_frameworks() {
        let executable = Path::new("/Applications/ZeroCode.app/Contents/MacOS/zerocode-shell");
        let textual = executable
            .parent()
            .unwrap()
            .join("../Frameworks")
            .join(FRAMEWORK);
        assert!(
            textual
                .to_string_lossy()
                .contains("Contents/MacOS/../Frameworks/Chromium Embedded Framework.framework")
        );
        assert!(HELPER_APP.starts_with("ZeroCode Helper.app/Contents/MacOS/"));
    }

    /// Web Bluetooth is off beside the https features. A page that asks for a
    /// Bluetooth device is the road that opens the adapter, which reads the
    /// devices paired with this Mac, so the feature stays off by name on the
    /// same command line (t-45873).
    #[test]
    fn the_engine_starts_with_web_bluetooth_off_beside_the_https_features() {
        let disabled: Vec<&str> = CEF_DISABLED_FEATURES.split(',').collect();
        for feature in ["HttpsUpgrades", "HttpsFirstBalancedMode", "WebBluetooth"] {
            assert!(
                disabled.contains(&feature),
                "`{feature}` is not turned off in the engine's command line: {CEF_DISABLED_FEATURES}"
            );
        }
    }

    /// A tab that is kept awake is let run as fast as one that is seen: the
    /// engine's performance manager, which goes by the screen alone, does not
    /// set the priority of its process.
    #[test]
    fn the_engine_starts_without_the_policy_that_holds_an_awake_tab_at_the_lowest_priority() {
        assert!(
            CEF_DISABLED_FEATURES
                .split(',')
                .any(|feature| feature == "PMProcessPriorityPolicy"),
            "an awake tab stays at the lowest priority: {CEF_DISABLED_FEATURES}"
        );
    }
}
