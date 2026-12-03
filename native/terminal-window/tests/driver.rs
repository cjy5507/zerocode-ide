//! The built window, driven from the shell's side of the line protocol
//! (`native_screen.rs`): the look, the pulls it answers, the notices, and the
//! end of its input. No app runs; this test is the shell. The window runs
//! with `--trace`: never on screen, each answer drawn at once, and what each
//! draw painted written to a file this test reads.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use zerocode_pty::{GridDelta, PulledScreen, PulledScreens, Terminal};

const WINDOW: &str = env!("CARGO_BIN_EXE_zerocode-terminal-window");
const THEME: &str = include_str!("fixtures/dom-theme.json");
/// Long enough for a window to start on a busy machine.
const PATIENCE: Duration = Duration::from_secs(30);
const PULL_RESYNC: &str = r#"{"type":"pull","resync":true}"#;
const PULL: &str = r#"{"type":"pull"}"#;

struct Window {
    child: Child,
    to: Option<ChildStdin>,
    said: Receiver<String>,
    trace: PathBuf,
}

impl Window {
    fn start(name: &str) -> Self {
        Self::start_with(name, &[])
    }

    fn start_with(name: &str, args: &[&str]) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|at| at.as_nanos())
            .unwrap_or(0);
        let trace = std::env::temp_dir().join(format!(
            "terminal-window-{name}-{}-{stamp}.jsonl",
            std::process::id()
        ));
        let mut child = Command::new(WINDOW)
            .arg("--trace")
            .arg(&trace)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the window starts");
        // For the run's check that no window became the front process.
        println!("terminal-window pid {}", child.id());
        let from = child.stdout.take().expect("its output");
        let (lines, said) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(from).lines() {
                let Ok(line) = line else { break };
                if lines.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            to: child.stdin.take(),
            child,
            said,
            trace,
        }
    }

    fn say(&mut self, line: &str) {
        let to = self.to.as_mut().expect("its input is open");
        to.write_all(line.as_bytes()).expect("the window reads");
        to.write_all(b"\n").expect("the window reads");
        to.flush().expect("the window reads");
    }

    /// The next line the window says.
    fn line(&self) -> String {
        self.said
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|why| panic!("the window said nothing: {why:?}"))
    }

    /// Nothing more from the window for a while.
    fn quiet_for(&self, wait: Duration) {
        match self.said.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("the window said something while it should wait: {other:?}"),
        }
    }

    fn look(&mut self) {
        let theme: Value = serde_json::from_str(THEME).expect("the theme is json");
        self.say(&serde_json::json!({ "type": "look", "look": theme }).to_string());
    }

    /// A pull's answer, framed as the shell frames it (`frames_line`).
    fn answer(&mut self, frames: &[GridDelta]) {
        let pulled = PulledScreens {
            screens: vec![PulledScreen {
                term: 1,
                frames: frames.to_vec(),
            }],
            missing: Vec::new(),
        };
        let pulled = serde_json::to_string(&pulled).expect("the answer serialises");
        self.say(&format!(r#"{{"type":"frames","pulled":{pulled}}}"#));
    }

    /// The `n`th draw the window wrote down, waiting for it.
    fn draw(&self, n: usize) -> Value {
        let started = Instant::now();
        loop {
            let draws: Vec<Value> = std::fs::read_to_string(&self.trace)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect();
            if let Some(draw) = draws.get(n - 1) {
                return draw.clone();
            }
            assert!(
                started.elapsed() < PATIENCE,
                "draw {n} never came; {} so far",
                draws.len()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Closes the window's input, as the shell does when the terminal ends,
    /// and waits for it to end by itself.
    fn end(&mut self) -> ExitStatus {
        drop(self.to.take());
        self.ended("the window did not end when its input did")
    }

    /// Waits for the window to end by itself.
    fn ended(&mut self, otherwise: &str) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("the window is ours") {
                return status;
            }
            assert!(started.elapsed() < PATIENCE, "{otherwise}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.trace);
    }
}

fn pull(terminal: &mut Terminal) -> Vec<GridDelta> {
    let (readers, grid) = terminal.readers_mut();
    readers.pull("shell", grid, Instant::now())
}

/// The rows a frame wrote, when it moved none.
fn written(frames: &[GridDelta]) -> BTreeSet<usize> {
    frames
        .iter()
        .flat_map(|frame| frame.rows.iter().map(|row| row.index))
        .collect()
}

fn row(draw: &Value, at: usize) -> &str {
    draw["rows"][at].as_str().unwrap_or_default()
}

#[test]
fn the_window_draws_what_it_pulls_and_paints_again_only_the_rows_that_changed() {
    let mut terminal = Terminal::new(6, 30);
    let mut window = Window::start("draws");
    assert_eq!(
        window.line(),
        PULL_RESYNC,
        "the first pull asks for everything"
    );
    window.look();

    terminal.feed("hello\r\n한글 둘".as_bytes());
    let first = pull(&mut terminal);
    assert!(first[0].full);
    window.answer(&first);
    let draw = window.draw(1);
    assert_eq!(row(&draw, 0), "hello");
    assert_eq!(row(&draw, 1), "한글 둘");
    assert_eq!(draw["size"], serde_json::json!([6, 30]));
    assert_eq!(draw["rowsPainted"], 6, "the first draw paints every row");
    if cfg!(target_os = "macos") {
        // `.prohibited` (2): the test's window can never take the keyboard.
        assert_eq!(draw["activationPolicy"], 2, "{draw}");
    }

    // One row written: a notice, one pull, one row painted again.
    terminal.feed(b"\x1b[4;1Hfourth");
    window.say(r#"{"type":"dirty"}"#);
    assert_eq!(window.line(), PULL);
    let second = pull(&mut terminal);
    let rows = written(&second);
    assert!(
        second
            .iter()
            .all(|frame| !frame.full && frame.scrolled_lines == 0)
    );
    assert!(rows.contains(&3), "{rows:?}");
    window.answer(&second);
    let draw = window.draw(2);
    assert_eq!(row(&draw, 3), "fourth");
    assert_eq!(
        row(&draw, 0),
        "hello",
        "a row not painted again keeps what it showed"
    );
    assert_eq!(
        draw["rowsPainted"],
        rows.len(),
        "rows painted again: {draw}"
    );

    // The output scrolls a line: every row moved, every row painted again.
    terminal.feed(b"\x1b[6;1H\r\n");
    window.say(r#"{"type":"dirty"}"#);
    assert_eq!(window.line(), PULL);
    window.answer(&pull(&mut terminal));
    let draw = window.draw(3);
    assert_eq!(row(&draw, 0), "한글 둘");
    assert_eq!(row(&draw, 1), "");
    assert_eq!(row(&draw, 2), "fourth");
    assert_eq!(draw["rowsPainted"], 6);
    assert_eq!(draw["unread"], 0);

    let status = window.end();
    assert!(status.success(), "{status}");
}

#[test]
fn a_notice_while_a_pull_flies_is_one_more_pull_after_the_answer() {
    let mut terminal = Terminal::new(4, 20);
    let mut window = Window::start("flying");
    assert_eq!(window.line(), PULL_RESYNC);
    window.look();
    window.say(r#"{"type":"dirty"}"#);
    window.say(r#"{"type":"dirty"}"#);
    window.quiet_for(Duration::from_millis(500));
    terminal.feed(b"one");
    window.answer(&pull(&mut terminal));
    assert_eq!(window.line(), PULL, "the two notices are one more pull");
    window.quiet_for(Duration::from_millis(500));
    terminal.feed(b" two");
    window.answer(&pull(&mut terminal));
    assert_eq!(row(&window.draw(2), 0), "one two");
    assert!(window.end().success());
}

#[test]
fn the_window_ends_by_itself_when_its_input_ends() {
    let mut window = Window::start("ends");
    assert_eq!(window.line(), PULL_RESYNC);
    let status = window.end();
    assert!(status.success(), "{status}");
}

/// Closed while the terminal still runs, the window ends: on macOS too,
/// where an app with no window left keeps running unless told otherwise. A
/// closed window leaves no process reading a terminal no one sees.
#[test]
fn closing_the_window_ends_it_while_its_input_is_still_open() {
    let mut terminal = Terminal::new(4, 20);
    let mut window = Window::start_with("closed", &["--close-after-draw", "1"]);
    assert_eq!(window.line(), PULL_RESYNC);
    window.look();
    terminal.feed(b"one");
    window.answer(&pull(&mut terminal));
    assert_eq!(row(&window.draw(1), 0), "one");
    let status = window.ended("the window was closed and did not end");
    assert!(status.success(), "{status}");
    assert!(window.to.is_some(), "its input stayed open");
}
