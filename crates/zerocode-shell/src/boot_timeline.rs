//! The window's own record of how long it took to come up (t-20078).
//!
//! Every start writes one JSON file and one window-log line saying, in
//! milliseconds since `main` began, when each boot phase was reached.
//! Nothing but phase names and numbers goes in: no paths, no titles, no
//! terminal text — the file is safe to attach to a report.
//!
//! Between two phases the backend also notes finer [`step`]s, under a name the
//! code spells out: they say where a phase's time went and are part of no
//! order (t-221555).
//!
//! The order of [`Phase::ORDER`] is the contract. A change that moves restore
//! work in front of the first paint shows up as a `first_paint` number that
//! grew, and as a test that goes red (`boot_timeline` tests plus the source
//! contract on `ui/shell.js`). The ledger is opened behind the window
//! (t-221555) and stands beside the chain, not in it: [`Phase::precedes`].

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The file the timeline is kept in, under the window's local data root.
pub(crate) const TIMELINE_FILE: &str = "boot-timeline.json";

/// Why the file carries a version: a reader (the sampler, a report) must be
/// able to tell a layout it does not know from one it does.
const TIMELINE_VERSION: u32 = 1;

/// The window-log tag that makes the one summary line greppable.
const LOG_TAG: &str = "boot-timeline";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    EngineLoaded,
    ChromiumReady,
    SettingsRead,
    LedgerReady,
    WebviewCreated,
    RendererUp,
    PageScriptLoaded,
    FirstPaint,
    StageRestored,
    LayoutsRead,
    PanesRestored,
    FrontPaneReady,
    BrowserTabsRestored,
    FirstBrowserTab,
    TerminalsResumed,
}

impl Phase {
    /// The order a healthy boot reaches them in. Phases the window cannot
    /// reach in the same order (a restore that finds nothing to restore still
    /// reports) are still reported in this order.
    pub(crate) const ORDER: [Phase; 15] = [
        Phase::EngineLoaded,
        Phase::SettingsRead,
        Phase::LedgerReady,
        Phase::WebviewCreated,
        Phase::RendererUp,
        Phase::PageScriptLoaded,
        Phase::FirstPaint,
        Phase::StageRestored,
        Phase::LayoutsRead,
        Phase::PanesRestored,
        Phase::FrontPaneReady,
        Phase::BrowserTabsRestored,
        Phase::ChromiumReady,
        Phase::FirstBrowserTab,
        Phase::TerminalsResumed,
    ];

    /// The phases the page reports through `boot_phase`; the rest are the
    /// backend's own.
    pub(crate) const FROM_PAGE: [Phase; 8] = [
        Phase::PageScriptLoaded,
        Phase::FirstPaint,
        Phase::StageRestored,
        Phase::LayoutsRead,
        Phase::PanesRestored,
        Phase::FrontPaneReady,
        Phase::BrowserTabsRestored,
        Phase::TerminalsResumed,
    ];

    /// Where a phase stands in the chain. The front pane's own program, the
    /// browser tabs and the resumed terminals all follow the panes and none
    /// follows another: the wakes run behind the browser restore and finish
    /// whenever they do.
    pub(crate) fn rank(self) -> usize {
        match self {
            Phase::EngineLoaded | Phase::SettingsRead => 0,
            // Its place in the report; what it must follow is `precedes`'s.
            Phase::LedgerReady => 1,
            Phase::WebviewCreated => 2,
            Phase::RendererUp => 3,
            Phase::PageScriptLoaded => 4,
            Phase::FirstPaint => 5,
            Phase::StageRestored => 6,
            Phase::LayoutsRead => 7,
            Phase::PanesRestored => 8,
            // The engine starts with the first browser pane (low-spec 3): at
            // the boot that is the browser restore's, after the panes.
            Phase::FrontPaneReady
            | Phase::BrowserTabsRestored
            | Phase::ChromiumReady
            | Phase::FirstBrowserTab
            | Phase::TerminalsResumed => 9,
        }
    }

    /// Whether a healthy boot reaches this phase before `later`.
    ///
    /// The ledger is opened on a thread of its own once the settings are read,
    /// and the stored layouts are the first thing that asks it: between the
    /// two, the window comes up and paints on either side of it.
    fn precedes(self, later: Phase) -> bool {
        match (self, later) {
            (Phase::LedgerReady, _) => later.rank() >= Phase::LayoutsRead.rank(),
            (_, Phase::LedgerReady) => self.rank() == Phase::SettingsRead.rank(),
            _ => self.rank() < later.rank(),
        }
    }

    /// A phase a healthy boot may never reach: no browser tab was stored, so
    /// no browser pane opened and the engine never started (low-spec 3), and
    /// only macOS loads the engine's library, before the settings.
    pub(crate) fn optional(self) -> bool {
        matches!(
            self,
            Phase::EngineLoaded | Phase::FirstBrowserTab | Phase::ChromiumReady
        )
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Phase::EngineLoaded => "engine_loaded",
            Phase::ChromiumReady => "chromium_ready",
            Phase::SettingsRead => "settings_read",
            Phase::LedgerReady => "ledger_ready",
            Phase::WebviewCreated => "webview_created",
            Phase::RendererUp => "renderer_up",
            Phase::PageScriptLoaded => "page_script_loaded",
            Phase::FirstPaint => "first_paint",
            Phase::StageRestored => "stage_restored",
            Phase::LayoutsRead => "layouts_read",
            Phase::PanesRestored => "panes_restored",
            Phase::FrontPaneReady => "front_pane_ready",
            Phase::BrowserTabsRestored => "browser_tabs_restored",
            Phase::FirstBrowserTab => "first_browser_tab",
            Phase::TerminalsResumed => "terminals_resumed",
        }
    }

    pub(crate) fn from_page_key(key: &str) -> Option<Phase> {
        Phase::FROM_PAGE
            .into_iter()
            .find(|phase| phase.key() == key)
    }
}

/// What has been reached so far. Pure data, so the order and the shape of the
/// file can be pinned without a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Timeline {
    reached: Vec<(Phase, u64)>,
    /// The finer steps, in the order they were reached.
    steps: Vec<(&'static str, u64)>,
}

impl Timeline {
    /// First report wins: a phase reached twice (the page reloads) keeps the
    /// number of the boot, not of the reload.
    pub(crate) fn record(&mut self, phase: Phase, at_ms: u64) -> bool {
        if self.at(phase).is_some() {
            return false;
        }
        self.reached.push((phase, at_ms));
        true
    }

    pub(crate) fn at(&self, phase: Phase) -> Option<u64> {
        self.reached
            .iter()
            .find(|(held, _)| *held == phase)
            .map(|(_, at_ms)| *at_ms)
    }

    /// The first report of a step wins, as a phase's does.
    fn note_step(&mut self, name: &'static str, at_ms: u64) {
        if self.steps.iter().all(|(held, _)| *held != name) {
            self.steps.push((name, at_ms));
        }
    }

    pub(crate) fn complete(&self) -> bool {
        Phase::ORDER
            .iter()
            .filter(|phase| !phase.optional())
            .all(|phase| self.at(*phase).is_some())
    }

    /// The reached phases that came earlier than a phase that must precede
    /// them — work put back in front of something it should follow. Phases
    /// of equal [`Phase::rank`] may land in either order.
    pub(crate) fn out_of_order(&self) -> Vec<Phase> {
        Phase::ORDER
            .into_iter()
            .filter(|phase| {
                let Some(at_ms) = self.at(*phase) else {
                    return false;
                };
                Phase::ORDER.into_iter().any(|before| {
                    before.precedes(*phase)
                        && self.at(before).is_some_and(|reached| reached > at_ms)
                })
            })
            .collect()
    }

    pub(crate) fn to_json(&self) -> serde_json::Value {
        let mut phases = serde_json::Map::new();
        for phase in Phase::ORDER {
            phases.insert(
                phase.key().to_string(),
                self.at(phase)
                    .map_or(serde_json::Value::Null, serde_json::Value::from),
            );
        }
        serde_json::json!({
            "version": TIMELINE_VERSION,
            "app_version": env!("CARGO_PKG_VERSION"),
            "unit": "ms since main began",
            "complete": self.complete(),
            "phases": phases,
            "steps": self
                .steps
                .iter()
                .map(|(name, at_ms)| ((*name).to_string(), serde_json::Value::from(*at_ms)))
                .collect::<serde_json::Map<_, _>>(),
        })
    }

    pub(crate) fn log_line(&self) -> String {
        let mut line = String::from(LOG_TAG);
        for phase in Phase::ORDER {
            match self.at(phase) {
                Some(at_ms) => line.push_str(&format!(" {}={at_ms}", phase.key())),
                None => line.push_str(&format!(" {}=-", phase.key())),
            }
        }
        // A phase reached before something it must follow is named in the
        // line, so a boot that put work back in front of the paint says so in
        // the log without anybody having to read the numbers.
        let early: Vec<&str> = self.out_of_order().into_iter().map(Phase::key).collect();
        if !early.is_empty() {
            line.push_str(&format!(" out_of_order={}", early.join(",")));
        }
        for (at, (name, at_ms)) in self.steps.iter().enumerate() {
            line.push_str(if at == 0 { " | " } else { " " });
            line.push_str(&format!("{name}={at_ms}"));
        }
        line
    }
}

struct Recorder {
    started: Instant,
    timeline: Mutex<Timeline>,
    root: OnceLock<PathBuf>,
}

fn recorder() -> &'static Recorder {
    static RECORDER: OnceLock<Recorder> = OnceLock::new();
    RECORDER.get_or_init(|| Recorder {
        started: Instant::now(),
        timeline: Mutex::new(Timeline::default()),
        root: OnceLock::new(),
    })
}

/// The first line of `main`: the clock starts here, so what the system did
/// before it is in no number.
pub(crate) fn begin() {
    let _ = recorder();
}

/// Where the file and the log line go. Phases reached before this is known
/// are held in memory and written as soon as it is.
pub(crate) fn set_root(local_data_root: &Path) {
    let recorder = recorder();
    if recorder.root.set(local_data_root.to_path_buf()).is_ok() {
        let snapshot = recorder
            .timeline
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .clone();
        write_file(local_data_root, &snapshot);
    }
}

/// Milliseconds since `main` began.
fn now_ms(recorder: &Recorder) -> u64 {
    u64::try_from(recorder.started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Note a finer step inside a phase. Held in memory: the next [`mark`] writes
/// it out with the phase it led to.
pub(crate) fn step(name: &'static str) {
    let recorder = recorder();
    let at_ms = now_ms(recorder);
    recorder
        .timeline
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .note_step(name, at_ms);
}

/// Reach a phase now. Cheap and safe from any thread; the file is rewritten
/// (a few hundred bytes) and the log line goes out once, when the last phase
/// lands.
pub(crate) fn mark(phase: Phase) {
    let recorder = recorder();
    let at_ms = now_ms(recorder);
    let (fresh, snapshot) = {
        let mut held = recorder
            .timeline
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let fresh = held.record(phase, at_ms);
        (fresh, held.clone())
    };
    if !fresh {
        return;
    }
    let Some(root) = recorder.root.get() else {
        return;
    };
    write_file(root, &snapshot);
    if snapshot.complete() {
        crate::note_window_event(root, &snapshot.log_line());
    }
}

fn write_file(root: &Path, timeline: &Timeline) {
    let Ok(bytes) = serde_json::to_vec(&timeline.to_json()) else {
        return;
    };
    let target = root.join(TIMELINE_FILE);
    let staged = root.join(format!("{TIMELINE_FILE}.tmp"));
    if std::fs::write(&staged, bytes).is_ok() {
        let _ = std::fs::rename(&staged, &target);
    }
}

/// The page reports its own phases here: it is the only side that knows when
/// its script ran, when it first painted and when its panes are back.
#[tauri::command(async)]
pub(crate) fn boot_phase(app: tauri::AppHandle, phase: String) -> Result<(), String> {
    let known = Phase::from_page_key(&phase)
        .ok_or_else(|| "that is not a phase the page reports".to_string())?;
    mark(known);
    // The browser engine does not start here (low-spec 3). It used to start
    // right after the first paint on every boot: on a low-spec machine about
    // 1.5 s of main thread (t-20078) and three helper processes (89 MiB on
    // 2026-11-05) for a window that may never open a browser pane, and a
    // signed copy of the app (t-20243) beside them. The first browser pane
    // starts it (`begin_create_pane`).
    let _ = app;
    // And the signed copies of this app that earlier starts left behind
    // (t-20243) are swept — once, on a thread of its own, at the lowest
    // priority there is. Only macOS has such copies.
    #[cfg(target_os = "macos")]
    if known == Phase::FirstPaint {
        crate::code_sign_clone::sweep_after_first_paint(recorder().root.get().cloned());
    }
    Ok(())
}

#[cfg(test)]
#[path = "boot_profile.rs"]
mod boot_profile;

#[cfg(test)]
mod tests {
    use super::*;

    fn full(offset: u64) -> Timeline {
        let mut timeline = Timeline::default();
        for (step, phase) in Phase::ORDER.into_iter().enumerate() {
            timeline.record(phase, offset + step as u64 * 10);
        }
        timeline
    }

    #[test]
    fn the_phases_are_these_in_this_order() {
        let keys: Vec<_> = Phase::ORDER.iter().map(|phase| phase.key()).collect();
        assert_eq!(
            keys,
            [
                "engine_loaded",
                "settings_read",
                "ledger_ready",
                "webview_created",
                "renderer_up",
                "page_script_loaded",
                "first_paint",
                "stage_restored",
                "layouts_read",
                "panes_restored",
                "front_pane_ready",
                "browser_tabs_restored",
                "chromium_ready",
                "first_browser_tab",
                "terminals_resumed",
            ]
        );
    }

    #[test]
    fn the_first_paint_comes_before_any_restore() {
        let at = |phase: Phase| Phase::ORDER.iter().position(|held| *held == phase);
        assert!(at(Phase::FirstPaint) < at(Phase::PanesRestored));
        assert!(at(Phase::FirstPaint) < at(Phase::TerminalsResumed));
        assert!(at(Phase::PanesRestored) < at(Phase::TerminalsResumed));
    }

    #[test]
    fn the_browser_restore_and_the_resumes_may_finish_in_either_order() {
        let mut timeline = full(0);
        let resumed = timeline.at(Phase::TerminalsResumed).expect("resumed");
        let browsers = timeline.at(Phase::BrowserTabsRestored).expect("browsers");
        assert!(browsers < resumed);
        timeline
            .reached
            .retain(|(held, _)| *held != Phase::BrowserTabsRestored);
        timeline.record(Phase::BrowserTabsRestored, resumed + 500);
        assert!(timeline.out_of_order().is_empty());
    }

    /// The ledger opens behind the window (t-221555): it may be ready before
    /// the page exists or after the first paint, never after the layouts that
    /// are read against it.
    #[test]
    fn the_ledger_may_open_on_either_side_of_the_first_paint_but_before_the_layouts() {
        let with_ledger_at = |at_ms: u64| {
            let mut timeline = full(0);
            timeline
                .reached
                .retain(|(held, _)| *held != Phase::LedgerReady);
            timeline.record(Phase::LedgerReady, at_ms);
            timeline.out_of_order()
        };
        let whole = full(0);
        let at = |phase| whole.at(phase).expect("reached");
        assert!(with_ledger_at(at(Phase::SettingsRead) + 1).is_empty());
        assert!(with_ledger_at(at(Phase::FirstPaint) + 1).is_empty());
        assert!(with_ledger_at(at(Phase::LayoutsRead) - 1).is_empty());
        assert!(with_ledger_at(at(Phase::LayoutsRead) + 1).contains(&Phase::LayoutsRead));
        assert_eq!(
            with_ledger_at(at(Phase::SettingsRead) - 1),
            vec![Phase::LedgerReady]
        );
    }

    /// The setup hook holds the main thread, and the page loads only when it
    /// returns: the ledger's store — two seconds of it on a long-lived machine
    /// — is not opened there, and the hooks still are, because an agent
    /// started before them lives without them.
    #[test]
    fn the_setup_opens_the_hooks_itself_and_the_ledger_behind_the_window() {
        let main = include_str!("main.rs");
        let setup = &main[main.find(".setup(move |app| {").expect("setup")..];
        let setup = &setup[..setup
            .find(".build(tauri::generate_context!())")
            .expect("build")];
        assert!(setup.contains("orchestration::open_behind_the_window("));
        assert!(
            !setup.contains("orchestration::open("),
            "the setup hook opens the ledger again: the page waits for it"
        );
        assert!(setup.contains("hooks::start(&local_data_root)"));
    }

    #[test]
    fn a_healthy_boot_is_complete_and_in_order() {
        let timeline = full(5);
        assert!(timeline.complete());
        assert!(timeline.out_of_order().is_empty());
    }

    #[test]
    fn a_restore_that_finished_before_the_first_paint_is_named() {
        let mut timeline = Timeline::default();
        for (phase, at_ms) in [
            (Phase::SettingsRead, 10),
            (Phase::PanesRestored, 20),
            (Phase::FirstPaint, 30),
        ] {
            timeline.record(phase, at_ms);
        }
        assert_eq!(timeline.out_of_order(), vec![Phase::PanesRestored]);
    }

    #[test]
    fn the_first_report_of_a_phase_is_kept() {
        let mut timeline = Timeline::default();
        assert!(timeline.record(Phase::FirstPaint, 100));
        assert!(!timeline.record(Phase::FirstPaint, 9_000));
        assert_eq!(timeline.at(Phase::FirstPaint), Some(100));
    }

    #[test]
    fn the_file_holds_only_the_phase_names_and_numbers() {
        let json = full(0).to_json();
        let phases = json["phases"].as_object().expect("phases object");
        assert_eq!(phases.len(), Phase::ORDER.len());
        let top: Vec<_> = json.as_object().expect("object").keys().cloned().collect();
        for key in &top {
            assert!(
                [
                    "version",
                    "app_version",
                    "unit",
                    "complete",
                    "phases",
                    "steps"
                ]
                .contains(&key.as_str()),
                "unexpected key {key}"
            );
        }
        assert!(phases.values().all(serde_json::Value::is_number));
    }

    #[test]
    fn a_step_is_kept_once_beside_the_phases_and_judges_no_order() {
        let mut timeline = full(0);
        let whole = timeline.log_line();
        timeline.note_step("store_open", 3);
        timeline.note_step("store_open", 900);
        assert_eq!(timeline.to_json()["steps"]["store_open"], 3);
        assert!(timeline.out_of_order().is_empty());
        assert!(timeline.complete());
        assert_eq!(timeline.log_line(), format!("{whole} | store_open=3"));
    }

    #[test]
    fn an_unreached_phase_is_null_in_the_file_and_a_dash_in_the_line() {
        let mut timeline = Timeline::default();
        timeline.record(Phase::SettingsRead, 7);
        assert!(timeline.to_json()["phases"]["first_paint"].is_null());
        assert!(timeline.log_line().contains("settings_read=7"));
        assert!(timeline.log_line().contains("first_paint=-"));
        assert!(!timeline.complete());
    }

    #[test]
    fn the_page_may_report_its_own_phases_and_no_others() {
        for phase in Phase::FROM_PAGE {
            assert_eq!(Phase::from_page_key(phase.key()), Some(phase));
        }
        assert_eq!(Phase::from_page_key("settings_read"), None);
        assert_eq!(Phase::from_page_key("/Users/somebody"), None);
    }

    #[test]
    fn the_file_is_written_where_it_is_told_and_the_line_is_the_log() {
        let root = std::env::temp_dir().join(format!("boot-timeline-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("root");
        write_file(&root, &full(1));
        let text = std::fs::read_to_string(root.join(TIMELINE_FILE)).expect("file");
        let json: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(json["complete"], true);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The page's side of the contract, read from its source: the marks are
    /// made in the order the timeline names, and the first paint is asked for
    /// before the restore is awaited — so work put back in front of the first
    /// paint goes red here and not only in a number on somebody's machine.
    #[test]
    fn the_page_marks_its_phases_in_order_and_paints_before_it_restores() {
        let shell = include_str!("../../../ui/shell.js");
        let boot = &shell[shell.find("async function boot() {").expect("boot")..];
        let mark_at = |needle: &str, from: usize| {
            from + boot[from..]
                .find(needle)
                .unwrap_or_else(|| panic!("boot never reaches {needle}"))
        };
        let paint = mark_at("await paintFirstFrame();", 0);
        let restore = mark_at("await restoreActiveWorktreeTab();", paint);
        let panes = mark_at("markBootPhase(\"panes_restored\");", restore);
        let front = mark_at("markBootPhase(\"front_pane_ready\")", panes);
        let browsers = mark_at("markBootPhase(\"browser_tabs_restored\");", panes);
        let resumed = mark_at("markBootPhase(\"terminals_resumed\")", panes);
        assert!(paint < restore && restore < panes && panes < browsers && panes < resumed);
        assert!(panes < front && front < browsers);
        // The restore's own steps are marked where they happen.
        let status = include_str!("../../../ui/shell-status.js");
        let term = include_str!("../../../ui/shell-term.js");
        assert!(status.contains("markBootPhase(\"stage_restored\");"));
        assert!(term.contains("markBootPhase(\"layouts_read\");"));
        // No restore call may precede the paint mark inside `boot`.
        for restoring in ["restoreActiveWorktreeTab()", "restoreStandingWorkspaces()"] {
            assert!(
                boot.find(restoring).is_some_and(|at| at > paint),
                "{restoring} runs before the first paint is asked for"
            );
        }
        for phase in Phase::FROM_PAGE {
            assert!(
                shell.contains(&format!("markBootPhase(\"{}\")", phase.key()))
                    || status.contains(&format!("markBootPhase(\"{}\")", phase.key()))
                    || term.contains(&format!("markBootPhase(\"{}\")", phase.key())),
                "the page never reports {}",
                phase.key()
            );
        }
    }

    /// Low-spec 3: the engine starts with the first browser pane, never at
    /// setup and never because the window painted. A boot with no browser
    /// pane is complete without it.
    #[test]
    fn the_engine_is_started_by_the_first_browser_pane_and_never_at_boot() {
        let at = |phase: Phase| Phase::ORDER.iter().position(|held| *held == phase);
        assert!(at(Phase::FirstPaint) < at(Phase::ChromiumReady));
        assert!(at(Phase::PanesRestored) < at(Phase::ChromiumReady));
        assert!(Phase::ChromiumReady.optional());
        let mut timeline = full(5);
        timeline.reached.retain(|(held, _)| !held.optional());
        assert!(
            timeline.complete(),
            "a boot without a browser pane is not complete"
        );
        let main = include_str!("main.rs");
        let setup = &main[main.find(".setup(move |app| {").expect("setup")..];
        let setup = &setup[..setup
            .find(".build(tauri::generate_context!())")
            .expect("build")];
        assert!(
            !setup.contains("chromium_browser::initialize("),
            "setup starts Chromium again: the first paint waits for it"
        );
        assert!(setup.contains("chromium_browser::defer_initialize("));
        let this = include_str!("boot_timeline.rs");
        let phase = &this[this.find("pub(crate) fn boot_phase(").expect("boot_phase")..];
        let phase = &phase[..phase.find("\n}\n").expect("its end")];
        assert!(
            !phase.contains("chromium_browser::") && !phase.contains("initialize"),
            "the paint starts the browser engine again:\n{phase}"
        );
        let engine = include_str!("chromium_browser.rs");
        let begin = &engine[engine.find("fn begin_create_pane(").expect("begin")..];
        assert!(
            begin[..begin.find("INITIALIZED.load").expect("check") + 200]
                .contains("ensure_initialized(&options.app)"),
            "a browser pane no longer starts the engine"
        );
    }

    #[test]
    fn a_waiting_conversation_says_its_turn_and_forgets_it_when_it_wakes() {
        let term = include_str!("../../../ui/shell-term.js");
        let status = include_str!("../../../ui/shell-status.js");
        assert!(term.contains("tab.wakeOrder = at + 1;"));
        assert!(term.contains("delete tab.wakeOrder;"));
        assert!(status.contains("tab.wakingOrder"));
    }
}
