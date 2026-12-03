//! The window the shell opens (`native_screen.rs`, `open_native_term`): the
//! line protocol on standard input and output, one terminal's screen drawn.
//!
//! It pulls at once, applies each answer's frames, and pulls again when the
//! shell says the screen is dirty — one pull in flight (`session.rs`). Its
//! window opens on the first frame, sized to the grid. When the shell closes
//! its input (the terminal ended), it ends.
//!
//! `--trace PATH` is for tests: no window on screen, each answer drawn at once
//! by hand, and what was painted written to PATH, one line a draw. With it,
//! `--close-after-draw N` closes the window after its Nth draw, the way its
//! close button does.

use std::cell::RefCell;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::rc::Rc;

use futures::channel::mpsc;
use futures::{SinkExt, StreamExt};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};
use serde_json::json;

use crate::model::Screen;
use crate::paint::{Painter, Record};
use crate::protocol::{self, FromShell};
use crate::session::Session;
use crate::theme::Theme;
use crate::view::{Shared, TerminalView};
use crate::{fonts, policy};

pub const TITLE: &str = "ZeroCode terminal (read only)";
/// Longest line accepted from the shell, matching `native_screen.rs`.
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum queued lines waiting for the app loop, matching `native_screen.rs`.
pub const QUEUE_LINES: usize = 64;

#[derive(Debug, Default)]
pub struct Options {
    /// Draw by hand in a window never shown, and write what was painted here.
    pub trace: Option<PathBuf>,
    /// With `trace`: close the window after this draw.
    pub close_after_draw: Option<usize>,
}

/// Reads the shell's lines on a thread of its own, into the app's loop. The
/// stream ends when the input does or a line exceeds [`MAX_LINE_BYTES`].
fn read_input() -> mpsc::Receiver<String> {
    spawn_reader(std::io::stdin(), MAX_LINE_BYTES, QUEUE_LINES)
}

/// Reads one newline-delimited line up to `max_bytes` (including its newline).
/// Returns `Ok(None)` at EOF and `Err(())` when a line exceeds `max_bytes`.
fn read_bounded_line(
    input: &mut impl BufRead,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Option<String>, ()> {
    buf.clear();
    let limit = max_bytes.saturating_add(1) as u64;
    match input.by_ref().take(limit).read_until(b'\n', buf) {
        Ok(0) => Ok(None),
        Ok(_) if buf.len() > max_bytes => Err(()),
        Ok(_) => {
            let text = String::from_utf8_lossy(buf);
            Ok(Some(text.trim_end_matches(['\r', '\n']).to_string()))
        }
        Err(_) => Ok(None),
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    reader: R,
    max_line_bytes: usize,
    queue_cap: usize,
) -> mpsc::Receiver<String> {
    let (mut lines, received) = mpsc::channel(queue_cap);
    std::thread::spawn(move || {
        let mut input = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            match read_bounded_line(&mut input, &mut line, max_line_bytes) {
                Ok(Some(text)) => {
                    if futures::executor::block_on(lines.send(text)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(()) => {
                    eprintln!("terminal-window: input line exceeded {max_line_bytes} bytes");
                    break;
                }
            }
        }
    });
    received
}

/// One line to the shell. False when the shell no longer reads.
fn say(line: &str) -> bool {
    let mut out = std::io::stdout().lock();
    out.write_all(line.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush())
        .is_ok()
}

struct Open {
    handle: WindowHandle<TerminalView>,
    shared: Shared,
}

/// Whether a platform window viewport holds the full `(rows, cols)` grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportFit {
    pub rows: usize,
    pub cols: usize,
    pub needed: (f32, f32),
    pub viewport: (f32, f32),
    pub most_rows: usize,
    pub most_cols: usize,
    pub fits: bool,
}

impl ViewportFit {
    pub fn check(rows: usize, cols: usize, cell: (f32, f32), viewport: (f32, f32)) -> Self {
        let (cw, ch) = cell;
        let needed = (cols as f32 * cw, rows as f32 * ch);
        let fits = viewport.0.is_finite()
            && viewport.1.is_finite()
            && needed.0.is_finite()
            && needed.1.is_finite()
            && needed.0 <= viewport.0 + 0.5
            && needed.1 <= viewport.1 + 0.5;
        let most_rows = if ch > 0.0 && viewport.1.is_finite() {
            ((viewport.1 + 0.5) / ch).floor().max(0.0) as usize
        } else {
            0
        };
        let most_cols = if cw > 0.0 && viewport.0.is_finite() {
            ((viewport.0 + 0.5) / cw).floor().max(0.0) as usize
        } else {
            0
        };
        Self {
            rows,
            cols,
            needed,
            viewport,
            most_rows,
            most_cols,
            fits,
        }
    }

    pub fn warning(&self) -> Option<String> {
        if self.fits {
            return None;
        }
        Some(format!(
            "viewport {:.0}×{:.0} is smaller than grid {}×{} ({:.0}×{:.0}); at most {}×{} fits",
            self.viewport.0,
            self.viewport.1,
            self.rows,
            self.cols,
            self.needed.0,
            self.needed.1,
            self.most_rows,
            self.most_cols,
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenChange {
    Opened,
    Updated { resized: bool },
}

#[derive(Debug, Default)]
struct LineEffect {
    pull: Option<bool>,
    theme: Option<Theme>,
    screen_changed: Option<ScreenChange>,
    quit: bool,
}

#[derive(Default)]
struct ChannelCore {
    session: Session,
    has_theme: bool,
    bound_term: Option<zerocode_pty::TermId>,
    screen: Option<Rc<RefCell<Screen>>>,
    unread: usize,
    warned_clip: Option<(usize, usize, i32, i32)>,
}

impl ChannelCore {
    fn start(&mut self) -> bool {
        self.session.start()
    }

    fn check_viewport(&mut self, cell: (f32, f32), viewport: (f32, f32)) -> Option<ViewportFit> {
        let fit = {
            let screen = self.screen.as_ref()?.borrow();
            ViewportFit::check(screen.rows, screen.cols, cell, viewport)
        };
        if let Some(warning) = fit.warning() {
            let key = (
                fit.rows,
                fit.cols,
                fit.viewport.0.round() as i32,
                fit.viewport.1.round() as i32,
            );
            if self.warned_clip != Some(key) {
                eprintln!("terminal-window: {warning}");
                self.warned_clip = Some(key);
            }
        } else {
            self.warned_clip = None;
        }
        Some(fit)
    }

    fn step(&mut self, line: &str) -> LineEffect {
        let mut effect = LineEffect::default();
        match protocol::parse(line) {
            Ok(FromShell::Look { look }) => match Theme::from_look(&look) {
                Ok(theme) => {
                    self.has_theme = true;
                    effect.theme = Some(theme);
                }
                Err(why) => {
                    eprintln!("terminal-window: the look: {why}");
                    effect.quit = true;
                }
            },
            Ok(FromShell::Dirty) => {
                effect.pull = self.session.dirty();
            }
            Ok(FromShell::Frames { pulled }) => {
                if !self.session.is_flying() {
                    self.unread += 1;
                    return effect;
                }
                let (drawn, change) = self.apply_frames(pulled);
                effect.screen_changed = change;
                effect.pull = self.session.frames(drawn);
            }
            Ok(FromShell::Text { .. }) => {}
            Err(_) => {
                self.unread += 1;
                effect.pull = self.session.parse_error();
            }
        }
        effect
    }

    fn apply_frames(&mut self, pulled: protocol::Pulled) -> (bool, Option<ScreenChange>) {
        let mut answer_term = self.bound_term;
        for screen in &pulled.screens {
            match answer_term {
                Some(expected) if expected != screen.term => {
                    eprintln!(
                        "terminal-window: refused frames for terminal {} (bound to {expected})",
                        screen.term
                    );
                    return (false, None);
                }
                None => answer_term = Some(screen.term),
                Some(_) => {}
            }
        }
        let frames: Vec<_> = pulled
            .screens
            .into_iter()
            .flat_map(|screen| screen.frames)
            .collect();
        if frames.is_empty() {
            return (true, None);
        }
        let (screen, opened) = match &self.screen {
            Some(screen) => (Rc::clone(screen), false),
            None => {
                if !self.has_theme {
                    // No look yet: the shell says it first, so this is not its line.
                    return (false, None);
                }
                if !frames[0].full {
                    eprintln!("terminal-window: first frame before open was not full");
                    return (false, None);
                }
                let (rows, cols) = frames[0].size;
                if let Err(why) = crate::model::validate_size(rows, cols) {
                    eprintln!("terminal-window: a frame was not drawn: {}", why.0);
                    return (false, None);
                }
                (Rc::new(RefCell::new(Screen::new(rows, cols))), true)
            }
        };
        self.bound_term = answer_term;
        let mut drawn = true;
        let before = {
            let screen = screen.borrow();
            (screen.rows, screen.cols)
        };
        for frame in &frames {
            if let Err(why) = screen.borrow_mut().apply(frame) {
                eprintln!("terminal-window: a frame was not drawn: {}", why.0);
                drawn = false;
                break;
            }
        }
        let after = {
            let screen = screen.borrow();
            (screen.rows, screen.cols)
        };
        if opened {
            self.screen = Some(screen);
            (drawn, Some(ScreenChange::Opened))
        } else {
            (
                drawn,
                Some(ScreenChange::Updated {
                    resized: after != before,
                }),
            )
        }
    }
}

struct Live {
    options: Options,
    core: ChannelCore,
    theme: Option<Theme>,
    family: String,
    open: Option<Open>,
    trace: Option<File>,
    draws: usize,
    /// `Painter::rows_ever` at the last trace line.
    rows_seen: usize,
}

impl Live {
    /// One line from the shell; false when the window should end.
    fn line(&mut self, line: &str, cx: &mut App) -> bool {
        let effect = self.core.step(line);
        if effect.quit {
            return false;
        }
        if let Some(theme) = effect.theme {
            let (family, _) = fonts::choose(cx, &theme.families, &[]);
            self.family = family;
            self.theme = Some(theme);
        }
        if let Some(change) = effect.screen_changed
            && !self.sync_window(change, cx)
        {
            return false;
        }
        if let Some(resync) = effect.pull {
            return say(protocol::pull_line(resync));
        }
        true
    }

    fn sync_window(&mut self, change: ScreenChange, cx: &mut App) -> bool {
        let (handle, shared) = match change {
            ScreenChange::Opened => {
                let (Some(theme), Some(screen)) = (self.theme.clone(), self.core.screen.clone())
                else {
                    return false;
                };
                let shared = self.shared(theme, screen);
                // GPUI draws a window once as it opens (`App::open_window`).
                // Opened on the first answer's screen, that draw paints it, and
                // nothing is painted again for what the answer changed.
                shared.screen.borrow_mut().take_changed();
                let Some(open) = self.open_window(&shared, cx) else {
                    self.core.screen = None;
                    return false;
                };
                let handle = open.handle;
                self.open = Some(open);
                if !self.verify_window_viewport(handle, &shared, cx) {
                    return false;
                }
                (handle, shared)
            }
            ScreenChange::Updated { resized } => {
                let Some(open) = self.open.as_ref() else {
                    return false;
                };
                let handle = open.handle;
                let shared = open.shared.clone();
                if resized {
                    let (rows, cols) = {
                        let screen = shared.screen.borrow();
                        (screen.rows, screen.cols)
                    };
                    let (cw, ch) = shared.painter.borrow().cell_size();
                    let resized_vp = handle.update(cx, |_, window, _| {
                        window.resize(size(px(cols as f32 * cw), px(rows as f32 * ch)));
                        window.viewport_size()
                    });
                    match resized_vp {
                        Ok(vp) => {
                            let _ = self
                                .core
                                .check_viewport((cw, ch), (vp.width.as_f32(), vp.height.as_f32()));
                        }
                        Err(_) => return false,
                    }
                }
                (handle, shared)
            }
        };
        if handle.update(cx, |view, _, cx| view.take_changes(cx)).is_err() {
            return false;
        }
        if self.options.trace.is_some() {
            self.draw_by_hand(handle.into(), &shared, cx);
        }
        true
    }

    fn verify_window_viewport(
        &mut self,
        handle: WindowHandle<TerminalView>,
        shared: &Shared,
        cx: &mut App,
    ) -> bool {
        let cell = shared.painter.borrow().cell_size();
        match handle.update(cx, |_, window, _| window.viewport_size()) {
            Ok(vp) => {
                let _ = self
                    .core
                    .check_viewport(cell, (vp.width.as_f32(), vp.height.as_f32()));
                true
            }
            Err(_) => false,
        }
    }

    /// The screen and its painter, made before the window that draws them.
    fn shared(&self, theme: Theme, screen: Rc<RefCell<Screen>>) -> Shared {
        let mut painter = Painter::new(theme, self.family.clone(), true);
        if self.options.trace.is_some() {
            painter.record = Some(Record::default());
        }
        Shared {
            screen,
            painter: Rc::new(RefCell::new(painter)),
        }
    }

    fn open_window(&self, shared: &Shared, cx: &mut App) -> Option<Open> {
        let (rows, cols) = {
            let screen = shared.screen.borrow();
            (screen.rows, screen.cols)
        };
        let (cw, ch) = shared.painter.borrow().cell_size();
        let grid = size(px(cols as f32 * cw), px(rows as f32 * ch));
        let hidden = self.options.trace.is_some();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, grid, cx))),
            titlebar: Some(TitlebarOptions {
                title: Some(TITLE.into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            show: !hidden,
            // Read only: it takes no keys yet, so it takes no keyboard.
            focus: false,
            is_resizable: false,
            ..Default::default()
        };
        let view_shared = shared.clone();
        match cx.open_window(options, |_, cx| {
            cx.new(|_| TerminalView::new(view_shared, true))
        }) {
            Ok(handle) => Some(Open {
                handle,
                shared: shared.clone(),
            }),
            Err(error) => {
                eprintln!("terminal-window: open the window: {error}");
                None
            }
        }
    }

    /// Draws the hidden window now and writes what each row holds.
    fn draw_by_hand(&mut self, window: AnyWindowHandle, shared: &Shared, cx: &mut App) {
        // Through the window, not the view: drawing renders the root view,
        // which must not be borrowed while it does.
        let drawn = cx.update_window(window, |_, window, cx| {
            let clear = window.draw(cx);
            clear.clear(cx);
            window.viewport_size()
        });
        let Ok(viewport) = drawn else {
            return;
        };
        let cell = shared.painter.borrow().cell_size();
        let fit = self
            .core
            .check_viewport(cell, (viewport.width.as_f32(), viewport.height.as_f32()));
        self.draws += 1;
        let Some(trace) = &mut self.trace else {
            return;
        };
        let painter = shared.painter.borrow();
        let screen = shared.screen.borrow();
        let rows_painted = painter.rows_ever - self.rows_seen;
        self.rows_seen = painter.rows_ever;
        let line = json!({
            "draw": self.draws,
            "rowsPainted": rows_painted,
            "glyphs": painter.count.glyphs,
            "size": [screen.rows, screen.cols],
            "cursor": [screen.cursor.0, screen.cursor.1],
            "rows": painter.record.as_ref().map(Record::row_texts).unwrap_or_default(),
            "unread": self.core.unread,
            "activationPolicy": policy::current(cx),
            "viewportFits": fit.map(|f| f.fits),
            "viewport": [viewport.width.as_f32(), viewport.height.as_f32()],
            "mostFit": fit.map(|f| [f.most_rows, f.most_cols]),
        });
        let _ = writeln!(trace, "{line}");
        let _ = trace.flush();
        if self.options.close_after_draw == Some(self.draws) {
            let _ = cx.update_window(window, |_, window, _| window.remove_window());
        }
    }
}

/// Runs the window until the shell closes its input.
pub fn run(options: Options) {
    let hidden = options.trace.is_some();
    let trace = match &options.trace {
        Some(path) => match File::create(path) {
            Ok(file) => Some(file),
            Err(error) => {
                eprintln!("terminal-window: {}: {error}", path.display());
                std::process::exit(2);
            }
        },
        None => None,
    };
    let input = read_input();
    let app = if hidden {
        match policy::out_of_the_way() {
            Ok(app) => app,
            Err(why) => {
                eprintln!("terminal-window: activation policy: {why}");
                std::process::exit(2);
            }
        }
    } else {
        gpui_platform::application()
    };
    // Closing the window ends it, on macOS too, where GPUI's default keeps an
    // app with no window running: no process is left reading a terminal no
    // one sees. Before the first frame there is no window, and nothing ends.
    let app = app.with_quit_mode(QuitMode::LastWindowClosed);
    app.run(move |cx: &mut App| {
        if hidden && let Err(why) = policy::verify_prohibited(cx) {
            eprintln!("terminal-window: activation policy: {why}");
            cx.quit();
            std::process::exit(2);
        }
        let live = Rc::new(RefCell::new(Live {
            options,
            core: ChannelCore::default(),
            theme: None,
            family: String::new(),
            open: None,
            trace,
            draws: 0,
            rows_seen: 0,
        }));
        let resync = live.borrow_mut().core.start();
        if !say(protocol::pull_line(resync)) {
            cx.quit();
            return;
        }
        cx.spawn(async move |cx| {
            let mut input = input;
            while let Some(line) = input.next().await {
                let keep = cx.update(|cx| live.borrow_mut().line(&line, cx));
                if !keep {
                    break;
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct CountingRunaway {
        remaining: usize,
        read: Arc<AtomicUsize>,
    }

    impl Read for CountingRunaway {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.remaining == 0 {
                return Ok(0);
            }
            let take = buf.len().min(self.remaining);
            buf[..take].fill(b'a');
            self.remaining -= take;
            if self.remaining == 0 && take > 0 {
                buf[take - 1] = b'\n';
            }
            self.read.fetch_add(take, Ordering::Relaxed);
            Ok(take)
        }
    }

    struct LineByLine {
        left: usize,
        fed: Arc<AtomicUsize>,
    }

    impl Read for LineByLine {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.left == 0 || buf.len() < 2 {
                return Ok(0);
            }
            buf[0] = b'x';
            buf[1] = b'\n';
            self.left -= 1;
            self.fed.fetch_add(1, Ordering::Relaxed);
            Ok(2)
        }
    }

    #[test]
    fn overlong_input_line_is_rejected_without_reading_unbounded_stream() {
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let reader = CountingRunaway {
            remaining: 1024 * 1024,
            read: Arc::clone(&bytes_read),
        };
        let mut rx = spawn_reader(reader, 64, 4);
        let first = futures::executor::block_on(rx.next());
        assert!(
            first.is_none(),
            "an overlong line must end the reader rather than allocate unbounded bytes"
        );
        assert!(
            bytes_read.load(Ordering::Relaxed) < 64 * 1024,
            "reader consumed {} bytes past the 64-byte line cap",
            bytes_read.load(Ordering::Relaxed)
        );
    }

    #[test]
    fn input_queue_applies_backpressure_instead_of_growing_unbounded() {
        let fed = Arc::new(AtomicUsize::new(0));
        let reader = LineByLine {
            left: 500,
            fed: Arc::clone(&fed),
        };
        let rx = spawn_reader(reader, 1024, 4);
        std::thread::sleep(Duration::from_millis(50));
        let produced = fed.load(Ordering::Relaxed);
        drop(rx);
        assert!(
            produced <= 16,
            "unconsumed queue allowed {produced} of 500 lines to be buffered"
        );
    }

    fn look_line() -> String {
        let theme: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/dom-theme.json")).unwrap();
        json!({ "type": "look", "look": theme }).to_string()
    }

    fn frames_line(screens: Vec<(zerocode_pty::TermId, Vec<zerocode_pty::GridDelta>)>) -> String {
        let pulled = zerocode_pty::PulledScreens {
            screens: screens
                .into_iter()
                .map(|(term, frames)| zerocode_pty::PulledScreen { term, frames })
                .collect(),
            missing: Vec::new(),
        };
        let pulled = serde_json::to_string(&pulled).unwrap();
        format!(r#"{{"type":"frames","pulled":{pulled}}}"#)
    }

    fn row_text(core: &ChannelCore, row: usize) -> String {
        let screen = core.screen.as_ref().expect("screen initialized").borrow();
        screen.cells[row]
            .iter()
            .map(|cell| cell.ch)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn truncated_answer_while_flying_triggers_resync_pull() {
        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let effect = core.step(r#"{"type":"frames","pulled":{"screens":[{"term":1,"frames":[{"#);
        assert_eq!(core.unread, 1);
        assert_eq!(
            effect.pull,
            Some(true),
            "truncated answer while flying must immediately request resync"
        );
    }

    #[test]
    fn failed_frame_triggers_resync_immediately_even_when_shell_is_quiet() {
        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let mut term = zerocode_pty::Terminal::new(4, 10);
        term.feed(b"first");
        let _ = core.step(&frames_line(vec![(1, vec![term.grid().snapshot()])]));

        assert_eq!(core.step(r#"{"type":"dirty"}"#).pull, Some(false));
        let mut bad = zerocode_pty::Terminal::new(5, 10).grid().snapshot();
        bad.full = false;
        let effect = core.step(&frames_line(vec![(1, vec![bad])]));
        assert_eq!(
            effect.pull,
            Some(true),
            "a frame apply failure must request resync immediately without waiting for dirty"
        );
    }

    #[test]
    fn partial_first_frame_is_refused_and_requests_resync() {
        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let mut term = zerocode_pty::Terminal::new(4, 10);
        term.feed(b"partial");
        let mut partial = term.grid().snapshot();
        partial.full = false;
        let effect = core.step(&frames_line(vec![(1, vec![partial])]));
        assert!(
            core.screen.is_none(),
            "first frame before initialization must be full"
        );
        assert_eq!(effect.pull, Some(true));
    }

    #[test]
    fn unsolicited_frames_while_idle_are_ignored() {
        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let mut term = zerocode_pty::Terminal::new(4, 10);
        term.feed(b"first");
        let _ = core.step(&frames_line(vec![(1, vec![term.grid().snapshot()])]));

        let mut other = zerocode_pty::Terminal::new(4, 10);
        other.feed(b"stray");
        let effect = core.step(&frames_line(vec![(1, vec![other.grid().snapshot()])]));
        assert_eq!(core.unread, 1);
        assert!(effect.screen_changed.is_none());
        assert_eq!(row_text(&core, 0), "first");
    }

    #[test]
    fn frames_from_different_terminals_are_refused_and_request_resync() {
        let mut mixed = ChannelCore::default();
        assert!(mixed.start());
        let _ = mixed.step(&look_line());
        let snap1 = zerocode_pty::Terminal::new(4, 10).grid().snapshot();
        let snap2 = zerocode_pty::Terminal::new(4, 10).grid().snapshot();
        let effect = mixed.step(&frames_line(vec![(1, vec![snap1]), (2, vec![snap2])]));
        assert!(mixed.screen.is_none());
        assert_eq!(effect.pull, Some(true));

        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let mut t1 = zerocode_pty::Terminal::new(4, 10);
        t1.feed(b"term1");
        let _ = core.step(&frames_line(vec![(1, vec![t1.grid().snapshot()])]));
        assert_eq!(core.step(r#"{"type":"dirty"}"#).pull, Some(false));
        let mut t2 = zerocode_pty::Terminal::new(4, 10);
        t2.feed(b"term2");
        let effect = core.step(&frames_line(vec![(2, vec![t2.grid().snapshot()])]));
        assert_eq!(row_text(&core, 0), "term1");
        assert_eq!(effect.pull, Some(true));
    }

    #[test]
    fn a_failed_frame_stops_applying_remaining_frames_in_the_same_answer() {
        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let mut term = zerocode_pty::Terminal::new(4, 10);
        term.feed(b"aaaa");
        let _ = core.step(&frames_line(vec![(1, vec![term.grid().snapshot()])]));

        assert_eq!(core.step(r#"{"type":"dirty"}"#).pull, Some(false));
        let mut bad = zerocode_pty::Terminal::new(5, 10).grid().snapshot();
        bad.full = false;
        let mut later_term = zerocode_pty::Terminal::new(4, 10);
        later_term.feed(b"bbbb");
        let mut later = later_term.grid().snapshot();
        later.full = false;
        let effect = core.step(&frames_line(vec![(1, vec![bad, later])]));
        assert_eq!(
            row_text(&core, 0),
            "aaaa",
            "frames after a failed frame in the same answer must not be applied"
        );
        assert_eq!(effect.pull, Some(true));
    }

    #[test]
    fn viewport_smaller_than_initial_grid_is_reported_as_not_fitting() {
        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let snap = zerocode_pty::Terminal::new(30, 80).grid().snapshot();
        let _ = core.step(&frames_line(vec![(1, vec![snap])]));

        let fit = core
            .check_viewport((8.4, 16.1), (500.0, 300.0))
            .expect("screen initialized");
        assert!(!fit.fits, "30×80 grid does not fit in 500×300 viewport");
        assert_eq!(fit.most_rows, 18);
        assert_eq!(fit.most_cols, 59);
        assert!(fit.warning().is_some());
    }

    #[test]
    fn viewport_smaller_than_resized_grid_is_reported_as_not_fitting() {
        let mut core = ChannelCore::default();
        assert!(core.start());
        let _ = core.step(&look_line());
        let small = zerocode_pty::Terminal::new(10, 20).grid().snapshot();
        let _ = core.step(&frames_line(vec![(1, vec![small])]));
        assert!(
            core.check_viewport((8.4, 16.1), (400.0, 300.0))
                .expect("screen initialized")
                .fits
        );

        assert_eq!(core.step(r#"{"type":"dirty"}"#).pull, Some(false));
        let large = zerocode_pty::Terminal::new(40, 80).grid().snapshot();
        let _ = core.step(&frames_line(vec![(1, vec![large])]));
        let fit = core
            .check_viewport((8.4, 16.1), (400.0, 300.0))
            .expect("screen initialized");
        assert!(!fit.fits, "40×80 resized grid does not fit in 400×300");
        assert!(fit.warning().is_some());
    }

    #[test]
    fn viewport_within_half_pixel_tolerance_fits_whole_grid() {
        let fits = ViewportFit::check(10, 20, (8.4, 16.1), (167.6, 160.6));
        assert!(fits.fits);
        assert!(fits.warning().is_none());

        let clipped = ViewportFit::check(10, 20, (8.4, 16.1), (167.0, 161.0));
        assert!(!clipped.fits);
        assert!(clipped.warning().is_some());
    }
}
