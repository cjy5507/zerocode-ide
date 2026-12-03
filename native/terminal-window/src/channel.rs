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

struct Live {
    options: Options,
    session: Session,
    theme: Option<Theme>,
    family: String,
    open: Option<Open>,
    trace: Option<File>,
    draws: usize,
    /// `Painter::rows_ever` at the last trace line.
    rows_seen: usize,
    /// Lines that were not a message this window knows.
    unread: usize,
}

impl Live {
    /// One line from the shell; false when the window should end.
    fn line(&mut self, line: &str, cx: &mut App) -> bool {
        match protocol::parse(line) {
            Ok(FromShell::Look { look }) => match Theme::from_look(&look) {
                Ok(theme) => {
                    let (family, _) = fonts::choose(cx, &theme.families, &[]);
                    self.family = family;
                    self.theme = Some(theme);
                }
                Err(why) => {
                    eprintln!("terminal-window: the look: {why}");
                    return false;
                }
            },
            Ok(FromShell::Dirty) => {
                if let Some(resync) = self.session.dirty() {
                    return say(protocol::pull_line(resync));
                }
            }
            Ok(FromShell::Frames { pulled }) => {
                let drawn = self.frames(pulled, cx);
                if let Some(resync) = self.session.frames(drawn) {
                    return say(protocol::pull_line(resync));
                }
            }
            Ok(FromShell::Text { .. }) => {}
            Err(_) => self.unread += 1,
        }
        true
    }

    /// Applies an answer's frames; false when one could not be drawn.
    fn frames(&mut self, pulled: protocol::Pulled, cx: &mut App) -> bool {
        let frames: Vec<_> = pulled
            .screens
            .into_iter()
            .flat_map(|screen| screen.frames)
            .collect();
        if frames.is_empty() {
            return true;
        }
        let shared = match &self.open {
            Some(open) => open.shared.clone(),
            None => {
                let Some(theme) = self.theme.clone() else {
                    // No look yet: the shell says it first, so this is not its line.
                    return false;
                };
                let (rows, cols) = frames[0].size;
                if let Err(why) = crate::model::validate_size(rows, cols) {
                    eprintln!("terminal-window: a frame was not drawn: {}", why.0);
                    return false;
                }
                self.shared(theme, rows, cols)
            }
        };
        let mut drawn = true;
        let before = {
            let screen = shared.screen.borrow();
            (screen.rows, screen.cols)
        };
        for frame in &frames {
            if let Err(why) = shared.screen.borrow_mut().apply(frame) {
                eprintln!("terminal-window: a frame was not drawn: {}", why.0);
                drawn = false;
            }
        }
        let after = {
            let screen = shared.screen.borrow();
            (screen.rows, screen.cols)
        };
        let handle = match self.open.as_ref().map(|open| open.handle) {
            Some(handle) => {
                if after != before {
                    let (cw, ch) = shared.painter.borrow().cell_size();
                    let _ = handle.update(cx, |_, window, _| {
                        window.resize(size(px(after.1 as f32 * cw), px(after.0 as f32 * ch)));
                    });
                }
                handle
            }
            None => {
                // GPUI draws a window once as it opens (`App::open_window`).
                // Opened on the first answer's screen, that draw paints it, and
                // nothing is painted again for what the answer changed.
                shared.screen.borrow_mut().take_changed();
                let Some(open) = self.open_window(&shared, cx) else {
                    return false;
                };
                let handle = open.handle;
                self.open = Some(open);
                handle
            }
        };
        let _ = handle.update(cx, |view, _, cx| view.take_changes(cx));
        if self.options.trace.is_some() {
            self.draw_by_hand(handle.into(), &shared, cx);
        }
        drawn
    }

    /// The screen and its painter, made before the window that draws them.
    fn shared(&self, theme: Theme, rows: usize, cols: usize) -> Shared {
        let mut painter = Painter::new(theme, self.family.clone(), true);
        if self.options.trace.is_some() {
            painter.record = Some(Record::default());
        }
        Shared {
            screen: Rc::new(RefCell::new(Screen::new(rows, cols))),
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
        });
        if drawn.is_err() {
            return;
        }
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
            "unread": self.unread,
            "activationPolicy": policy::current(),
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
        policy::out_of_the_way()
    } else {
        gpui_platform::application()
    };
    // Closing the window ends it, on macOS too, where GPUI's default keeps an
    // app with no window running: no process is left reading a terminal no
    // one sees. Before the first frame there is no window, and nothing ends.
    let app = app.with_quit_mode(QuitMode::LastWindowClosed);
    app.run(move |cx: &mut App| {
        let live = Rc::new(RefCell::new(Live {
            options,
            session: Session::default(),
            theme: None,
            family: String::new(),
            open: None,
            trace,
            draws: 0,
            rows_seen: 0,
            unread: 0,
        }));
        let resync = live.borrow_mut().session.start();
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
}
