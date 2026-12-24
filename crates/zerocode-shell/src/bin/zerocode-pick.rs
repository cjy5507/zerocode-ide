//! The native file panel, in a process of its own.
//!
//! The window never opens `NSOpenPanel` again. The panel is a remote view:
//! the thread that opens it waits, synchronously, for AppKit's
//! `openAndSavePanelService` to come up and connect, and on macOS 26 that
//! service raises an AutoFill shield on top. Opened on the window's main
//! thread, that wait was the window not painting and not hearing clicks —
//! three force-quits on one road (t-2488 2026-09-05 02:49; 09-06 17:15;
//! 09-07 11:38). Opened here, the same wait is this process's, and the
//! window stays free to paint, to say the panel is late, to bring this
//! process forward, and to kill it.
//!
//! Contract: [`zerocode_core::pick`] — the request on `argv`, the answer on
//! stdout one path per line, nothing at all for a dismissal, exit 0 either
//! way. Exit 2 is an argument the helper did not understand; exit 1 is a
//! panel it could not open. Bundled beside the window's executable, where
//! `zerocode-mirror` already lives.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::io::Write as _;
use std::process::ExitCode;

use zerocode_core::pick::{PickKind, PickRequest, format_answer};

fn main() -> ExitCode {
    let Some(asked) = asked() else {
        return ExitCode::SUCCESS;
    };
    let request = match asked {
        Ok(request) => request,
        Err(said) => {
            eprintln!("zerocode-pick: {said}");
            eprintln!(
                "usage: zerocode-pick --kind folder|folders|file|files [--start <dir>] \
                 [--title <words>] [--filter <name>=<ext>,<ext>]..."
            );
            return ExitCode::from(2);
        }
    };
    come_forward();
    raise_panel_when_it_stands();
    let answer = match ask(&request) {
        Ok(paths) => paths,
        Err(said) => {
            eprintln!("zerocode-pick: {said}");
            return ExitCode::from(1);
        }
    };
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(&answer)
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

/// What this process is asked for. `None`: it got ready and nobody asked.
fn asked() -> Option<Result<PickRequest, String>> {
    #[cfg(target_os = "macos")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|word| word == zerocode_core::pick::READY_FLAG)
    {
        return get_ready();
    }
    Some(PickRequest::parse_argv(std::env::args_os().skip(1)))
}

/// The slow part of opening a panel, done before anybody asks for one. The
/// first `NSOpenPanel` of a process starts macOS's panel service — 0.4 s of
/// the half second a person used to wait (2026-12-24) — and the next one is
/// up in a tenth of a second. So one is made here, never shown, and held to
/// the end; an empty line on stdout says so, and this waits for the request on
/// stdin. Nothing is on screen and this process is not activated: what the
/// person types meanwhile goes on going where it went.
#[cfg(target_os = "macos")]
fn get_ready() -> Option<Result<PickRequest, String>> {
    let mtm = objc2::MainThreadMarker::new()?;
    app_without_a_dock_tile(mtm);
    std::mem::forget(objc2_app_kit::NSOpenPanel::openPanel(mtm));
    writeln!(std::io::stdout()).ok()?;
    PickRequest::from_stdin(std::io::stdin().lock())
}

/// The panel, blocking this thread — which is the point. `Ok(empty)` is a
/// dismissal.
fn ask(request: &PickRequest) -> Result<Vec<u8>, String> {
    // The panel offers 「새 폴더」 because we say so, not because the dialog
    // crate's default happens to (rfd turns it on for folders today, and off
    // for files) — a person choosing where a project or a worktree goes often
    // has to make that folder first (2026-11-06: 「폴더생성하는게 어려워」).
    let mut dialog = rfd::FileDialog::new().set_can_create_directories(true);
    if let Some(start) = &request.start {
        dialog = dialog.set_directory(start);
    }
    if let Some(title) = &request.title {
        dialog = dialog.set_title(title);
    }
    for filter in &request.filters {
        let extensions: Vec<&str> = filter.extensions.iter().map(String::as_str).collect();
        dialog = dialog.add_filter(&filter.name, &extensions);
    }
    let paths = match request.kind {
        PickKind::Folder => dialog.pick_folder().into_iter().collect(),
        PickKind::Folders => dialog.pick_folders().unwrap_or_default(),
        PickKind::File => dialog.pick_file().into_iter().collect(),
        PickKind::Files => dialog.pick_files().unwrap_or_default(),
    };
    format_answer(&paths)
}

/// A bare process has no window to attach the panel to and no Dock tile to
/// click, so it asks to be the active application before the panel opens —
/// otherwise the panel comes up BEHIND the window that asked for it, which
/// is the shape of "hang" this whole road exists to end. Accessory policy:
/// active and key, without a Dock tile that bounces for a file panel.
#[cfg(target_os = "macos")]
fn come_forward() {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = app_without_a_dock_tile(mtm);
    activate(&app);
    read_until_active(&app);
}

/// The policy alone is a moment late: the bundle's Info.plist speaks for every
/// program in it, so this one checks in as a second ZeroCode and stands in the
/// Dock for half a second (measured 2026-12-24). Getting ready would show that
/// to a person who asked for nothing, so this process's copy of the plist says
/// it first.
#[cfg(target_os = "macos")]
fn app_without_a_dock_tile(
    mtm: objc2::MainThreadMarker,
) -> objc2::rc::Retained<objc2_app_kit::NSApplication> {
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::{NSBundle, NSMutableDictionary, NSNumber, ns_string};
    if let Some(Ok(info)) = NSBundle::mainBundle()
        .infoDictionary()
        .map(|info| info.downcast::<NSMutableDictionary>())
    {
        // SAFETY: a string key and a number, which is what a plist holds.
        unsafe {
            info.setObject_forKey(
                &NSNumber::new_bool(true),
                ProtocolObject::from_ref(ns_string!("LSUIElement")),
            );
        }
    }
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app
}

/// How long to wait for the word that this process is the active application.
/// It takes about 25 ms (measured 22–28); past this the panel opens all the
/// same, and the timer below asks again.
#[cfg(target_os = "macos")]
const ACTIVATION_WAIT_SECS: f64 = 1.0;

/// Read the word that we are the active application BEFORE the panel opens.
/// Opening it holds this thread for half a second, and while nobody reads,
/// a moving mouse fills this process's event queue: the window server then
/// throws the queue away whole, that word with it. The panel stood in front
/// of everything and never became key — New Folder, the sidebar and Open all
/// swallowed their clicks (2026-12-23) — and asking to be active again does
/// not bring the word back, because to the window server we already are.
#[cfg(target_os = "macos")]
fn read_until_active(app: &objc2_app_kit::NSApplication) {
    use objc2_app_kit::NSEventMask;
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
    let until = NSDate::dateWithTimeIntervalSinceNow(ACTIVATION_WAIT_SECS);
    while !app.isActive() {
        // SAFETY: a constant string AppKit exports for the life of the process.
        let mode = unsafe { NSDefaultRunLoopMode };
        let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&until),
            mode,
            true,
        ) else {
            return;
        };
        app.sendEvent(&event);
    }
}

/// Ask to be the active application. macOS 14 replaced the old call with a
/// cooperative one — the process that launched us is the active one and
/// yields — and ignores the old call from a process like this; before 14 the
/// old call is the only one there is. Both are asked, whichever the system
/// honors.
#[cfg(target_os = "macos")]
fn activate(app: &objc2_app_kit::NSApplication) {
    use objc2::runtime::NSObjectProtocol as _;
    if app.respondsToSelector(objc2::sel!(activate)) {
        app.activate();
    }
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// How often the timer looks for the panel, and how long it keeps looking
/// before giving up — a dialog that never opened has nothing to raise.
#[cfg(target_os = "macos")]
const PANEL_LOOK_INTERVAL_SECS: f64 = 0.2;
#[cfg(target_os = "macos")]
const PANEL_LOOKS: u32 = 25;

/// The panel is another application's window from the person's point of
/// view: this process is an accessory, so any window of the app they were
/// using can sit on top of the panel — on 2026-09-23 the iPhone Mirroring
/// window covered its Cancel/Open buttons and the person read the panel as
/// broken. Once the modal panel stands (the dialog crate runs it modally on
/// this thread), lift it to the modal-panel level, order it front and ask for
/// activation again. A timer on the modal run-loop mode is the one way to run
/// on this thread while the modal loop holds it.
#[cfg(target_os = "macos")]
fn raise_panel_when_it_stands() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSModalPanelRunLoopMode, NSModalPanelWindowLevel};
    use objc2_foundation::{NSDefaultRunLoopMode, NSRunLoop, NSTimer};
    use std::cell::Cell;
    use std::ptr::NonNull;
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let looks = Cell::new(0u32);
    let block = block2::RcBlock::new(move |timer: NonNull<NSTimer>| {
        let timer = unsafe { timer.as_ref() };
        let app = NSApplication::sharedApplication(mtm);
        looks.set(looks.get() + 1);
        if let Some(panel) = app.modalWindow() {
            panel.setLevel(NSModalPanelWindowLevel);
            panel.orderFrontRegardless();
            activate(&app);
            timer.invalidate();
        } else if looks.get() >= PANEL_LOOKS {
            timer.invalidate();
        }
    });
    // SAFETY: the timer fires on this thread's run loop only, in the modes
    // it is added to; the block touches AppKit on the main thread alone.
    let timer = unsafe {
        NSTimer::timerWithTimeInterval_repeats_block(PANEL_LOOK_INTERVAL_SECS, true, &block)
    };
    let run_loop = NSRunLoop::mainRunLoop();
    unsafe {
        run_loop.addTimer_forMode(&timer, NSModalPanelRunLoopMode);
        run_loop.addTimer_forMode(&timer, NSDefaultRunLoopMode);
    }
}

#[cfg(not(target_os = "macos"))]
fn raise_panel_when_it_stands() {}

#[cfg(not(target_os = "macos"))]
fn come_forward() {}
