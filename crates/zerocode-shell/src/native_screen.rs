//! A pane's terminal in a Rust window of its own (t-124579): the shell's side
//! of the channel to that window.
//!
//! Tests first: the channel's tests below are written and nothing answers
//! them yet — every part answers as if the window were not there.

use std::borrow::Cow;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use zerocode_pty::{KeyPress, MouseEvent, TermId, TermPoint};

/// What every Rust window's label starts with.
const LABEL_PREFIX: &str = "native:";

pub(crate) fn tell_dirty(_label: &str) -> bool {
    false
}

pub(crate) fn term_gone(_term: TermId) {}

fn helper_to_launch(setting: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(setting))
}

fn start(
    program: &Path,
) -> Result<
    (
        crate::proc::SealedChild,
        crate::proc::SealedStdin,
        impl Read + Send + 'static,
    ),
    String,
> {
    Err::<(_, _, std::io::Empty), _>(format!("{} is not started yet", program.display()))
}

fn next_label() -> String {
    static OPENED: AtomicU64 = AtomicU64::new(0);
    format!("{LABEL_PREFIX}{}", OPENED.fetch_add(1, Ordering::Relaxed))
}

fn connect(
    _label: String,
    _term: TermId,
    _look: &serde_json::Value,
    _from_window: impl Read + Send + 'static,
    _to_window: impl Write + Send + 'static,
    _door: impl Door + Send + 'static,
    _ended: impl FnOnce() + Send + 'static,
) {
}

/// What a window may say, one a line (`{"type":"key",…}`).
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum FromWindow {
    Pull {
        #[serde(default)]
        resync: bool,
    },
    Key {
        press: KeyPress,
        hand: Option<String>,
    },
    Text {
        text: String,
        hand: Option<String>,
    },
    Paste {
        text: String,
        hand: Option<String>,
    },
    Scroll {
        lines: i32,
    },
    Focus {
        focused: bool,
    },
    Mouse {
        event: MouseEvent,
    },
    Lines {
        from: TermPoint,
        to: TermPoint,
    },
}

fn answer(_said: FromWindow, _door: &impl Door) -> Option<Cow<'static, [u8]>> {
    None
}

/// Where a window's lines go.
trait Door {
    fn pull(&self, resync: bool) -> Vec<u8>;
    fn key(&self, press: KeyPress, hand: Option<&str>);
    fn text(&self, text: String, hand: Option<&str>);
    fn paste(&self, text: String, hand: Option<&str>);
    fn scroll(&self, lines: i32);
    fn focus(&self, focused: bool);
    fn mouse(&self, event: MouseEvent);
    fn lines(&self, from: TermPoint, to: TermPoint) -> String;
    fn closed(&self);
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, PipeReader, PipeWriter, Write as _};
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use zerocode_lane::{PtyHandle, PtyTransport, PtyTransportError};
    use zerocode_pty::{
        KeyPress, MouseEvent, MouseTracking, Pumped, TermPoint, Terminal, WatchedTerms,
        encode_focus, encode_key, encode_mouse, encode_paste,
    };

    use super::{
        Door, FromWindow, LABEL_PREFIX, answer, connect, helper_to_launch, next_label, tell_dirty,
        term_gone,
    };
    use crate::cmd::board::pulled_bytes;
    use crate::terminal_registry::{TerminalRegistry, lock_pty};

    const ROWS: usize = 50;
    const COLS: usize = 170;
    /// The page's own label, reading the same terminal beside a window.
    const PAGE: &str = "main";
    /// Long enough for any machine; a test that waits this long has failed.
    const DEADLINE: Duration = Duration::from_secs(10);
    /// What a door with no pool answers a pull with.
    const EMPTY_PULL: &str = r#"{"screens":[],"missing":[]}"#;

    const HANGUL: &[u8] = include_bytes!("../tests/fixtures/phase0/hangul.ansi");
    /// The phase-0 recordings this crate carries (`cmd::board`'s
    /// `pull_before_and_after` reads the same five).
    const CARRIED: [(&str, &[u8]); 5] = [
        (
            "resync-resize",
            include_bytes!("../tests/fixtures/phase0/resync-resize.ansi"),
        ),
        ("hangul", HANGUL),
        (
            "emoji",
            include_bytes!("../tests/fixtures/phase0/emoji.ansi"),
        ),
        (
            "cursor",
            include_bytes!("../tests/fixtures/phase0/cursor.ansi"),
        ),
        ("wrap", include_bytes!("../tests/fixtures/phase0/wrap.ansi")),
    ];

    /// Keys as the page's typing sends them (`ui/shell-input.js`,
    /// `invoke("term_key", { term, press })`).
    const PRESSES: [&str; 12] = [
        r#"{"key":"a"}"#,
        r#"{"key":"A","shift":true}"#,
        r#"{"key":"Enter","ctrl":false,"alt":false}"#,
        r#"{"key":"c","ctrl":true}"#,
        r#"{"key":"ArrowUp"}"#,
        r#"{"key":"ArrowLeft","ctrl":true}"#,
        r#"{"key":"Tab","shift":true}"#,
        r#"{"key":"Backspace","alt":true}"#,
        r#"{"key":"Escape"}"#,
        r#"{"key":"F5"}"#,
        r#"{"key":"PageUp","shift":true}"#,
        r#"{"key":"한"}"#,
    ];

    /// Pointer events as the page reports them (`ui/shell-term.js`,
    /// `invoke("term_mouse", { term, event })`).
    const EVENTS: [&str; 5] = [
        r#"{"row":3,"col":10,"button":0,"kind":"press","shift":false,"alt":false,"ctrl":false}"#,
        r#"{"row":3,"col":12,"button":0,"kind":"release","shift":false,"alt":false,"ctrl":false}"#,
        r#"{"row":4,"col":0,"button":3,"kind":"move","shift":false,"alt":false,"ctrl":false}"#,
        r#"{"row":9,"col":80,"button":64,"kind":"press","shift":true,"alt":false,"ctrl":false}"#,
        r#"{"row":49,"col":169,"button":2,"kind":"press","shift":false,"alt":true,"ctrl":true}"#,
    ];

    /// What a window's lines asked of a door, in order — each input as the
    /// bytes or the words the page's command would write.
    #[derive(Debug, PartialEq)]
    enum Asked {
        Pull(bool),
        Key(Vec<u8>, Option<String>),
        Text(String, Option<String>),
        Paste(String, Option<String>),
        Scroll(i32),
        Focus(bool),
        Mouse(Vec<Option<Vec<u8>>>),
        Lines(TermPoint, TermPoint),
        Closed,
    }

    /// A door that listens, and pulls from a pool of its own when it has one.
    struct Listening {
        asked: Arc<Mutex<Vec<Asked>>>,
        pool: Option<(Arc<WatchedTerms>, Arc<TerminalRegistry>, String)>,
    }

    impl Listening {
        fn note(&self, asked: Asked) {
            self.asked.lock().expect("what was asked").push(asked);
        }
    }

    impl Door for Listening {
        fn pull(&self, resync: bool) -> Vec<u8> {
            self.note(Asked::Pull(resync));
            match &self.pool {
                Some((watched, terminals, label)) => {
                    pulled_bytes(watched, terminals, label, Some(resync))
                }
                None => EMPTY_PULL.as_bytes().to_vec(),
            }
        }

        fn key(&self, press: KeyPress, hand: Option<&str>) {
            let bytes = encode_key(&press).unwrap_or_default();
            self.note(Asked::Key(bytes, hand.map(str::to_string)));
        }

        fn text(&self, text: String, hand: Option<&str>) {
            self.note(Asked::Text(text, hand.map(str::to_string)));
        }

        fn paste(&self, text: String, hand: Option<&str>) {
            self.note(Asked::Paste(text, hand.map(str::to_string)));
        }

        fn scroll(&self, lines: i32) {
            self.note(Asked::Scroll(lines));
        }

        fn focus(&self, focused: bool) {
            self.note(Asked::Focus(focused));
        }

        fn mouse(&self, event: MouseEvent) {
            self.note(Asked::Mouse(mouse_bytes(&event)));
        }

        fn lines(&self, from: TermPoint, to: TermPoint) -> String {
            self.note(Asked::Lines(from, to));
            format!("{}:{}-{}:{}", from.line, from.col, to.line, to.col)
        }

        fn closed(&self) {
            self.note(Asked::Closed);
            if let Some((watched, _, label)) = &self.pool {
                watched.remove(label);
            }
        }
    }

    /// A mouse event as each program that asks for one hears it.
    fn mouse_bytes(event: &MouseEvent) -> Vec<Option<Vec<u8>>> {
        [
            MouseTracking::Click,
            MouseTracking::Drag,
            MouseTracking::Motion,
        ]
        .into_iter()
        .flat_map(|tracking| [false, true].map(|sgr| encode_mouse(event, tracking, sgr)))
        .collect()
    }

    /// What one line from a window asks of a door, and the line it answers.
    fn said(line: &str) -> (Vec<Asked>, Option<String>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let door = Listening {
            asked: Arc::clone(&asked),
            pool: None,
        };
        let message: FromWindow =
            serde_json::from_str(line).unwrap_or_else(|error| panic!("{line}: {error}"));
        let reply = answer(message, &door)
            .map(|bytes| String::from_utf8(bytes.into_owned()).expect("a line is text"));
        let asked = std::mem::take(&mut *asked.lock().expect("what was asked"));
        (asked, reply)
    }

    /// A shell with no process behind it: the parsed terminal, as the pool
    /// holds one.
    struct Shell(Terminal);

    impl PtyTransport for Shell {
        fn pump(&mut self) -> Pumped {
            Pumped {
                bytes: 0,
                ended: false,
                answered: false,
                unanswered_since: None,
            }
        }

        fn terminal(&self) -> &Terminal {
            &self.0
        }

        fn terminal_mut(&mut self) -> &mut Terminal {
            &mut self.0
        }

        fn write_input(&mut self, _bytes: &[u8]) -> Result<(), PtyTransportError> {
            Ok(())
        }

        fn resize(&mut self, _rows: u16, _cols: u16) -> Result<(), PtyTransportError> {
            Ok(())
        }

        fn try_wait(&mut self) -> Result<Option<u32>, PtyTransportError> {
            Ok(None)
        }

        fn kill(&mut self) -> Result<(), PtyTransportError> {
            Ok(())
        }
    }

    /// A pool holding one parsed shell at `term`.
    fn pool_with(term: u32) -> Arc<TerminalRegistry> {
        let terminals = Arc::new(TerminalRegistry::default());
        terminals.insert(term, PtyHandle::new(Shell(Terminal::new(ROWS, COLS))));
        terminals
    }

    fn feed(terminals: &TerminalRegistry, term: u32, bytes: &[u8]) {
        let held = terminals.handle(term).expect("the shell");
        lock_pty(&held).terminal_mut().feed(bytes);
    }

    /// The window's side of its two pipes. What it hears arrives on a thread
    /// of its own, so a test waits with a deadline and never hangs.
    struct Window {
        hears: Receiver<Option<String>>,
        says: Option<PipeWriter>,
    }

    impl Window {
        fn new(hears: PipeReader, says: PipeWriter) -> Self {
            let (heard, lines) = channel();
            std::thread::spawn(move || {
                for line in BufReader::new(hears).lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    if heard.send(Some(line)).is_err() {
                        return;
                    }
                }
                let _ = heard.send(None);
            });
            Self {
                hears: lines,
                says: Some(says),
            }
        }

        /// The next line the shell wrote to the window.
        fn line(&self) -> String {
            self.hears
                .recv_timeout(DEADLINE)
                .expect("the shell said nothing")
                .expect("the window's input ended")
        }

        /// Whether the window's input ends next.
        fn ends(&self) -> bool {
            matches!(self.hears.recv_timeout(DEADLINE), Ok(None))
        }

        fn say(&mut self, line: &str) {
            let says = self.says.as_mut().expect("the window still writes");
            says.write_all(line.as_bytes())
                .and_then(|()| says.write_all(b"\n"))
                .expect("the shell reads");
        }

        /// The window ends: its output closes.
        fn close(&mut self) {
            self.says = None;
        }
    }

    /// A window opened over its two pipes on `door`, as the open connects one.
    fn opened(label: &str, term: u32, door: Listening) -> (Window, Receiver<()>) {
        let (from_window, window_says) = std::io::pipe().expect("a pipe");
        let (window_hears, to_window) = std::io::pipe().expect("a pipe");
        let (end, ended) = channel();
        connect(
            label.to_string(),
            term,
            &serde_json::json!({ "font": "Menlo", "size": 13 }),
            from_window,
            to_window,
            door,
            move || {
                let _ = end.send(());
            },
        );
        (Window::new(window_hears, window_says), ended)
    }

    /// The page's call and the window's line for the same act, side by side:
    /// each line reaches the door its command is, with what the page sends, so
    /// the terminal is written the very bytes — the encoders here are the
    /// ones the page's commands write with.
    #[test]
    fn a_windows_line_writes_what_the_pages_call_writes() {
        for press in PRESSES {
            let page: KeyPress = serde_json::from_str(press).expect("the page's press");
            let bytes = encode_key(&page).unwrap_or_else(|| panic!("{press} writes nothing"));
            assert_eq!(
                said(&format!(
                    r#"{{"type":"key","press":{press},"hand":"person"}}"#
                )),
                (vec![Asked::Key(bytes, Some("person".to_string()))], None),
                "{press}"
            );
        }
        // Committed text (`invoke("term_text", { term, text, human: true })`)
        // and a paste (`invoke("term_paste", { term, text })`): the very
        // words, so the very bytes, bracketed or not.
        for text in [
            "니다.",
            "가나다 ",
            "값",
            "plain words\r",
            "\u{1b}[201~ inside",
        ] {
            let line = serde_json::json!({ "type": "text", "text": text }).to_string();
            assert_eq!(
                said(&line),
                (vec![Asked::Text(text.to_string(), None)], None)
            );
            let line =
                serde_json::json!({ "type": "paste", "text": text, "hand": "agent" }).to_string();
            let (asked, reply) = said(&line);
            let [Asked::Paste(heard, hand)] = asked.as_slice() else {
                panic!("{line}: {asked:?}");
            };
            assert_eq!((hand.as_deref(), reply), (Some("agent"), None));
            for bracketed in [false, true] {
                assert_eq!(
                    encode_paste(heard, bracketed),
                    encode_paste(text, bracketed),
                    "{text:?}"
                );
            }
        }
        // The wheel, focus and the pointer (`ui/shell-term.js`).
        for lines in [-3, 1, 40] {
            assert_eq!(
                said(&format!(r#"{{"type":"scroll","lines":{lines}}}"#)),
                (vec![Asked::Scroll(lines)], None)
            );
        }
        for focused in [true, false] {
            let (asked, reply) = said(&format!(r#"{{"type":"focus","focused":{focused}}}"#));
            let [Asked::Focus(heard)] = asked.as_slice() else {
                panic!("{asked:?}");
            };
            assert_eq!((encode_focus(*heard), reply), (encode_focus(focused), None));
        }
        for event in EVENTS {
            let page: MouseEvent = serde_json::from_str(event).expect("the page's event");
            assert_eq!(
                said(&format!(r#"{{"type":"mouse","event":{event}}}"#)),
                (vec![Asked::Mouse(mouse_bytes(&page))], None),
                "{event}"
            );
        }
        // A selection's text (`invoke("term_lines", { term, from, to })`),
        // answered on a line of its own.
        let from = TermPoint { line: 120, col: 0 };
        let to = TermPoint { line: 121, col: 7 };
        assert_eq!(
            said(r#"{"type":"lines","from":{"line":120,"col":0},"to":{"line":121,"col":7}}"#),
            (
                vec![Asked::Lines(from, to)],
                Some("{\"type\":\"text\",\"text\":\"120:0-121:7\"}\n".to_string())
            )
        );
        // A pull, answered with the pull's own bytes as they are.
        for (line, resync) in [
            (r#"{"type":"pull","resync":true}"#, true),
            (r#"{"type":"pull"}"#, false),
        ] {
            assert_eq!(
                said(line),
                (
                    vec![Asked::Pull(resync)],
                    Some(format!("{{\"type\":\"frames\",\"pulled\":{EMPTY_PULL}}}\n"))
                )
            );
        }
        // A press that says no hand is no one's: the room is renewed for the
        // person's own hand alone.
        assert_eq!(
            said(r#"{"type":"key","press":{"key":"a"}}"#).0,
            vec![Asked::Key(b"a".to_vec(), None)]
        );
    }

    /// A window over its real pipes, beside the page on the same terminal:
    /// the look first; a pull answered with the very bytes the page's own
    /// pull answers; its notices down its pipe and the page's to the page;
    /// its lines answered in order, one that is no message passed over; its
    /// input closed when its terminal ends; and its declaration gone, and
    /// `ended` called, when its output ends.
    #[test]
    fn a_window_reads_the_pages_frames_over_its_pipes_and_ends_with_its_terminal() {
        const TERM: u32 = 9_101;
        let terminals = pool_with(TERM);
        feed(&terminals, TERM, HANGUL);
        let watched = Arc::new(WatchedTerms::default());
        let label = next_label();
        watched.declare(&*terminals, PAGE, [TERM]);
        watched.declare(&*terminals, &label, [TERM]);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let door = Listening {
            asked: Arc::clone(&asked),
            pool: Some((Arc::clone(&watched), Arc::clone(&terminals), label.clone())),
        };
        let (mut window, ended) = opened(&label, TERM, door);

        assert_eq!(
            window.line(),
            r#"{"type":"look","look":{"font":"Menlo","size":13}}"#
        );
        window.say(r#"{"type":"pull","resync":true}"#);
        let frames = window.line();
        let page = pulled_bytes(&watched, &terminals, PAGE, Some(true));
        let page = String::from_utf8(page).expect("the page's answer is text");
        assert_eq!(frames, format!(r#"{{"type":"frames","pulled":{page}}}"#));
        let wire: serde_json::Value = serde_json::from_str(&frames).expect("a message");
        assert_eq!(
            wire["pulled"]["screens"][0]["frames"][0]["full"],
            serde_json::json!(true),
            "the first pull is not the whole screen: {frames}"
        );

        feed(&terminals, TERM, "\r\n한 줄 더".as_bytes());
        assert!(tell_dirty(&label), "a window's notice went to the webviews");
        assert_eq!(window.line(), r#"{"type":"dirty"}"#);
        assert!(
            !tell_dirty(PAGE),
            "the page's notice no longer reaches the page"
        );

        window.say(r#"{"type":"key","press":{"key":"a"},"hand":"person"}"#);
        window.say("not a message");
        window.say(r#"{"type":"text","text":"니다."}"#);
        window.say(r#"{"type":"paste","text":"붙여 넣은 글","hand":"person"}"#);
        window.say(r#"{"type":"lines","from":{"line":0,"col":0},"to":{"line":0,"col":3}}"#);
        assert_eq!(window.line(), r#"{"type":"text","text":"0:0-0:3"}"#);
        assert_eq!(
            *asked.lock().expect("what was asked"),
            vec![
                Asked::Pull(true),
                Asked::Key(b"a".to_vec(), Some("person".to_string())),
                Asked::Text("니다.".to_string(), None),
                Asked::Paste("붙여 넣은 글".to_string(), Some("person".to_string())),
                Asked::Lines(TermPoint { line: 0, col: 0 }, TermPoint { line: 0, col: 3 }),
            ]
        );

        term_gone(TERM);
        assert!(
            window.ends(),
            "the window's input stays open after its terminal ended"
        );
        window.close();
        ended
            .recv_timeout(DEADLINE)
            .expect("the window's end was never seen");
        assert_eq!(
            asked.lock().expect("what was asked").last(),
            Some(&Asked::Closed)
        );
        assert!(
            watched.terms_of(&label).is_empty(),
            "an ended window is still declared"
        );
        assert_eq!(
            watched.terms_of(PAGE),
            std::collections::HashSet::from([TERM]),
            "the page's declaration went with the window's"
        );
        assert!(
            tell_dirty(&label),
            "an ended window's label became a webview's"
        );
    }

    /// Off: the setting empty — the default — refuses in words, and only an
    /// absolute path to a file that is there would start; every webview's
    /// notice is the webview's; a terminal no window reads ends with nothing
    /// to let go.
    #[test]
    fn off_nothing_starts_and_every_notice_is_a_webviews() {
        for off in ["", "   "] {
            let refused = helper_to_launch(off).expect_err("an empty setting starts something");
            assert!(refused.contains("꺼져"), "{refused}");
        }
        // A file that is there, named from the folder the test stands in, is
        // still refused: such a name means whatever the window's folder holds.
        let beside = std::fs::read_dir(".")
            .expect("the folder the test stands in")
            .filter_map(|entry| Some(entry.ok()?.path()))
            .find(|path| path.is_file())
            .expect("a file beside the test");
        assert!(
            helper_to_launch(&beside.to_string_lossy()).is_err(),
            "{} is started from wherever the window stands",
            beside.display()
        );
        let missing = std::env::temp_dir().join(format!(
            "zerocode-no-terminal-window-{}",
            std::process::id()
        ));
        assert!(helper_to_launch(&missing.to_string_lossy()).is_err());
        assert!(
            helper_to_launch(&std::env::temp_dir().to_string_lossy()).is_err(),
            "a folder is started as a program"
        );
        let here = std::env::current_exe().expect("this test's own file");
        let setting = here.to_string_lossy().into_owned();
        assert_eq!(helper_to_launch(&setting), Ok(here));

        for label in [PAGE, "board-popout", ""] {
            assert!(
                !tell_dirty(label),
                "`{label}`'s notice no longer reaches its webview"
            );
        }
        assert!(
            tell_dirty(&format!("{LABEL_PREFIX}never-opened")),
            "a window's label is taken for a webview's"
        );
        term_gone(9_102);
    }

    /// A real program as the window, started the way the open starts one:
    /// `cat`, which says back each line it hears and ends when its input
    /// closes. The look it says back is no message and is passed over; when
    /// its terminal ends it ends too, and it is reaped.
    #[cfg(unix)]
    #[test]
    fn a_started_window_ends_and_is_reaped_when_its_terminal_ends() {
        const TERM: u32 = 9_103;
        let (mut child, to_window, from_window) =
            super::start(std::path::Path::new("/bin/cat")).expect("cat starts");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let door = Listening {
            asked: Arc::clone(&asked),
            pool: None,
        };
        let (reaped, ended) = channel();
        connect(
            next_label(),
            TERM,
            &serde_json::json!({}),
            from_window,
            to_window,
            door,
            move || {
                let _ = reaped.send(child.wait().map(|status| status.success()).ok());
            },
        );
        term_gone(TERM);
        assert_eq!(
            ended
                .recv_timeout(DEADLINE)
                .expect("the window outlived its terminal"),
            Some(true)
        );
        assert_eq!(*asked.lock().expect("what was asked"), vec![Asked::Closed]);
    }

    /// Pieces of uneven size, as a pty read could cut them, never inside a
    /// synchronized frame (`CSI ?2026h` … `l`), which the grid holds back.
    fn pieces(bytes: &[u8]) -> Vec<&[u8]> {
        const OPEN: &[u8] = b"\x1b[?2026h";
        const CLOSE: &[u8] = b"\x1b[?2026l";
        let mut out = Vec::new();
        let mut at = 0;
        let mut size = 1_024;
        while at < bytes.len() {
            let mut end = (at + size).min(bytes.len());
            let head = &bytes[..end];
            if let Some(open) = head.windows(OPEN.len()).rposition(|it| it == OPEN)
                && !head[open..].windows(CLOSE.len()).any(|it| it == CLOSE)
            {
                end = bytes[open..]
                    .windows(CLOSE.len())
                    .position(|it| it == CLOSE)
                    .map_or(bytes.len(), |close| open + close + CLOSE.len());
            }
            out.push(&bytes[at..end]);
            at = end;
            size = size * 7 % 4_093 + 256;
        }
        out
    }

    /// The 50th and the 95th of a set of times, in microseconds.
    fn p50_p95(times: &mut [Duration]) -> (u128, u128) {
        times.sort_unstable();
        let at = |part: usize| times[(times.len() * part / 100).min(times.len() - 1)];
        (at(50).as_micros(), at(95).as_micros())
    }

    /// How long a pull takes over a window's pipes, from its line asked to
    /// its line answered, beside the same pull made in-process — on the
    /// phase-0 recordings fed in pieces, all eight when
    /// `ZC_PHASE0_RECORDINGS` names their folder. A number to read, not a bar.
    #[test]
    #[ignore = "a measurement: run it with --ignored --nocapture"]
    fn a_pull_over_the_pipes_takes() {
        let mut cases: Vec<(String, Vec<u8>)> = CARRIED
            .iter()
            .map(|(name, bytes)| ((*name).to_string(), bytes.to_vec()))
            .collect();
        if let Some(folder) = std::env::var_os("ZC_PHASE0_RECORDINGS") {
            cases = std::fs::read_dir(folder)
                .expect("a recordings folder")
                .filter_map(|entry| {
                    let path = entry.ok()?.path();
                    (path.extension()? == "ansi").then_some(())?;
                    let name = path.file_stem()?.to_string_lossy().into_owned();
                    Some((name, std::fs::read(&path).ok()?))
                })
                .collect();
            cases.sort();
        }
        for (case, (name, bytes)) in cases.iter().enumerate() {
            let term = 9_200 + u32::try_from(case).expect("a few cases");
            let here = pool_with(term);
            let piped = pool_with(term);
            let watched_here = WatchedTerms::default();
            let watched_piped = Arc::new(WatchedTerms::default());
            let label = next_label();
            watched_here.declare(&*here, PAGE, [term]);
            watched_piped.declare(&*piped, &label, [term]);
            let door = Listening {
                asked: Arc::new(Mutex::new(Vec::new())),
                pool: Some((
                    Arc::clone(&watched_piped),
                    Arc::clone(&piped),
                    label.clone(),
                )),
            };
            let (mut window, ended) = opened(&label, term, door);
            let _look = window.line();
            let (mut in_process, mut over_pipes) = (Vec::new(), Vec::new());
            for piece in pieces(bytes) {
                feed(&here, term, piece);
                feed(&piped, term, piece);
                let asked_at = Instant::now();
                let _ = pulled_bytes(&watched_here, &here, PAGE, Some(false));
                in_process.push(asked_at.elapsed());
                let asked_at = Instant::now();
                window.say(r#"{"type":"pull"}"#);
                let _ = window.line();
                over_pipes.push(asked_at.elapsed());
            }
            term_gone(term);
            window.close();
            let _ = ended.recv_timeout(DEADLINE);
            let (here_50, here_95) = p50_p95(&mut in_process);
            let (piped_50, piped_95) = p50_p95(&mut over_pipes);
            println!(
                "{name}: {} pulls · in-process p50 {here_50} µs p95 {here_95} µs · over the pipes p50 {piped_50} µs p95 {piped_95} µs",
                over_pipes.len()
            );
        }
    }
}
