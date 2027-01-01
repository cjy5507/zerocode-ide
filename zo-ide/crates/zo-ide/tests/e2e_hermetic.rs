//! Deterministic process-level coverage for the zo IDE front end.
//!
//! Every interactive case runs the real `zo` binary in a 120x40 PTY. The
//! provider is either the workspace's `MockAnthropicService` or a test-local
//! fixed SSE script, and every state directory is temporary. No test can
//! reach a real provider or the developer's credential store.

#![cfg(unix)]

mod e2e;
#[path = "e2e/ledger.rs"]
mod ledger_e2e;
#[path = "e2e/slash.rs"]
mod slash_e2e;
#[path = "e2e/conversation_controls.rs"]
mod conversation_controls;
#[path = "e2e/questions.rs"]
mod questions_e2e;
// Tests start in the order of their names, and a few here wait for the real
// clock: one for zo's thirty-second look at its terminal, one for the next full
// minute, one 45 seconds. They carry an `a_` name, so they wait while the
// others run; started last, the whole program waited for them.
#[path = "e2e/pane_resize_and_wide_table.rs"]
mod a_pane_resize_and_wide_table;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use e2e::contract::{self, Rule};
use e2e::harness::{
    find_bytes, footer_last_row, history_rows_raw, run_pipe, run_pipe_held_open, run_pipe_with_env, visible_row_occupancy,
    PtyRun, Screen, READY, SYNC_END,
};
use e2e::scripted::{user_text_contains, ScriptedAnthropicService, HELPER_RENDEZVOUS_DEADLINE};
use mock_anthropic_service::{CapturedRequest, MockAnthropicService};
use tempfile::TempDir;
use zo_ide::tui::{strings, style};
use zerocode_harness::{method, Client};

const DIRECT_ANSWER: &str = "### Deterministic answer\n\n- first item\n- second item\n";
const TABLE_ANSWER: &str = "| Name | Count | Status |\n| --- | --- | --- |\n| alpha | 1 | ok |\n| beta | 22 | pending |\n| gamma | 333 | failed |\n| delta | 4444 | ok |\n";
/// The same table, 36 body rows instead of 4 — the second point of a slope.
///
/// One capture cannot separate a turn's fixed cost (boot banner, the composer
/// echoing the typed prompt) from what one more line of output actually costs,
/// and dividing total bytes by committed lines silently blames the streaming
/// for the fixed part. Two sizes give the marginal byte per line directly.
const TABLE_ANSWER_BIG: &str = concat!(
    "| Name | Count | Status |\n| --- | --- | --- |\n",
    "| alpha | 1 | ok |\n| beta | 22 | pending |\n| gamma | 333 | failed |\n| delta | 4444 | ok |\n",
    "| epsilon | 5 | ok |\n| zeta | 66 | pending |\n| eta | 777 | failed |\n| theta | 8888 | ok |\n",
    "| iota | 9 | ok |\n| kappa | 10 | pending |\n| lambda | 111 | failed |\n| mu | 1212 | ok |\n",
    "| nu | 13 | ok |\n| xi | 14 | pending |\n| omicron | 151 | failed |\n| pi | 1616 | ok |\n",
    "| rho | 17 | ok |\n| sigma | 18 | pending |\n| tau | 191 | failed |\n| upsilon | 2020 | ok |\n",
    "| phi | 21 | ok |\n| chi | 22 | pending |\n| psi | 231 | failed |\n| omega | 2424 | ok |\n",
    "| alef | 25 | ok |\n| bet | 26 | pending |\n| gimel | 271 | failed |\n| dalet | 2828 | ok |\n",
    "| he | 29 | ok |\n| vav | 30 | pending |\n| zayin | 311 | failed |\n| het | 3232 | ok |\n",
    "| tet | 33 | ok |\n| yod | 34 | pending |\n| kaf | 351 | failed |\n| lamed | 3636 | ok |\n",
);
const TEST_TIMEOUT: Duration = Duration::from_secs(10);

const CONTINUE_ARGS: [&str; 2] = ["--continue", "--permission-mode"];
const PACKAGE_VERSION: &str = env!("CARGO_PKG_VERSION");
const VERSION_TOKEN: &[u8] = b"v{VERSION}";
const ELAPSED_TOKEN: &str = "{ELAPSED}";
const CLOCK_TOKEN: &str = "{CLOCK}";

struct Layout {
    root: TempDir,
    cwd: PathBuf,
    home: PathBuf,
    sessions: PathBuf,
    state: PathBuf,
}

impl Layout {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("temporary e2e root");
        let cwd = root.path().join("workspace");
        let home = root.path().join("home");
        let sessions = root.path().join("sessions");
        let state = root.path().join("state");
        for path in [&cwd, &home, &sessions, &state] {
            fs::create_dir_all(path).expect("e2e directory");
        }
        fs::write(
            home.join("settings.json"),
            br#"{"smart":{"autoClassifier":"off"}}"#,
        )
        .expect("write the e2e home's settings");
        Self {
            root,
            cwd,
            home,
            sessions,
            state,
        }
    }

    fn set_preference(&self, key: &str, value: serde_json::Value) {
        let path = self.home.join("settings.json");
        let mut settings: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        settings[key] = value;
        fs::write(path, serde_json::to_vec(&settings).unwrap()).unwrap();
    }

    fn fixture(&self, contents: &str) {
        fs::write(self.cwd.join("fixture.txt"), contents).expect("fixture file");
    }

    /// Rewrite `settings.json` with hooks alone.
    fn with_hooks(&self, hooks: &serde_json::Value) {
        let settings = serde_json::json!({
            "hooks": hooks.clone(),
        });
        fs::write(
            self.home.join("settings.json"),
            serde_json::to_vec(&settings).expect("serialize hook settings"),
        )
        .expect("rewrite e2e settings with hooks");
    }

    /// Rewrite `settings.json` with the person's `permissions` alone.
    fn with_permissions(&self, permissions: &serde_json::Value) {
        let settings = serde_json::json!({
            "permissions": permissions.clone(),
        });
        fs::write(
            self.home.join("settings.json"),
            serde_json::to_vec(&settings).expect("serialize permission settings"),
        )
        .expect("rewrite e2e settings with permissions");
    }

    /// Write an executable hook whose whole stdout is `stdout`, and answer with
    /// its path.
    ///
    /// A file rather than an inline `printf`: the command travels through
    /// `settings.json` and then through `sh -lc`, and a JSON payload quoted for
    /// both is unreadable — a test whose fixture cannot be read by eye is a
    /// test nobody can tell is still asking the right question. It lands beside
    /// the temporary root rather than in the workspace, the config home or the
    /// state dir, so nothing under test can mistake it for its own file.
    fn hook_script(&self, name: &str, stdout: &str, exit_code: i32) -> String {
        use std::os::unix::fs::PermissionsExt;

        let dir = self.root.path().join("hooks");
        fs::create_dir_all(&dir).expect("hook script directory");
        let path = dir.join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\ncat <<'ZO_HOOK_JSON'\n{stdout}\nZO_HOOK_JSON\nexit {exit_code}\n"),
        )
        .expect("write hook script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .expect("make the hook script executable");
        path.to_string_lossy().into_owned()
    }
}

/// Record a `.zo` control file the test wrote as the person's own, in the
/// config home the run reads (`ZO_CONFIG_HOME` is the layout's home): what
/// `zo settings trust-local` does for a file zo did not write (153).
fn as_the_persons_own(layout: &Layout, path: &std::path::Path) {
    let real = path.canonicalize().expect("canonical path");
    let bytes = fs::read(&real).expect("the file");
    runtime::remember_local_file(&layout.home, &real, &bytes).expect("record");
}

fn pty(layout: &Layout, base_url: &str, args: &[&str]) -> PtyRun {
    PtyRun::spawn(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        base_url,
        args,
    )
    .expect("spawn zo in PTY")
}

fn interactive_args() -> [&'static str; 2] {
    ["--permission-mode", "danger-full-access"]
}

async fn connect_to_addr_file(path: &std::path::Path, token: &str) -> Client {
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        if let Ok(address) = fs::read_to_string(path) {
            return Client::connect(address.trim(), Some(token.to_string()))
                .await
                .expect("connect to pane events channel");
        }
        assert!(
            Instant::now() < deadline,
            "events address file {} did not appear",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// 골든 파일의 자리.
fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/e2e/golden")
        .join(format!("{name}.bin"))
}

/// 실행마다 달라지는 것만 가린다 — 그 밖은 전부 계약이다.
///
/// 스트림 어디에나 안전하게 쓸 수 있는 규칙만 여기 있다: 세션 id(시각에서
/// 나온다)와 임시 디렉터리 경로. 색·간격·순서·문안은 가리지 않는다.
fn mask_volatile(bytes: &[u8], layout: &Layout) -> Vec<u8> {
    let mut masked = mask_session_ids(bytes);
    // OSC 8 uses the resolved, URL-encoded working directory, which can
    // differ from the temporary path passed to the process.
    if find_bytes(&masked, b"file://").is_some() {
        let cwd = layout.cwd.canonicalize().expect("resolve the fixture directory");
        let base = url::Url::from_directory_path(cwd).expect("fixture directory URL");
        masked = replace_bytes(&masked, base.as_str().as_bytes(), b"file://<path>/");
    }
    for path in [&layout.cwd, &layout.home, &layout.sessions, &layout.state] {
        masked = replace_bytes(&masked, path.to_string_lossy().as_bytes(), b"<path>");
    }
    masked
}

/// Mask the clock on the turn-end row and the version and temporary directory
/// on the session header. Every other byte, including each style, is evidence.
fn mask_history_row(row: &[u8], layout: &Layout, seconds: Seconds) -> Vec<u8> {
    let masked = mask_volatile(row, layout);
    let Ok(text) = std::str::from_utf8(&masked) else { return masked };
    let first = &text[sgr_prefix_len(text)..];
    if let Some(rest) = first.strip_prefix(style::glyphs().thinking) {
        let rest = &rest[sgr_prefix_len(rest)..];
        if let Some(rest) = rest.strip_prefix(zo_ide::status_format::PRODUCT) {
            let rest = &rest[sgr_prefix_len(rest)..];
            if let Some(after) = rest.strip_prefix(' ').and_then(|rest| rest.strip_prefix(PACKAGE_VERSION)) {
                // The last span contains only the displayed directory. A long
                // temporary path can have its middle elided by the renderer.
                if let Some((head, path)) = after.rsplit_once("  ·  ") {
                    let (style, path) = path.split_at(sgr_prefix_len(path));
                    let end = path.find('\u{1b}').unwrap_or(path.len());
                    let before = &text[..text.len() - rest.len()];
                    return format!("{before} {{VERSION}}{head}  ·  {style}<cwd>{}", &path[end..]).into_bytes();
                }
            }
        }
    }
    mask_run_elapsed(text, seconds).unwrap_or_else(|| mask_turn_elapsed(text))
}

/// What a command row's seconds become. `Named` is for a command that
/// always takes a second (the golden keeps a `{ELAPSED}` there, so a row that
/// loses its time fails); `Dropped` is for one that sometimes crosses it.
#[derive(Clone, Copy)]
enum Seconds {
    Named,
    Dropped,
}

/// A completed command can also report its wall time after the result, once
/// it took a second: the machine's pace, so the row reads as it would without.
fn mask_run_elapsed(text: &str, mode: Seconds) -> Option<Vec<u8>> {
    let (body, duration) = text.rsplit_once("  ")?;
    let (seconds, tenth) = duration.strip_suffix('s')?.split_once('.')?;
    if seconds.is_empty() || !seconds.bytes().all(|byte| byte.is_ascii_digit())
        || tenth.len() != 1 || !tenth.as_bytes()[0].is_ascii_digit()
    {
        return None;
    }
    let glyphs = style::glyphs();
    let first = &body[sgr_prefix_len(body)..];
    let call = first.strip_prefix(glyphs.result_first).or_else(|| first.strip_prefix(glyphs.result_rest)).or_else(|| {
        // A confirmed exit puts the coloured check in the spinner's column.
        let indent = &glyphs.result_first[..glyphs.result_first.len() - glyphs.result_first.trim_start().len()];
        let mark = first.strip_prefix(indent)?;
        let after = mark[sgr_prefix_len(mark)..].strip_prefix(strings::TOOL_DONE)?;
        after[sgr_prefix_len(after)..].strip_prefix(' ')
    })?;
    let rest = call[sgr_prefix_len(call)..].strip_prefix(strings::TOOL_RUN)?;
    if !rest[sgr_prefix_len(rest)..].starts_with('(') {
        return None;
    }
    Some(match mode {
        Seconds::Named => format!("{body}  {ELAPSED_TOKEN}").into_bytes(),
        Seconds::Dropped => body.as_bytes().to_vec(),
    })
}

/// Normalize the turn timer and its contribution to the padding before the
/// right-aligned shortcuts, and the wall clock the turn was done at (`HH:MM`,
/// and ` UTC` after it where the machine names no zone, t-166830 — those
/// columns go back to the padding). A change to the padding itself still fails.
fn mask_turn_elapsed(text: &str) -> Vec<u8> {
    let first = &text[sgr_prefix_len(text)..];
    let end_marks = [strings::TOOL_DONE, strings::TOOL_FAILED, style::glyphs().tool_failed];
    let Some(rest) = end_marks.iter().find_map(|mark| first.strip_prefix(*mark)?.strip_prefix(' ')) else {
        return text.as_bytes().to_vec();
    };
    let label = &rest[sgr_prefix_len(rest)..];
    let leads = [strings::TURN_DONE_IN, strings::TURN_ENDED_IN, strings::TURN_STOPPED_IN, strings::TURN_ERROR_IN];
    let Some(clock) = leads.iter().find_map(|lead| label.strip_prefix(*lead)?.strip_prefix(' ')) else {
        return text.as_bytes().to_vec();
    };
    let time = elapsed_len(clock);
    if time == 0 {
        return text.as_bytes().to_vec();
    }
    let before = &text[..text.len() - clock.len()];
    let (tail, utc) = mask_done_clock(&clock[time..]);
    let mut masked = format!("{before}{ELAPSED_TOKEN}");
    if let Some((label, actions)) = tail.split_once("  ") {
        masked.push_str(label);
        masked.push_str(&" ".repeat(time + utc));
        masked.push_str(actions);
    } else {
        masked.push_str(&tail);
    }
    masked.into_bytes()
}

/// `tail` with the `HH:MM` after its leading ` · done ` as [`CLOCK_TOKEN`],
/// the ` UTC` after it too, and the columns that ` UTC` took.
fn mask_done_clock(tail: &str) -> (String, usize) {
    let done = format!(" · {} ", strings::TURN_DONE_AT);
    let is_clock = |at: &str| {
        at.as_bytes().get(..5).is_some_and(|hhmm| {
            hhmm.iter().enumerate().all(|(index, byte)| if index == 2 { *byte == b':' } else { byte.is_ascii_digit() })
        })
    };
    match tail.strip_prefix(done.as_str()) {
        Some(at) if is_clock(at) => {
            let utc = if at[5..].starts_with(" UTC") { " UTC".len() } else { 0 };
            (format!("{done}{CLOCK_TOKEN}{}", &at[5 + utc..]), utc)
        }
        _ => (tail.to_string(), 0),
    }
}

/// The bytes of the SGR sequences `text` opens with.
fn sgr_prefix_len(text: &str) -> usize {
    let mut at = 0;
    while let Some(params) = text[at..].strip_prefix("\u{1b}[") {
        let len = params
            .bytes()
            .take_while(|byte| byte.is_ascii_digit() || *byte == b';')
            .count();
        if params.as_bytes().get(len) != Some(&b'm') {
            break;
        }
        at += "\u{1b}[".len() + len + 1;
    }
    at
}

/// The length of the `0s` … `25h 02m 03s` time `text` opens with, or 0.
fn elapsed_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut at = 0;
    loop {
        let digits = bytes[at..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            return 0;
        }
        at += digits;
        match bytes.get(at) {
            Some(b's') => return at + 1,
            Some(b'h' | b'm') if bytes.get(at + 1) == Some(&b' ') => at += 2,
            _ => return 0,
        }
    }
}

#[test]
fn the_turn_clock_mask_keeps_the_tally_and_alignment() {
    let mark = strings::TOOL_DONE;
    let lead = strings::TURN_DONE_IN;
    let done = strings::TURN_DONE_AT;
    let row = |time: &str, at: &str, steps: usize, gap: usize| {
        format!("\x1b[1m{mark} \x1b[22m\x1b[2m{lead} {time} · {done} {at} · {steps} steps\x1b[22m{}\x1b[1m/find", " ".repeat(gap))
    };
    let expected = mask_turn_elapsed(&row("3s", "09:41", 2, 7));
    assert_eq!(mask_turn_elapsed(&row("12s", "23:05", 2, 6)), expected);
    assert_eq!(mask_turn_elapsed(&row("1m 05s", "00:00", 2, 3)), expected);
    assert_ne!(mask_turn_elapsed(&row("3s", "09:41", 3, 7)), expected);
    assert_ne!(mask_turn_elapsed(&row("3s", "09:41", 2, 6)), expected);
    for text in [format!(" {mark} {lead} 3s"), format!("{mark} {lead} 3x"), "3s in the answer".into()] {
        assert_eq!(mask_turn_elapsed(&text), text.as_bytes());
    }
}

/// A machine that does not say its zone ends a turn on the UTC clock and says
/// so (`done 05:02 UTC`, t-166830): the mask reads that row as it reads a
/// local clock's, its padding included, so a golden is the same bytes on a
/// runner with `date` and on one without.
#[test]
fn the_turn_clock_mask_reads_a_clock_said_in_utc_as_a_local_one() {
    let mark = strings::TOOL_DONE;
    let lead = strings::TURN_DONE_IN;
    let done = strings::TURN_DONE_AT;
    let row = |at: &str, gap: usize| {
        format!("\x1b[1m{mark} \x1b[22m\x1b[2m{lead} 3s · {done} {at} · 2 steps\x1b[22m{}\x1b[1m/find", " ".repeat(gap))
    };
    assert_eq!(mask_turn_elapsed(&row("05:02 UTC", 3)), mask_turn_elapsed(&row("14:02", 7)));
}

/// A machine that does not say how far it is from UTC — no `date`, as on
/// Windows; here a `date` that fails — ends a turn on the UTC clock and says
/// it is UTC: `done 05:02 UTC`, not `done 05:02` as if it were the time where
/// the person is (t-166830).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_turn_ended_where_the_zone_is_not_known_says_its_clock_is_utc() {
    use std::os::unix::fs::PermissionsExt;
    const ROWS: u16 = 40;
    let layout = Layout::new();
    let stub = TempDir::new().expect("a folder for the failing date");
    let date = stub.path().join("date");
    fs::write(&date, "#!/bin/sh\nexit 1\n").expect("write the failing date");
    fs::set_permissions(&date, fs::Permissions::from_mode(0o755)).expect("make it runnable");
    let path = format!("{}:{}", stub.path().display(), std::env::var("PATH").unwrap_or_default());
    let service = ScriptedAnthropicService::text("### Done\n\n- answered\n")
        .await
        .expect("start text provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("PATH", path.as_str())],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Answer\r").expect("send prompt");
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let capture = run.finish();
    let transcript = settled_screen(&capture, ROWS).transcript();
    let done = format!("· {} ", strings::TURN_DONE_AT);
    let clock = transcript
        .iter()
        .find_map(|row| row.split_once(done.as_str()).map(|(_, clock)| clock))
        .unwrap_or_else(|| panic!("no row says when the turn was done: {transcript:#?}"));
    assert_eq!(clock.get(5..9), Some(" UTC"), "the clock says it is UTC: {clock}");
}

/// Whether a command took a second, and so shows its seconds after its
/// result, is the machine's pace: its row reads the same with them or without
/// (I-t146897-5 — a context hook's `printf` crossed the second under load,
/// and its row no longer matched the golden's).
#[test]
fn only_the_measured_seconds_on_a_command_row_are_masked() {
    let layout = Layout::new();
    let lead = format!("\x1b[2m{}\x1b[22m\x1b[1mRun\x1b[22m(sleep 3)  1 line", style::glyphs().result_first);
    let row = |text: &str, seconds| mask_history_row(text.as_bytes(), &layout, seconds);
    let quick = row(&lead, Seconds::Dropped);
    assert_eq!(quick, lead.as_bytes());
    assert_eq!(row(&format!("{lead}  3.1s"), Seconds::Dropped), quick);
    assert_eq!(row(&format!("{lead}  12.0s"), Seconds::Dropped), quick);
    let named = row(&format!("{lead}  3.1s"), Seconds::Named);
    assert_eq!(named, format!("{lead}  {ELAPSED_TOKEN}").as_bytes());
    assert_eq!(row(&format!("{lead}  12.0s"), Seconds::Named), named);
    let checked = format!("  \x1b[32m{}\x1b[39m \x1b[1mRun\x1b[22m(sleep 3)  1 line", strings::TOOL_DONE);
    assert_eq!(row(&format!("{checked}  3.1s"), Seconds::Named), format!("{checked}  {ELAPSED_TOKEN}").as_bytes());
    assert_eq!(row(&format!("{checked}  12.0s"), Seconds::Dropped), checked.as_bytes());
    // A row that lost its time reads differently from one that kept it.
    assert_ne!(row(&lead, Seconds::Named), named);
    assert_eq!(mask_run_elapsed(&format!("{lead}  3.11s"), Seconds::Named), None);
    assert_eq!(mask_run_elapsed("the answer took  3.1s", Seconds::Named), None);
}

/// `session-<millis>-<n>` 을 고정 문자열로. 숫자 자리는 시계에서 온다.
fn mask_session_ids(row: &[u8]) -> Vec<u8> {
    const MARKER: &[u8] = b"session-";
    let mut out = Vec::with_capacity(row.len());
    let mut index = 0;
    while index < row.len() {
        if row[index..].starts_with(MARKER) {
            let mut end = index + MARKER.len();
            while row
                .get(end)
                .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'-')
            {
                end += 1;
            }
            out.extend_from_slice(b"session-<id>");
            index = end;
            continue;
        }
        out.push(row[index]);
        index += 1;
    }
    out
}

fn replace_bytes(haystack: &[u8], needle: &[u8], with: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut index = 0;
    while index < haystack.len() {
        if haystack[index..].starts_with(needle) {
            out.extend_from_slice(with);
            index += needle.len();
            continue;
        }
        out.push(haystack[index]);
        index += 1;
    }
    out
}

/// 골든과 견준다. `ZO_E2E_BLESS=1` 이면 대신 **다시 쓴다** — 기본 실행에서는
/// 파일을 쓰지 않는다(관문이 스스로 정답을 고쳐 쓰면 관문이 아니다).
fn assert_golden_bytes(actual: &[u8], name: &str, scenario: &str) {
    let path = golden_path(name);
    if std::env::var_os("ZO_E2E_BLESS").is_some() {
        fs::write(&path, mask_version(actual, PACKAGE_VERSION)).expect("write golden");
        return;
    }
    let expected = fs::read(&path)
        .unwrap_or_else(|error| panic!("{scenario}: read {}: {error}", path.display()));
    compare_golden_bytes(&expected, actual, PACKAGE_VERSION).unwrap_or_else(|error| {
        panic!(
            "{scenario}: {error}\n\n\
             (`ZO_E2E_BLESS=1 cargo test -p zo-ide --test e2e_hermetic` rewrites the golden \
             once the change is intended)"
        )
    });
}

/// Releases change the boot card and pipe heading, but not the transcript contract.
/// Match only the supplied package version; other version-like text is still evidence.
fn mask_version(bytes: &[u8], version: &str) -> Vec<u8> {
    let tokened = replace_bytes(bytes, format!("v{version}").as_bytes(), VERSION_TOKEN);
    fold_padding_after(&tokened, VERSION_TOKEN)
}

/// After every `token`, the first run of spaces folds to one: that run is the
/// box padding whose length is the version's width in disguise.
fn fold_padding_after(bytes: &[u8], token: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(token) {
            out.extend_from_slice(token);
            at += token.len();
            // Copy the tail glued to the token (a closing paren, a colour
            // reset) up to the padding, then fold the padding itself.
            while at < bytes.len() && bytes[at] != b' ' && bytes[at] != b'\n' {
                out.push(bytes[at]);
                at += 1;
            }
            let mut spaces = 0;
            while at < bytes.len() && bytes[at] == b' ' {
                spaces += 1;
                at += 1;
            }
            if spaces > 0 {
                out.push(b' ');
            }
            continue;
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}

/// The version's WIDTH must not leak into the row either: `v1.3.9` and
/// `v1.3.10` pad the boot card's first row differently, so the golden blessed
/// under one width would fail every patch that changes it (v1.3.10 was the
/// first). Both sides of a comparison are masked, so nothing else moves.
#[test]
fn the_version_mask_hides_the_versions_width_too() {
    let five: &[u8] = "\u{1b}[2m│ >_ zo (v1.3.9)      │ next".as_bytes();
    let six: &[u8] = "\u{1b}[2m│ >_ zo (v1.3.10)     │ next".as_bytes();
    assert_eq!(mask_version(five, "1.3.9"), mask_version(six, "1.3.10"));
    // A golden already holding the token compares equal to a fresh capture.
    let golden: &[u8] = "\u{1b}[2m│ >_ zo (v{VERSION})      │ next".as_bytes();
    assert_eq!(mask_version(golden, "1.3.10"), mask_version(six, "1.3.10"));
}

fn compare_golden_bytes(expected: &[u8], actual: &[u8], version: &str) -> Result<(), String> {
    let expected = mask_version(expected, version);
    let actual = mask_version(actual, version);
    if expected == actual {
        return Ok(());
    }
    // Goldens are rows, not a stream protocol. Text patches may leave one
    // record terminator at EOF; accept it only when removing that byte makes
    // the complete golden equal. A real final empty row still compares above.
    if expected
        .strip_suffix(b"\n")
        .is_some_and(|without_terminator| without_terminator == actual.as_slice())
    {
        return Ok(());
    }
    let expected_rows: Vec<&[u8]> = expected.split(|byte| *byte == b'\n').collect();
    let actual_rows: Vec<&[u8]> = actual.split(|byte| *byte == b'\n').collect();
    for (index, (want, got)) in expected_rows.iter().zip(actual_rows.iter()).enumerate() {
        if want != got {
            return Err(format!(
                "row {index} differs\n  want: {}\n  got : {}",
                escape(want),
                escape(got)
            ));
        }
    }
    Err(format!(
        "row count differs — want {}, got {}\n  first extra: {}",
        expected_rows.len(),
        actual_rows.len(),
        escape(
            expected_rows
                .get(actual_rows.len())
                .or_else(|| actual_rows.get(expected_rows.len()))
                .unwrap_or(&&b""[..])
        )
    ))
}

#[test]
fn golden_comparison_masks_the_supplied_version_on_both_sides() {
    let tokenized = [b"\x1b[1mzo (".as_slice(), VERSION_TOKEN, b")\x1b[22m\nzo ", VERSION_TOKEN].concat();
    for version in [PACKAGE_VERSION, "98.76.54", "2.0.0-rc.1+build.42"] {
        let rendered = format!("\x1b[1mzo (v{version})\x1b[22m\nzo v{version}");
        for (expected, actual) in [
            (tokenized.as_slice(), rendered.as_bytes()),
            (rendered.as_bytes(), tokenized.as_slice()),
        ] {
            assert_eq!(compare_golden_bytes(expected, actual, version), Ok(()));
        }
    }
}

#[test]
fn golden_comparison_rejects_a_non_version_byte_difference() {
    let expected = format!("\x1b[1mzo (v{PACKAGE_VERSION})\x1b[22m\nanswer");
    for (from, to) in [(b'z', b'Z'), (b'1', b'2'), (b'(', b' '), (b'a', b'A')] {
        let mut actual = expected.as_bytes().to_vec();
        let index = actual.iter().position(|byte| *byte == from).expect("fixture byte");
        actual[index] = to;
        assert!(compare_golden_bytes(expected.as_bytes(), &actual, PACKAGE_VERSION).is_err());
    }
}

/// 실패 메시지에서 SGR 이 터미널을 물들이지 않도록 이스케이프한다.
fn escape(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('\u{1b}', "ESC")
}

/// 스크롤백에 커밋된 **모든 행**을 바이트 그대로 골든과 견준다.
/// The golden pins the transcript's rows byte for byte, as a PREFIX of what
/// was captured: the test waits until the golden's last row is committed and
/// then finishes, and whatever the TUI commits after that moment — the
/// turn-end rule, the `/exit` echo — is timing, not transcript. Comparing the
/// whole capture made the goldens race the commit animation (red 1 run in 5 on
/// this machine: "row count differs — want 15, got 19").
fn assert_history_golden(capture: &[u8], name: &str, scenario: &str, layout: &Layout) {
    assert_history_golden_with(capture, name, scenario, layout, Seconds::Named);
}

fn assert_history_golden_with(capture: &[u8], name: &str, scenario: &str, layout: &Layout, seconds: Seconds) {
    let rows = history_rows_raw(capture);
    assert!(!rows.is_empty(), "{scenario}: no history rows were captured");
    let masked: Vec<Vec<u8>> = rows
        .iter()
        .map(|row| mask_history_row(row, layout, seconds))
        .collect();
    if std::env::var_os("ZO_E2E_BLESS").is_some() {
        assert_golden_bytes(&masked.join(&b'\n'), name, scenario);
        return;
    }
    let path = golden_path(name);
    let expected = fs::read(&path)
        .unwrap_or_else(|error| panic!("{scenario}: read {}: {error}", path.display()));
    let expected_rows: Vec<&[u8]> = expected.split(|byte| *byte == b'\n').collect();
    let prefix: Vec<Vec<u8>> = masked.iter().take(expected_rows.len()).cloned().collect();
    assert!(
        prefix.len() == expected_rows.len(),
        "{scenario}: only {} of the golden's {} rows were captured\n  last captured: {}",
        prefix.len(),
        expected_rows.len(),
        prefix.last().map_or_else(String::new, |row| escape(row))
    );
    assert_golden_bytes(&prefix.join(&b'\n'), name, scenario);
}

/// 뷰포트 화면(피커 등)은 프레임이 여러 번 다시 그려지므로 캡처 전체를 그대로
/// 비교할 수 없다. 대신 **자리잡은 마지막 프레임**에서 화면 한 덩어리를 잘라
/// 골든으로 삼고, 그 덩어리가 캡처 안에 바이트 그대로 있는지 본다. 줄 단위
/// 마커보다 훨씬 촘촘하다: 색·간격·행 순서가 모두 골든 안에 있다.
fn assert_block_golden(
    capture: &[u8],
    name: &str,
    scenario: &str,
    layout: &Layout,
    start: &[u8],
    end: &[u8],
) {
    let masked = mask_volatile(capture, layout);
    let block = settled_block(&masked, start, end)
        .unwrap_or_else(|| panic!("{scenario}: neither anchor was drawn in the capture"));
    if std::env::var_os("ZO_E2E_BLESS").is_some() {
        fs::write(golden_path(name), &block).expect("write golden");
        return;
    }
    let expected = fs::read(golden_path(name)).expect("read golden");
    assert_eq!(
        escape(&expected),
        escape(&block),
        "{scenario}: the settled screen differs from the golden \
         (`ZO_E2E_BLESS=1 …` rewrites it once the change is intended)"
    );
}

/// 두 닻 사이의 마지막 화면. 시작 닻은 **마지막** 등장을 쓴다 — 그리는 도중의
/// 반쪽 프레임이 아니라 자리잡은 프레임을 잡기 위해서다.
fn settled_block(capture: &[u8], start: &[u8], end: &[u8]) -> Option<Vec<u8>> {
    let begin = capture
        .windows(start.len())
        .rposition(|window| window == start)?;
    let tail = &capture[begin..];
    let finish = tail.windows(end.len()).position(|window| window == end)? + end.len();
    Some(tail[..finish].to_vec())
}

fn assert_mock_http_contract(requests: &[CapturedRequest], expected: usize) {
    assert_eq!(requests.len(), expected);
    for request in requests {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v1/messages");
        assert!(request.stream);
        assert_eq!(
            request.headers.get("x-api-key").map(String::as_str),
            Some("test-dummy-key")
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_boot_card_and_direct_heading_answer() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text(DIRECT_ANSWER)
        .await
        .expect("start direct-answer script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Give me the deterministic heading and two bullets\r")
        .expect("send direct prompt");
    run.wait_for_history_row("second item", TEST_TIMEOUT);
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let capture = run.finish();

    assert_history_golden(&capture, "direct-answer", "boot card + direct heading answer", &layout);
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 1, "unexpected requests: {requests:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_loop_three_runs_three_iterations_and_completes() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start loop mock service");
    let args = interactive_args();
    let mut run = pty(&layout, &service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/loop 3 PARITY_SCENARIO:streaming_text echo hi\r")
        .expect("start fixed loop");
    run.wait_for("runs 3/50", TEST_TIMEOUT);
    let capture = run.finish();

    assert!(
        String::from_utf8_lossy(&capture).contains("completed"),
        "fixed loop never reported completion"
    );
    let requests = service.captured_requests().await;
    assert_mock_http_contract(&requests, 3);
}

/// A pipe closes stdin immediately after its one prompt, but a bounded
/// headless loop owns the process until the shared loop controller completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_headless_loop_runs_twice_one_second_apart_then_exits() {
    const ANSWER: &str = "HEADLESS_LOOP_ITERATION_DONE";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text(ANSWER)
        .await
        .expect("start headless loop script");
    let started = Instant::now();
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &[
            "--plain",
            "--loop-every",
            "1s",
            "--loop-max",
            "2",
            "--permission-mode",
            "danger-full-access",
        ],
        b"repeat this prompt\n",
    )
    .expect("run bounded headless loop");

    assert!(output.status.success(), "headless loop exited with {:?}", output.status);
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "the second iteration did not wait for the interval"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.matches(ANSWER).count(), 2, "stdout was:\n{stdout}");
    assert_eq!(service.request_bodies().await.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_json_headless_loop_emits_one_boundary_object_per_iteration() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("json loop answer")
        .await
        .expect("start headless JSON loop script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &[
            "--json",
            "--loop-every",
            "1s",
            "--loop-max",
            "2",
            "--permission-mode",
            "danger-full-access",
        ],
        b"repeat JSON prompt\n",
    )
    .expect("run JSON headless loop");
    assert!(output.status.success(), "JSON loop exited with {:?}", output.status);

    let loop_rows: Vec<serde_json::Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).expect("every JSON line parses"))
        .filter(|row: &serde_json::Value| row["type"] == "loop")
        .collect();
    assert_eq!(
        loop_rows,
        vec![
            serde_json::json!({
                "type": "loop", "iteration": 1, "of": 2,
                "trigger": "every 1s", "outcome": "continue"
            }),
            serde_json::json!({
                "type": "loop", "iteration": 2, "of": 2,
                "trigger": "every 1s", "outcome": "done"
            }),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_headless_until_exits_two_when_its_run_limit_wins() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("condition still pending")
        .await
        .expect("start until-loop script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &[
            "--plain",
            "--loop-until",
            "false",
            "--loop-max",
            "1",
            "--permission-mode",
            "danger-full-access",
        ],
        b"check the condition\n",
    )
    .expect("run bounded until loop");

    assert_eq!(output.status.code(), Some(2), "stderr was {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(service.request_bodies().await.len(), 1);
}

/// The many lines the computer-use errand's second reader asks zo: a head, a
/// blank line, the state, a blank line, the answer's contract — the shape
/// `pasted()` writes (`crates/zerocode-shell/src/computer_use/errand/team.rs`).
const READER_PROMPT: &str =
    "PARITY_SCENARIO:streaming_text second reader head\n\nstate:\n{\"a\":1}\n\nanswer with one line of JSON";

/// The second reader's arguments: one session of its own, headless, nothing
/// to spawn, read-only, the answer written to `last_message`.
fn reader_args(last_message: &str) -> [&str; 6] {
    ["-p", "--no-spawn", "--permission-mode", "read-only", "--last-message", last_message]
}

/// The text blocks of every user message in one request body, a message to a
/// row.
fn user_texts(body: &serde_json::Value) -> Vec<Vec<String>> {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "user")
        .map(|message| match &message["content"] {
            serde_json::Value::String(text) => vec![text.clone()],
            serde_json::Value::Array(blocks) => blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// Feed `stdin` to the second reader's `zo -p` on a pipe; its exit, stdout,
/// and the user messages of every request the model was sent.
async fn read_on_a_pipe(stdin: &[u8]) -> (std::process::Output, Vec<Vec<Vec<String>>>) {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("spawn mock anthropic service");
    let last_message = layout.root.path().join("last-message.txt");
    let last_message = last_message.to_string_lossy();
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &reader_args(&last_message),
        stdin,
    )
    .expect("run zo -p on a pipe");
    let requests = service
        .captured_requests()
        .await
        .iter()
        .map(|request| {
            let body: serde_json::Value =
                serde_json::from_str(&request.raw_body).expect("the request body is JSON");
            user_texts(&body)
        })
        .collect();
    (output, requests)
}

/// The second reader's prompt in one bracketed paste and the line that ends
/// it reaches the model whole: the first request's one user message is
/// exactly those lines, blank lines kept, and nothing is steered. This is the
/// pipe road; the PTY road is pinned elsewhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_pasted_many_line_prompt_on_a_pipe_is_one_submission() {
    let stdin = format!("\u{1b}[200~{READER_PROMPT}\u{1b}[201~\n");
    let (output, requests) = read_on_a_pipe(stdin.as_bytes()).await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "zo -p exited with {:?}, stderr {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(requests.len(), 1, "one submission, one request: {requests:#?}");
    assert_eq!(
        requests[0],
        vec![vec![READER_PROMPT.to_string()]],
        "the first request's one user message is the whole paste"
    );
    assert!(!stdout.contains("steer queued"), "nothing was steered:\n{stdout}");
}

/// The same lines without the envelope reach the model just as whole: a pipe
/// is one prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_many_line_prompt_on_a_pipe_is_one_submission_without_the_paste() {
    let (output, requests) = read_on_a_pipe(format!("{READER_PROMPT}\n").as_bytes()).await;
    assert!(output.status.success(), "stderr {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(requests, vec![vec![vec![READER_PROMPT.to_string()]]]);
}

/// `auth.reload` is received while no turn owns the channel. The TUI paints
/// the shared wording on its status row once; it is neither transcript replay
/// nor a timer-driven notice that can repeat forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_auth_reload_shows_the_account_label_once_in_the_idle_tui() {
    const TOKEN: &str = "auth-switch-test-token";
    const LABEL: &str = "work-account";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused")
        .await
        .expect("start idle provider");
    let addr_file = layout.root.path().join("events.addr");
    let account_home = layout.root.path().join("account");
    fs::create_dir_all(&account_home).expect("account directory");
    let addr_file_text = addr_file.to_string_lossy().into_owned();
    let account_home_text = account_home.to_string_lossy().into_owned();
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[
            ("ZO_EVENTS_ADDR_FILE", addr_file_text.as_str()),
            ("ZO_SERVE_TOKEN", TOKEN),
        ],
    )
    .expect("spawn idle TUI");
    run.wait_for(READY, TEST_TIMEOUT);

    let mut client = connect_to_addr_file(&addr_file, TOKEN).await;
    let response = client
        .call(
            method::AUTH_RELOAD,
            serde_json::json!({
                "provider": "anthropic",
                "label": LABEL,
                "claude_config_dir": account_home_text,
            }),
        )
        .await
        .expect("auth.reload");
    assert_eq!(response["account"]["label"], LABEL);

    let notice = format!("계정 전환 · {LABEL}");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        strip_ansi(&String::from_utf8_lossy(bytes)).contains(&notice)
    });
    let capture = run.finish();
    let plain = strip_ansi(&String::from_utf8_lossy(&capture));
    assert_eq!(plain.matches(&notice).count(), 1, "pty was:\n{plain}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_auth_reload_is_one_append_only_line_in_the_plain_frontend() {
    const TOKEN: &str = "plain-auth-switch-token";
    const LABEL: &str = "personal-account";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused")
        .await
        .expect("start idle provider");
    let addr_file = layout.root.path().join("plain-events.addr");
    let account_home = layout.root.path().join("plain-account");
    fs::create_dir_all(&account_home).expect("account directory");
    let addr_file_text = addr_file.to_string_lossy().into_owned();
    let account_home_text = account_home.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &[
            "--plain",
            "--events-bind",
            "127.0.0.1:0",
            "--permission-mode",
            "danger-full-access",
        ],
        &[
            ("ZO_EVENTS_ADDR_FILE", addr_file_text.as_str()),
            ("ZO_SERVE_TOKEN", TOKEN),
        ],
    )
    .expect("spawn idle plain frontend");

    let mut client = connect_to_addr_file(&addr_file, TOKEN).await;
    client
        .call(
            method::AUTH_RELOAD,
            serde_json::json!({
                "provider": "anthropic",
                "label": LABEL,
                "claude_config_dir": account_home_text,
            }),
        )
        .await
        .expect("auth.reload");
    let notice = format!("계정 전환 · {LABEL}");
    run.wait_for(&notice, TEST_TIMEOUT);
    let capture = run.finish();
    let plain = strip_ansi(&String::from_utf8_lossy(&capture));
    assert_eq!(plain.matches(&notice).count(), 1, "pty was:\n{plain}");
}

/// The window's mail pointer, as the window sends it in a notice (t-75726).
const NOTICE_POINTER: &str = "You have 1 orchestration message. Run `zerocode-orc check`.";

/// The user records of every transcript under `root`, in file order: the
/// words of each and the `origin` its record names.
fn user_records(root: &std::path::Path) -> Vec<(String, Option<String>)> {
    let mut records = Vec::new();
    for path in transcripts(root) {
        let contents = fs::read_to_string(&path).unwrap_or_default();
        for record in contents
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        {
            if record["type"] != "message" || record["message"]["role"] != "user" {
                continue;
            }
            let words = record["message"]["blocks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            records.push((words, record["origin"].as_str().map(str::to_string)));
        }
    }
    records
}

/// The turn-start frames the watcher has seen, each with the `origin` it
/// names.
fn turn_starts(frames: &Frames) -> Vec<Option<String>> {
    frames
        .lock()
        .unwrap()
        .iter()
        .filter(|frame| frame["type"] == "turn" && frame["phase"] == "start")
        .map(|frame| frame["origin"].as_str().map(str::to_string))
        .collect()
}

/// Wait until the watcher has seen `count` turns end.
async fn wait_for_turn_ends(frames: &Frames, count: usize) {
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        let ended = frames
            .lock()
            .unwrap()
            .iter()
            .filter(|frame| frame["type"] == "turn" && frame["phase"] == "end")
            .count();
        if ended >= count {
            return;
        }
        assert!(Instant::now() < deadline, "{ended} of {count} turns ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The window's mail notice wakes an idle root (t-75726). The pointer opens a
/// turn that is the window's: its start frame and its user record say
/// `notice`, and the screen shows it as the window's line. The draft the
/// person was typing is neither sent nor cleared — Enter after the turn sends
/// it, as the person's own turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_notice_wakes_an_idle_root_and_leaves_the_draft() {
    const DRAFT: &str = "half a thought";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("Read the mail.")
        .await
        .expect("start provider");
    let address = layout.root.path().join("notice.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &interactive_args(),
        &[("ZO_EVENTS_ADDR_FILE", address_text.as_str()), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(DRAFT.as_bytes()).expect("type a draft");
    run.wait_for_screen(DRAFT, 40, TEST_TIMEOUT);

    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session = info["id"].as_str().expect("the channel names its session").to_string();
    let (frames, watcher) = watch_frames(&address, &session).await;
    let queued = client
        .call(
            method::STEER,
            serde_json::json!({"id": session, "kind": "notice", "text": NOTICE_POINTER}),
        )
        .await
        .expect("an idle root takes a notice");
    assert!(queued["turn_id"].is_null(), "{queued}");
    assert_eq!(queued["receipt"], "queued", "{queued}");
    assert_eq!(queued["merged"], 0, "{queued}");

    run.wait_for_history_row("창 알림 · You have 1 orchestration message", TEST_TIMEOUT);
    wait_for_turn_ends(&frames, 1).await;
    let bodies = service.request_bodies().await;
    assert!(
        bodies.iter().any(|body| {
            serde_json::from_str::<serde_json::Value>(body)
                .is_ok_and(|body| user_text_contains(&body, NOTICE_POINTER))
        }),
        "the notice opened a turn with the pointer as its words"
    );
    assert!(
        !bodies.iter().any(|body| body.contains(DRAFT)),
        "the draft was not sent with the notice"
    );
    run.wait_for_screen(DRAFT, 40, TEST_TIMEOUT);

    run.send(b"\r").expect("send the draft");
    wait_for_turn_ends(&frames, 2).await;
    let bodies = service.request_bodies().await;
    assert!(
        bodies.iter().any(|body| {
            serde_json::from_str::<serde_json::Value>(body)
                .is_ok_and(|body| user_text_contains(&body, DRAFT))
        }),
        "the draft stayed in the composer and went out as the person's turn"
    );
    assert_eq!(
        turn_starts(&frames),
        vec![Some("notice".to_string()), None],
        "the notice's turn says who opened it; the person's says nothing"
    );
    let records = user_records(&layout.sessions);
    let origin_of = |words: &str| {
        records
            .iter()
            .find(|(said, _)| said.contains(words))
            .unwrap_or_else(|| panic!("no user record holds {words:?}: {records:?}"))
            .1
            .clone()
    };
    assert_eq!(origin_of(NOTICE_POINTER), Some("notice".to_string()), "{records:?}");
    assert_eq!(origin_of(DRAFT), None, "{records:?}");
    watcher.abort();
    let _ = run.finish();
}

/// A turn that used up its iterations in an interactive session ends alone: a
/// later window notice and a later user turn on the same PTY still run and reach
/// the provider with their own inputs and origins. The provider of the test calls
/// a tool in the last request too, which asks for none: only so is the budget used
/// up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_turn_out_of_iterations_allows_subsequent_notice_and_user_turns() {
    const FIRST_PROMPT: &str = "check the workflows";
    const FOLLOWUP: &str = "fresh user turn after the budget";
    const BUDGET_ENDED: &str = "turn ended: runtime budget exhausted: Iterations";
    const AFTER_BUDGET_ANSWER: &str = "Recovered after the budget.";

    let layout = Layout::new();
    let calls: Vec<(&str, serde_json::Value)> = (1..=5)
        .map(|round| {
            (
                "WorkflowValidate",
                serde_json::json!({
                    "name": format!("round-{round}"),
                    "description": "preview only",
                    "mode": "phases",
                    "budget": { "max_agents": 5 },
                    "isolation": "none",
                    "apply": "none",
                    "phases": [
                        { "id": "p", "prompt": "do it" },
                        { "id": "review", "over": "p", "prompt": "review {item}", "schema": { "type": "object" } }
                    ]
                }),
            )
        })
        .collect();
    let service = ScriptedAnthropicService::tool_calls_strict(&calls, AFTER_BUDGET_ANSWER)
        .await
        .expect("start provider");
    let address = layout.root.path().join("budget-notice.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &interactive_args(),
        &[
            ("ZO_EVENTS_ADDR_FILE", address_text.as_str()),
            ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN),
            ("ZO_MAX_ITERATIONS", "5"),
        ],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);

    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session = info["id"].as_str().expect("the channel names its session").to_string();
    let (frames, watcher) = watch_frames(&address, &session).await;

    run.send(format!("{FIRST_PROMPT}\r").as_bytes()).expect("send first prompt");
    wait_for_turn_ends(&frames, 1).await;
    run.wait_for_history_row(BUDGET_ENDED, TEST_TIMEOUT);
    let requests_in_budget = service.request_bodies().await.len();
    assert_eq!(requests_in_budget, calls.len(), "the budget must end the turn after five rounds");

    let queued = client
        .call(method::STEER, serde_json::json!({"id": session, "kind": "notice", "text": NOTICE_POINTER}))
        .await
        .expect("an idle root after the budget takes a notice");
    assert!(queued["turn_id"].is_null(), "{queued}");
    assert_eq!(queued["receipt"], "queued", "{queued}");
    assert_eq!(queued["merged"], 0, "{queued}");
    wait_for_turn_ends(&frames, 2).await;

    run.send(format!("{FOLLOWUP}\r").as_bytes()).expect("send follow-up user input");
    wait_for_turn_ends(&frames, 3).await;

    let bodies = service.request_bodies().await;
    assert_budget_request_bodies(&bodies, calls.len(), FIRST_PROMPT, FOLLOWUP);
    assert_post_budget_turns(&bodies[requests_in_budget..], FOLLOWUP, AFTER_BUDGET_ANSWER);
    assert_budget_events_and_records(&frames, &layout.sessions, FIRST_PROMPT, FOLLOWUP);
    watcher.abort();
    let _ = run.finish();
}

struct TrailingUserTurn {
    boundary: usize,
    prev_assistant: Vec<String>,
    user_inputs: Vec<String>,
    reminders: Vec<String>,
}

fn message_text_blocks(message: &serde_json::Value) -> Vec<String> {
    match &message["content"] {
        serde_json::Value::String(text) => vec![text.clone()],
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn message_has_tool_blocks(message: &serde_json::Value) -> bool {
    message["content"].as_array().is_some_and(|blocks| {
        blocks
            .iter()
            .any(|block| matches!(block["type"].as_str(), Some("tool_use" | "tool_result")))
    })
}

fn assert_budget_request_bodies(
    bodies: &[String],
    budget_rounds: usize,
    first_prompt: &str,
    followup: &str,
) {
    let expected_ids: Vec<String> = (0..budget_rounds)
        .map(|index| format!("toolu_scheduled_{index}"))
        .collect();
    assert_eq!(
        expected_ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
        budget_rounds,
        "all five scheduled tool call ids must be unique"
    );
    assert_eq!(
        bodies.len(),
        budget_rounds + 2,
        "expected five requests in the budget plus notice and user requests: {bodies:?}"
    );
    for (request_index, raw_body) in bodies.iter().enumerate() {
        let body = parse_body(raw_body);
        let paired = e2e::scripted::validate_tool_call_pairs(&body)
            .unwrap_or_else(|error| panic!("request {request_index} broke tool pairing ({error}): {body}"));
        let expected_slice = &expected_ids[..request_index.min(budget_rounds)];
        assert_eq!(
            paired.as_slice(),
            expected_slice,
            "request {request_index} paired tool ids did not match expected order/count: {body}"
        );
        let messages = body["messages"].as_array().expect("messages array");
        assert!(!messages.is_empty(), "request {request_index} must not be empty");
        let mut tool_use_ids = Vec::new();
        let mut tool_result_ids = Vec::new();
        for message in messages {
            for block in message["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("tool_use") => {
                        assert_eq!(
                            block["name"].as_str(),
                            Some("WorkflowValidate"),
                            "request {request_index} carried unexpected tool_use: {block}"
                        );
                        tool_use_ids.push(block["id"].as_str().expect("tool_use id").to_string());
                    }
                    Some("tool_result") => {
                        assert_ne!(
                            block.get("is_error").and_then(serde_json::Value::as_bool),
                            Some(true),
                            "request {request_index} carried error or synthetic tool_result: {block}"
                        );
                        tool_result_ids.push(
                            block["tool_use_id"].as_str().expect("tool_result tool_use_id").to_string(),
                        );
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(tool_use_ids.as_slice(), expected_slice, "request {request_index} tool_use ids: {body}");
        assert_eq!(tool_result_ids.as_slice(), expected_slice, "request {request_index} tool_result ids: {body}");
        assert_eq!(
            tool_use_ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
            expected_slice.len(),
            "request {request_index} duplicated a tool_use id: {tool_use_ids:?}"
        );
        assert_eq!(
            tool_result_ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
            expected_slice.len(),
            "request {request_index} duplicated a tool_result id: {tool_result_ids:?}"
        );
        assert_eq!(messages[0]["role"].as_str(), Some("user"), "request {request_index} must open with user");
        assert_eq!(
            message_text_blocks(&messages[0]),
            [first_prompt],
            "request {request_index} must preserve the opening user prompt: {body}"
        );
        if request_index < budget_rounds {
            assert!(
                !user_text_contains(&body, NOTICE_POINTER),
                "request {request_index} unexpectedly carried notice: {body}"
            );
            assert!(
                !user_text_contains(&body, followup),
                "request {request_index} unexpectedly carried follow-up: {body}"
            );
        }
    }
}

fn trailing_user_turn(body: &serde_json::Value) -> TrailingUserTurn {
    let messages = body["messages"].as_array().expect("messages array");
    assert_eq!(
        messages.last().and_then(|message| message["role"].as_str()),
        Some("user"),
        "request must end with a user-role message: {body}"
    );
    let boundary = messages
        .iter()
        .rposition(|message| message["role"] == "assistant")
        .unwrap_or_else(|| panic!("request must contain a preceding assistant turn: {body}"));
    let prev_assistant = message_text_blocks(&messages[boundary]);
    assert!(
        !message_has_tool_blocks(&messages[boundary]),
        "preceding assistant boundary must be a settled text reply, not a tool call: {body}"
    );
    let tail = &messages[boundary + 1..];
    assert!(!tail.is_empty(), "trailing user turn must not be empty: {body}");
    let mut user_inputs = Vec::new();
    let mut reminders = Vec::new();
    for message in tail {
        assert_eq!(
            message["role"].as_str(),
            Some("user"),
            "every message after the last assistant turn must have role user: {body}"
        );
        assert!(!message_has_tool_blocks(message), "new turn tail must not carry tool blocks: {body}");
        for text in message_text_blocks(message) {
            if text.contains("<system-reminder>") {
                reminders.push(text);
            } else {
                user_inputs.push(text);
            }
        }
    }
    TrailingUserTurn { boundary, prev_assistant, user_inputs, reminders }
}

fn assert_post_budget_turns(
    post_budget: &[String],
    followup: &str,
    after_budget_answer: &str,
) {
    assert_eq!(post_budget.len(), 2, "expected notice and user provider requests: {post_budget:?}");
    let notice_body = parse_body(&post_budget[0]);
    let notice_turn = trailing_user_turn(&notice_body);
    assert!(
        notice_turn.prev_assistant.iter().any(|text| text.contains("Iteration budget exhausted")),
        "notice turn must follow the budget closer: {:?}",
        notice_turn.prev_assistant
    );
    assert_eq!(
        notice_turn.user_inputs,
        [NOTICE_POINTER],
        "notice turn's latest user input must be only the notice pointer: {notice_body}"
    );
    assert!(
        notice_turn.reminders.iter().any(|text| {
            text.contains("[zo:task-continuity]") && text.contains("<system-reminder>")
        }),
        "notice turn's trailing user role must carry its task-continuity reminder wrapper: {:?}",
        notice_turn.reminders
    );
    assert!(
        notice_turn.reminders.iter().any(|text| {
            text.contains("[zo:turn-budget-continuation]") && text.contains("<system-reminder>")
        }),
        "notice turn's trailing user role must carry the post-budget continuation wrapper: {:?}",
        notice_turn.reminders
    );
    assert!(!user_text_contains(&notice_body, followup), "notice request carried follow-up: {notice_body}");

    let followup_body = parse_body(&post_budget[1]);
    let followup_turn = trailing_user_turn(&followup_body);
    assert!(
        followup_turn.boundary > notice_turn.boundary,
        "follow-up turn must open after the notice turn's assistant reply ({} <= {})",
        followup_turn.boundary,
        notice_turn.boundary
    );
    assert_eq!(
        followup_turn.prev_assistant,
        [after_budget_answer],
        "follow-up turn must directly follow the notice turn's assistant answer: {followup_body}"
    );
    assert!(
        followup_body["messages"].as_array().expect("messages array")
            [notice_turn.boundary + 1..followup_turn.boundary]
            .iter()
            .any(|message| {
                message["role"] == "user"
                    && message_text_blocks(message).iter().any(|text| text.as_str() == NOTICE_POINTER)
            }),
        "notice input must stay in the turn before the notice assistant reply: {followup_body}"
    );
    assert_eq!(
        followup_turn.user_inputs,
        [followup],
        "follow-up turn's latest user input must be only the fresh person input: {followup_body}"
    );
    assert!(
        followup_turn.reminders.iter().all(|text| !text.contains(NOTICE_POINTER)),
        "follow-up trailing reminders must not repeat the notice pointer: {:?}",
        followup_turn.reminders
    );
    assert!(
        followup_turn.reminders.iter().all(|text| !text.contains("[zo:task-continuity]")),
        "follow-up person turn should not carry a mail-pointer continuity wrapper: {:?}",
        followup_turn.reminders
    );
}

fn assert_budget_events_and_records(
    frames: &Frames,
    sessions_root: &std::path::Path,
    first_prompt: &str,
    followup: &str,
) {
    let turn_events: Vec<(String, u64, Option<String>)> = frames
        .lock()
        .unwrap()
        .iter()
        .filter(|frame| frame["type"] == "turn")
        .map(|frame| {
            (
                frame["phase"].as_str().unwrap_or_default().to_string(),
                frame["turn_id"].as_u64().expect("turn frame carries turn_id"),
                frame["origin"].as_str().map(str::to_string),
            )
        })
        .collect();
    assert_eq!(
        turn_events.len(),
        6,
        "expected three non-overlapping start/end turn boundaries: {turn_events:?}"
    );
    let phases: Vec<&str> = turn_events.iter().map(|(phase, _, _)| phase.as_str()).collect();
    assert_eq!(
        phases,
        ["start", "end", "start", "end", "start", "end"],
        "turn phases must alternate start/end: {turn_events:?}"
    );
    assert_eq!(turn_events[0].1, turn_events[1].1, "first turn start/end id mismatch: {turn_events:?}");
    assert_eq!(turn_events[2].1, turn_events[3].1, "notice turn start/end id mismatch: {turn_events:?}");
    assert_eq!(turn_events[4].1, turn_events[5].1, "follow-up turn start/end id mismatch: {turn_events:?}");
    assert!(
        turn_events[0].1 < turn_events[2].1 && turn_events[2].1 < turn_events[4].1,
        "turn ids must advance across distinct turns: {turn_events:?}"
    );
    assert_eq!(turn_starts(frames), vec![None, Some("notice".to_string()), None], "turn origins");
    let records = user_records(sessions_root);
    assert_eq!(
        records,
        vec![
            (first_prompt.to_string(), None),
            (NOTICE_POINTER.to_string(), Some("notice".to_string())),
            (followup.to_string(), None),
        ],
        "stored user records must preserve all three turns and their origins"
    );
}

/// The plain front-end takes a notice between turns too (t-75726): the turn
/// runs, its words show once, as the window's line and not as a prompt of
/// the person's, and its record says `notice`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_notice_opens_a_turn_in_the_plain_frontend_as_the_windows() {
    const TOKEN: &str = "plain-notice-token";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("Read the mail.")
        .await
        .expect("start provider");
    let address = layout.root.path().join("plain-notice.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &[
            "--plain",
            "--events-bind",
            "127.0.0.1:0",
            "--permission-mode",
            "danger-full-access",
        ],
        &[("ZO_EVENTS_ADDR_FILE", address_text.as_str()), ("ZO_SERVE_TOKEN", TOKEN)],
    )
    .expect("spawn idle plain frontend");

    let mut client = connect_to_addr_file(&address, TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session = info["id"].as_str().expect("the channel names its session").to_string();
    let queued = client
        .call(
            method::STEER,
            serde_json::json!({"id": session, "kind": "notice", "text": NOTICE_POINTER}),
        )
        .await
        .expect("an idle plain session takes a notice");
    assert_eq!(queued["receipt"], "queued", "{queued}");
    run.wait_for("Read the mail.", TEST_TIMEOUT);
    let capture = run.finish();
    let plain = strip_ansi(&String::from_utf8_lossy(&capture));
    assert_eq!(plain.matches(NOTICE_POINTER).count(), 1, "pty was:\n{plain}");
    assert!(plain.contains(&format!("창 알림 · {NOTICE_POINTER}")), "pty was:\n{plain}");
    let records = user_records(&layout.sessions);
    assert!(
        records
            .iter()
            .any(|(said, origin)| said.contains(NOTICE_POINTER) && origin.as_deref() == Some("notice")),
        "{records:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_interval_loop_wakes_twice_then_stops_from_human_input() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start interval-loop mock service");
    let args = interactive_args();
    let mut run = pty(&layout, &service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/loop every 1s PARITY_SCENARIO:streaming_text poll CI\r")
        .expect("start interval loop");
    // The live answer and its history row can both paint the first response.
    // Stop only after the provider has actually received the second iteration.
    let deadline = Instant::now() + TEST_TIMEOUT;
    while service.captured_requests().await.len() < 2 {
        assert!(Instant::now() < deadline, "the interval did not issue its second request");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    run.wait_for_history_row("Mock streaming says hello", TEST_TIMEOUT);
    run.send(b"/loop stop\r").expect("stop interval loop");
    run.wait_for("loop-1 stopped", TEST_TIMEOUT);
    let _capture = run.finish();

    let requests = service.captured_requests().await;
    assert!(requests.len() >= 2, "interval did not wake twice: {requests:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_goal_false_gate_repairs_once_then_stalls_without_rerunning() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let args = interactive_args();
    let mut run = pty(&layout, &service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(
        b"/goal start PARITY_SCENARIO:bash_stdout_roundtrip repair me --check false --no-plan\r",
    )
    .expect("start goal");
    run.wait_for("workspace unchanged after repair", TEST_TIMEOUT);
    let capture = run.finish();

    assert!(
        String::from_utf8_lossy(&capture).contains("(paused)"),
        "failed repair did not pause the goal"
    );
    let requests = service.captured_requests().await;
    assert!(requests.len() >= 3, "action/gate/repair did not all run: {requests:#?}");
}

/// A goal is judged by its gate command's exit code, never by the Bash tool
/// answering: an obedient model runs the exact gate once — `false` exits 1,
/// and the tool answers that without an error flag — so the controller
/// repairs and stalls instead of completing; `true` completes the same goal
/// with nobody typing after the start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_goal_gate_is_judged_by_the_commands_exit_code() {
    for (check, ends) in [
        ("false", "workspace unchanged after repair"),
        ("true", "(completed)"),
    ] {
        let layout = Layout::new();
        let service = MockAnthropicService::spawn()
            .await
            .expect("start goal gate mock service");
        let args = interactive_args();
        let mut run = pty(&layout, &service.base_url(), &args);
        run.wait_for(READY, TEST_TIMEOUT);
        run.send(
            format!("/goal start PARITY_SCENARIO:goal_gate_exact ship it --check {check} --no-plan\r")
                .as_bytes(),
        )
        .expect("start goal");
        run.wait_for(ends, TEST_TIMEOUT);
        let capture = String::from_utf8_lossy(&run.finish()).to_string();
        let requests = service.captured_requests().await;
        let gate_runs = requests
            .iter()
            .filter(|request| request.raw_body.contains("toolu_goal_gate"))
            .count();
        assert!(gate_runs >= 1, "the model never ran the gate for --check {check}: {requests:#?}");
        if check == "false" {
            assert!(
                !capture.contains("(completed)"),
                "a gate that exited 1 completed the goal"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_goal_resumes_after_provider_retry_after_and_reaches_its_condition() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start rate-limit mock service");
    let args = interactive_args();
    let mut run = pty(&layout, &service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(
        b"/goal start PARITY_SCENARIO:goal_rate_limit_resume deploy --until true --no-plan\r",
    )
    .expect("start goal");
    run.wait_for("(completed)", TEST_TIMEOUT);
    let capture = run.finish();

    assert!(
        String::from_utf8_lossy(&capture).contains("provider reset elapsed"),
        "goal did not resume its action after the provider reset"
    );
    let requests = service.captured_requests().await;
    assert!(
        requests.len() >= 8,
        "rate-limit retries and resumed condition were not all observed: {requests:#?}"
    );
}

/// A goal written with no gate, the way a person first types it: its plan
/// turn calls `TodoWrite` and each action turn writes the same file, so the
/// first action changes the workspace and the ones after it do not.
const BARE_GOAL: &str = "/goal PARITY_SCENARIO:goal_turns go";

/// The head of the line a goal with no gate starts with: the objective as
/// it was read, then how the run ends.
const BARE_GOAL_STARTED: &str = "goal: running · \"PARITY_SCENARIO:goal_turns go\" · no gate:";

/// How many captured requests carry `tag` (a goal turn's prompt marker).
fn requests_carrying(requests: &[CapturedRequest], tag: &str) -> usize {
    requests.iter().filter(|request| request.raw_body.contains(tag)).count()
}

/// The person's report (t-122771, 11-20): `/goal <objective>` only saved the
/// goal — 「목표 쓰면 시작 해야하는데 시작을 안해」. Typed alone, with no
/// gate, it pursues the goal at once: the plan and the actions run with
/// nobody typing after the goal, and the run ends when its turns change
/// nothing — never by saying the goal is achieved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_bare_goal_starts_at_once_and_stops_when_nothing_changes() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let mut run = pty(&layout, &service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{BARE_GOAL}\r").as_bytes()).expect("type the goal");
    let started = run.wait_for(BARE_GOAL_STARTED, TEST_TIMEOUT);
    run.wait_for_after("(paused)", started, TEST_TIMEOUT);
    let capture = strip_ansi(&String::from_utf8_lossy(&run.finish()));
    let requests = service.captured_requests().await;

    assert!(
        requests_carrying(&requests, "[zo:goal-plan]") >= 1
            && requests_carrying(&requests, "[zo:goal-action]") >= 1,
        "the goal's plan and action turns did not run by themselves: {requests:#?}"
    );
    assert_eq!(requests_carrying(&requests, "[zo:goal-gate]"), 0, "a goal with no gate ran a gate");
    assert!(
        layout.cwd.join(mock_anthropic_service::GOAL_TURNS_ACTION_FILE).exists(),
        "the action turn did not act:\n{capture}"
    );
    assert!(
        capture.contains("turns in a row changed nothing") && capture.contains("/goal done"),
        "the run did not end by its turns changing nothing, or did not say what to do next:\n{capture}"
    );
    assert!(!capture.contains("(completed)"), "a goal with no gate said it was achieved:\n{capture}");
}

/// In a session that could write, a goal with no gate runs read-only (the
/// start says so) and does not spin: its refused actions change nothing,
/// so two of them end the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_bare_goal_in_a_writing_session_runs_read_only_and_stalls() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let mut run = pty(&layout, &service.base_url(), &["--permission-mode", "workspace-write"]);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{BARE_GOAL}\r").as_bytes()).expect("type the goal");
    let started = run.wait_for(BARE_GOAL_STARTED, TEST_TIMEOUT);
    run.wait_for_after("(paused)", started, TEST_TIMEOUT);
    let capture = strip_ansi(&String::from_utf8_lossy(&run.finish()));
    let requests = service.captured_requests().await;

    assert!(capture.contains("read-only run"), "the start did not say the run is read-only:\n{capture}");
    assert!(
        !layout.cwd.join(mock_anthropic_service::GOAL_TURNS_ACTION_FILE).exists(),
        "a goal started without --allow-writes wrote in a workspace-write session"
    );
    assert!(
        requests_carrying(&requests, "[zo:goal-action]") >= 1,
        "the action turns did not run: {requests:#?}"
    );
    assert!(
        capture.contains("turns in a row changed nothing"),
        "the read-only run did not stop by the stall rule:\n{capture}"
    );
    assert!(!capture.contains("(completed)"), "a goal with no gate said it was achieved:\n{capture}");
}

/// `/goal start <objective>` with no gate answered "autonomous start needs a
/// --check gate or --until condition" and started nothing. It starts the
/// same run as the bare form, with nobody typing after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_goal_start_without_a_gate_starts_too() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let mut run = pty(&layout, &service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/goal start PARITY_SCENARIO:goal_turns go --max-turns 2\r")
        .expect("type the goal");
    let started = run.wait_for(BARE_GOAL_STARTED, TEST_TIMEOUT);
    run.wait_for_after("assistant-turn limit reached (2/2)", started, TEST_TIMEOUT);
    let capture = strip_ansi(&String::from_utf8_lossy(&run.finish()));
    let requests = service.captured_requests().await;

    assert!(
        requests_carrying(&requests, "[zo:goal-plan]") >= 1
            && requests_carrying(&requests, "[zo:goal-action]") >= 1,
        "the started goal's plan and action did not run by themselves: {requests:#?}"
    );
    assert!(!capture.contains("needs a --check gate"), "the start still asked for a gate:\n{capture}");
}

/// A goal with no gate stops at its limits like any other: two assistant
/// turns, the plan and one action, and the run pauses on the limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_bare_goal_stops_at_its_turn_limit() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let mut run = pty(&layout, &service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{BARE_GOAL} --max-turns 2\r").as_bytes())
        .expect("type the goal");
    let started = run.wait_for(BARE_GOAL_STARTED, TEST_TIMEOUT);
    run.wait_for_after("assistant-turn limit reached (2/2)", started, TEST_TIMEOUT);
    let capture = strip_ansi(&String::from_utf8_lossy(&run.finish()));

    assert!(!capture.contains("(completed)"), "a goal with no gate said it was achieved:\n{capture}");
}

/// The append-only frontend runs the same driver: a piped goal line starts
/// at once, says what it armed and that the run is read-only, and ends by
/// the stall rule before the pipe's end closes zo.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_piped_bare_goal_runs_before_the_pipe_ends() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start plain goal mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
        format!("{BARE_GOAL}\n").as_bytes(),
    )
    .expect("run a piped goal");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    show_permission_lines("workspace-write · piped bare /goal", &stdout);
    let requests = service.captured_requests().await;

    assert!(output.status.success(), "the piped goal exited with {:?}:\n{stdout}", output.status);
    assert!(
        stdout.contains(
            "goal: running · \"PARITY_SCENARIO:goal_turns go\" · no gate: ends after 2 turns with no change, at a limit, or on /goal done · four limits armed (turns "
        ),
        "the start did not say how the run ends and what bounds it:\n{stdout}"
    );
    assert!(
        stdout.contains(" · read-only run (add --allow-writes or switch to Full Access to let it write)"),
        "the start did not say the run is read-only:\n{stdout}"
    );
    assert!(
        requests_carrying(&requests, "[zo:goal-action]") >= 1,
        "the piped goal's actions did not run: {requests:#?}"
    );
    assert!(
        stdout.contains(
            "goal: PARITY_SCENARIO:goal_turns go (paused) · stopped: 2 turns in a row changed nothing · /goal done if the goal is met, /goal resume to keep going"
        ),
        "the piped goal did not end by the stall rule with the next step:\n{stdout}"
    );
    assert!(!stdout.contains("(completed)"), "a goal with no gate said it was achieved:\n{stdout}");
}

/// A run a spent budget stops says why, and the person's own start or
/// resume goes on (t-122771). Before, the session's budget paused a run
/// after a turn and nothing said so, a goal typed afterwards answered
/// "running" and did nothing, and `/goal resume` answered "resumed" and
/// stopped again. One continuation is the limit here, so a run spends the
/// session's budget in two turns: the first goal stops and says why, the
/// second goal's start renews the budget and runs until it stops the same
/// way, and the person's resume renews it again and the goal passes its
/// gate. Each line is typed after the one before has stopped, as a person
/// would: a slash line typed during a turn waits for the turn's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_spent_budget_says_why_and_the_persons_start_or_resume_goes_on() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &interactive_args(),
        &[("ZO_AUTONOMY_MAX_CONTINUATIONS", "1")],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/goal start PARITY_SCENARIO:goal_turns go --check \"touch gate-ran\"\r")
        .expect("type the first goal");
    let first = run.wait_for(
        "goal: PARITY_SCENARIO:goal_turns go (paused) · stopped: session continuation limit reached (1/1)",
        TEST_TIMEOUT,
    );
    run.send(b"/goal start PARITY_SCENARIO:goal_turns again --check \"touch gate-ran\"\r")
        .expect("type the second goal");
    let second = run.wait_for_after(
        "goal: PARITY_SCENARIO:goal_turns again (paused) · stopped: session continuation limit reached (1/1)",
        first,
        TEST_TIMEOUT,
    );
    run.send(b"/goal resume\r").expect("type the resume");
    let resumed = run.wait_for_after("four limits renewed", second, TEST_TIMEOUT);
    run.wait_for_after("goal: PARITY_SCENARIO:goal_turns again (completed)", resumed, TEST_TIMEOUT);
    let capture = strip_ansi(&String::from_utf8_lossy(&run.finish()));

    assert!(
        capture.contains("/goal resume to keep going"),
        "the stop did not say what to do next:\n{capture}"
    );
    assert!(layout.cwd.join("gate-ran").exists(), "the resumed goal's gate never ran:\n{capture}");
}

/// A loop goes on after the session's budget is spent: it says why it stopped,
/// and `/loop resume` renews the budget as `/goal resume` does. The resume
/// answered "resumed" and the next dispatch paused the loop again, for the rest
/// of the session, with no word about it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_loop_the_spent_budget_paused_says_why_and_goes_on_when_resumed() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start loop mock service");
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &interactive_args(),
        &[("ZO_AUTONOMY_MAX_CONTINUATIONS", "1")],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/loop 3 PARITY_SCENARIO:streaming_text echo hi\r")
        .expect("start fixed loop");
    let paused = run.wait_for(
        "loop: paused · session continuation limit reached (1/1) · /loop resume to keep going",
        TEST_TIMEOUT,
    );
    run.send(b"/loop resume\r").expect("type the resume");
    run.wait_for_after("runs 3/50", paused, TEST_TIMEOUT);
    let _ = run.finish();
    assert_mock_http_contract(&service.captured_requests().await, 3);
}

/// A prompt named on the command line is the person's words, never a
/// command: one that starts with `/goal` reaches the model as text and
/// starts no goal — a worker or headless run whose brief opens with it does
/// not arm an unattended run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_named_prompt_that_starts_with_goal_is_sent_as_text() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start named prompt mock service");
    let prompt = "/goal PARITY_SCENARIO:streaming_text ship it";
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", prompt],
        b"",
    )
    .expect("run a named prompt");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let requests = service.captured_requests().await;

    assert!(output.status.success(), "the named prompt exited with {:?}:\n{stdout}", output.status);
    assert!(
        requests_carrying(&requests, prompt) >= 1,
        "the model was not sent the prompt as text: {requests:#?}"
    );
    assert_eq!(requests_carrying(&requests, "[zo:goal-"), 0, "a named prompt started a goal");
    assert!(
        !stdout.contains("goal: running") && !stdout.contains("goal: saved"),
        "a named prompt was read as a /goal command:\n{stdout}"
    );
}

/// The text and error flag of the result the model was sent for
/// `tool_use_id`, from the first request that carries it.
fn tool_result_sent(requests: &[CapturedRequest], tool_use_id: &str) -> Option<(String, bool)> {
    requests.iter().find_map(|request| {
        let body: serde_json::Value = serde_json::from_str(&request.raw_body).ok()?;
        body["messages"].as_array()?.iter().find_map(|message| {
            message["content"].as_array()?.iter().find_map(|block| {
                (block["type"] == "tool_result" && block["tool_use_id"] == tool_use_id).then(|| {
                    let text = match &block["content"] {
                        serde_json::Value::String(text) => text.clone(),
                        serde_json::Value::Array(parts) => parts
                            .iter()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                        _ => String::new(),
                    };
                    (text, block["is_error"].as_bool().unwrap_or(false))
                })
            })
        })
    })
}

/// Print the lines of a plain run a person reads about an unattended run's
/// permission — the start, a skipped call, a stop — so a passing run's log
/// shows the words too (`--nocapture`), beside a failing one's assertion.
fn show_permission_lines(label: &str, stdout: &str) {
    for line in stdout.lines().filter(|line| {
        ["read-only", "skipped '", "autonomous turn stopped", "loop: loop-", "goal: "]
            .iter()
            .any(|marker| line.contains(marker))
    }) {
        eprintln!("{label} | {}", line.trim());
    }
}

/// The goal the `goal_turns` model runs: its plan turn calls `TodoWrite`, its
/// action turn writes a file, and its gate is a command no read-only mode
/// lets run.
const GOAL_TURNS_START: &str =
    "/goal start PARITY_SCENARIO:goal_turns ship it --check \"touch gate-ran\"";

/// The person's report (t-117004, 11-19): in a session the screen calls Full
/// Access, a `/goal` started without `--allow-writes` ran every turn
/// read-only — the plan's `TodoWrite`, the action's write and the gate's
/// command were all refused — and the model asked the person to change a
/// permission they had already given. Every unattended turn keeps Full
/// Access. The other mode the screen gives that name, `allow`, cannot be
/// named on the command line (only a trust-store entry carries it), so the
/// unit test `full_access_is_kept_by_every_unattended_turn` holds it to the
/// same rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_full_access_goal_without_allow_writes_plans_writes_and_runs_its_gate() {
    let mode = "danger-full-access";
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let mut run = pty(&layout, &service.base_url(), &["--permission-mode", mode]);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{GOAL_TURNS_START}\r").as_bytes())
        .expect("start goal");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let text = String::from_utf8_lossy(bytes);
        text.contains("(completed)") || text.contains("(paused)")
    });
    let capture = String::from_utf8_lossy(&run.finish()).to_string();
    let requests = service.captured_requests().await;

    assert_eq!(
        tool_result_sent(&requests, "toolu_goal_plan").map(|(_, is_error)| is_error),
        Some(false),
        "{mode}: the plan turn's TodoWrite was refused: {:?}\n{capture}",
        tool_result_sent(&requests, "toolu_goal_plan"),
    );
    assert!(
        layout.cwd.join(mock_anthropic_service::GOAL_TURNS_ACTION_FILE).exists(),
        "{mode}: the action turn's write was refused: {:?}\n{capture}",
        tool_result_sent(&requests, "toolu_goal_write"),
    );
    assert!(
        layout.cwd.join("gate-ran").exists(),
        "{mode}: the gate command was refused: {:?}\n{capture}",
        tool_result_sent(&requests, "toolu_goal_gate"),
    );
    assert!(capture.contains("(completed)"), "{mode}: the goal did not complete:\n{capture}");
    assert!(!capture.contains("skipped '"), "{mode}: a Full Access goal had a call skipped:\n{capture}");
    assert!(
        !capture.contains("read-only run"),
        "{mode}: a Full Access start was told it runs read-only:\n{capture}"
    );
}

/// The same report for `/loop`: a Full Access session's loop started without
/// `--allow-writes` writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_full_access_loop_without_allow_writes_writes() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start loop mock service");
    let mut run = pty(&layout, &service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/loop 1 PARITY_SCENARIO:write_file_allowed make the file\r")
        .expect("start loop");
    run.wait_for("runs 1/", TEST_TIMEOUT);
    let capture = String::from_utf8_lossy(&run.finish()).to_string();
    let requests = service.captured_requests().await;

    assert!(
        layout.cwd.join("generated/output.txt").exists(),
        "the loop's write was refused: {:?}\n{capture}",
        tool_result_sent(&requests, "toolu_write_allowed"),
    );
    assert!(!capture.contains("skipped '"), "a Full Access loop had a call skipped:\n{capture}");
}

/// The append-only frontend runs the same driver: a piped `/goal` and a
/// headless `--loop-every` loop in a Full Access session keep it too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_full_access_goal_and_headless_loop_keep_full_access() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start plain goal mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"],
        format!("{GOAL_TURNS_START}\n").as_bytes(),
    )
    .expect("run a piped goal");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    show_permission_lines("full access · piped /goal", &stdout);
    let requests = service.captured_requests().await;
    assert_eq!(
        tool_result_sent(&requests, "toolu_goal_plan").map(|(_, is_error)| is_error),
        Some(false),
        "the plan turn's TodoWrite was refused: {:?}\n{stdout}",
        tool_result_sent(&requests, "toolu_goal_plan"),
    );
    assert!(
        layout.cwd.join(mock_anthropic_service::GOAL_TURNS_ACTION_FILE).exists(),
        "the action turn's write was refused:\n{stdout}"
    );
    assert!(layout.cwd.join("gate-ran").exists(), "the gate command was refused:\n{stdout}");
    assert!(stdout.contains("(completed)"), "the piped goal did not complete:\n{stdout}");

    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start headless loop mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &[
            "--plain",
            "--loop-every",
            "1s",
            "--loop-max",
            "1",
            "--permission-mode",
            "danger-full-access",
        ],
        b"PARITY_SCENARIO:write_file_allowed make the file\n",
    )
    .expect("run a headless loop");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(output.status.success(), "headless loop exited with {:?}:\n{stdout}", output.status);
    assert!(
        layout.cwd.join("generated/output.txt").exists(),
        "the headless loop's write was refused:\n{stdout}"
    );
    assert!(!stdout.contains("skipped '"), "a Full Access headless loop had a call skipped:\n{stdout}");
}

/// A session that is not Full Access still holds a loop started without
/// `--allow-writes` read-only (t-117004) — and now says so truthfully: the
/// start says the run is read-only and names the flag, the skipped call's
/// line names the run and the flag, and the model is told the same instead
/// of being sent to ask for `/permissions`, which would not lift the hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_workspace_write_loop_without_allow_writes_names_the_flag_not_permissions() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start loop mock service");
    let mut run = pty(&layout, &service.base_url(), &["--permission-mode", "workspace-write"]);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/loop 1 PARITY_SCENARIO:write_file_denied try the file\r")
        .expect("start loop");
    run.wait_for("runs 1/", TEST_TIMEOUT);
    let capture = String::from_utf8_lossy(&run.finish()).to_string();
    let requests = service.captured_requests().await;
    let (sent, is_error) =
        tool_result_sent(&requests, "toolu_write_denied").expect("the refused write's result");

    assert!(
        !layout.cwd.join("generated/denied.txt").exists(),
        "a loop without --allow-writes wrote in a workspace-write session"
    );
    assert!(is_error, "the refused write was sent as a success: {sent}");
    assert!(
        sent.contains("--allow-writes") && !sent.contains("/permissions"),
        "the model was not told the run's flag: {sent}"
    );
    assert!(
        capture.contains("read-only run (add --allow-writes to let it write)"),
        "the start did not say the run is read-only:\n{capture}"
    );
    assert!(
        capture.contains("run skipped 'Write' (needs workspace-write)")
            && capture.contains("restart it with --allow-writes"),
        "the skipped write's line did not name the run and the flag:\n{capture}"
    );
    assert!(
        !capture.contains("(needs workspace-write) · /permissions"),
        "the skipped write's line still sends the person to /permissions:\n{capture}"
    );
}

/// The plain frontend's words for the same hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_workspace_write_loop_without_allow_writes_names_the_flag() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start plain loop mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
        b"/loop 1 PARITY_SCENARIO:write_file_denied try the file\n",
    )
    .expect("run a piped loop");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    show_permission_lines("workspace-write · piped /loop", &stdout);
    let requests = service.captured_requests().await;
    let (sent, _) =
        tool_result_sent(&requests, "toolu_write_denied").expect("the refused write's result");
    eprintln!("workspace-write · piped /loop | the model was sent: {sent}");

    assert!(
        sent.contains("--allow-writes") && !sent.contains("/permissions"),
        "the model was not told the run's flag: {sent}"
    );
    assert!(
        stdout.contains("read-only run (add --allow-writes to let it write)"),
        "the start did not say the run is read-only:\n{stdout}"
    );
    assert!(
        stdout.contains("restart it with --allow-writes")
            && !stdout.contains("(needs workspace-write) · /permissions"),
        "the skipped write's line did not name the flag:\n{stdout}"
    );
}

/// The headless loop has the opt-in a held run's refusal names (t-117004):
/// in a workspace-write session `--loop-every … --allow-writes` writes, and
/// without the flag the loop is held read-only and told to restart with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_headless_loop_takes_allow_writes_the_refusal_names() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start headless loop mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &[
            "--plain",
            "--loop-every",
            "1s",
            "--loop-max",
            "1",
            "--permission-mode",
            "workspace-write",
            "--allow-writes",
        ],
        b"PARITY_SCENARIO:write_file_allowed make the file\n",
    )
    .expect("run a headless loop with --allow-writes");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    show_permission_lines("workspace-write · headless --allow-writes", &stdout);
    assert!(
        layout.cwd.join("generated/output.txt").exists(),
        "a headless loop with --allow-writes could not write: {:?}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(output.status.success(), "headless loop exited with {:?}:\n{stdout}", output.status);

    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start headless loop mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &[
            "--plain",
            "--loop-every",
            "1s",
            "--loop-max",
            "1",
            "--permission-mode",
            "workspace-write",
        ],
        b"PARITY_SCENARIO:write_file_denied try the file\n",
    )
    .expect("run a headless loop without the flag");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    show_permission_lines("workspace-write · headless without the flag", &stdout);
    assert!(
        !layout.cwd.join("generated/denied.txt").exists(),
        "a headless loop without --allow-writes wrote in a workspace-write session"
    );
    assert!(
        stdout.contains("restart it with --allow-writes"),
        "the held headless loop was not told the flag it can restart with:\n{stdout}"
    );
}

/// With `--allow-writes` in a session that is not Full Access, the goal's
/// plan turn still only plans but keeps its own `TodoWrite`, and a gate
/// command is judged by the session's own rules: one needing approval stops
/// the run for a person, in words that say so (t-117004).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_allow_writes_goal_plans_and_stops_its_gate_for_a_person() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start goal mock service");
    let mut run = pty(&layout, &service.base_url(), &["--permission-mode", "workspace-write"]);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{GOAL_TURNS_START} --allow-writes\r").as_bytes())
        .expect("start goal");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let text = String::from_utf8_lossy(bytes);
        text.contains("(completed)") || text.contains("(paused)")
    });
    let capture = String::from_utf8_lossy(&run.finish()).to_string();
    let requests = service.captured_requests().await;

    assert_eq!(
        tool_result_sent(&requests, "toolu_goal_plan").map(|(_, is_error)| is_error),
        Some(false),
        "the plan turn's TodoWrite was refused: {:?}\n{capture}",
        tool_result_sent(&requests, "toolu_goal_plan"),
    );
    assert!(
        layout.cwd.join(mock_anthropic_service::GOAL_TURNS_ACTION_FILE).exists(),
        "the action turn's write was refused under --allow-writes:\n{capture}"
    );
    assert!(
        capture.contains("autonomous turn stopped: approval requires a person"),
        "the gate command needing approval did not stop the run for a person:\n{capture}"
    );
    assert!(!layout.cwd.join("gate-ran").exists(), "the gate ran without anyone's approval");
    assert!(
        !capture.contains("read-only run"),
        "a start with --allow-writes was told it runs read-only:\n{capture}"
    );
}

/// A teammate pane is one turn under somebody else's brief, and then a file.
///
/// The parent's whole protocol is these two documents: it writes `brief.json`
/// into a directory and waits for `result.json` to appear beside it. So this
/// asks the only questions that matter from the outside — the prompt in the
/// brief really became this run's first turn, the answer really came back in
/// the file, and the process really left. A child that answered on screen and
/// wrote nothing would leave its parent waiting out an hour-long budget for
/// work that was already done.
/// The first segment of the idle teammate's line, from the strings table it
/// is drawn from — the words, not a copy of them — short enough to land whole
/// on a sixty-column pane.
fn teammate_idle_line_head() -> &'static str {
    zo_ide::tui::strings::TEAMMATE_IDLE
        .split(" · ")
        .next()
        .expect("the idle line has a first segment")
}

/// A teammate's brief that reads as broad — it even asks for parallel lanes —
/// is NOT pre-analysed by the host: the child's turn is already a delegation.
/// Before this the child fanned its own brief out to a decomposition helper
/// (a second provider request, and in the window a second pane teammate whose
/// brief read as broad, and so on — thirty-five panes in ninety seconds,
/// 2026-09-07). Exactly one provider request, and the answer written back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_never_pre_analyses_its_own_brief() {
    use runtime::subagent_panes::{Brief, Exit, PROTOCOL_VERSION};

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("one lane, one answer\n")
        .await
        .expect("start teammate script");
    let directory = layout.root.path().join("agent-broad-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    Brief {
        version: PROTOCOL_VERSION,
        agent_id: "agent-broad-1".to_string(),
        prompt: "Audit ui/, crates/ and zo-ide/ in parallel: split the review into separate lanes \
                 per directory, run them as a fan-out, and report every finding."
            .to_string(),
        description: "broad review".to_string(),
        subagent_type: Some("general-purpose".to_string()),
        name: Some("broad".to_string()),
        permission_mode: Some("read-only".to_string()),
        parent_session: Some("session-parent-e2e".to_string()),
        tool_call_id: Some("toolu_broad".to_string()),
        ..Brief::default()
    }
    .write(&directory)
    .expect("write brief");

    let brief_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &brief_arg]);
    run.wait_for("session-parent-e2e", TEST_TIMEOUT);
    let result = wait_for_teammate_result(&directory, Duration::from_secs(20));
    assert_eq!(result.exit, Exit::Ok, "{result:?}");
    assert!(result.final_message.contains("one answer"), "{result:?}");
    // The whole life of this child cost the provider ONE request: no
    // decomposition helper, no fan-out members, before or after the answer.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let requests = service.request_bodies().await;
    assert_eq!(
        requests.len(),
        1,
        "a teammate pre-analysed its own brief: {} provider request(s)",
        requests.len()
    );
    let (mut client, _) = connect_to_teammate(&directory).await;
    let _ = client
        .call(runtime::subagent_panes::channel_method::TEAMMATE_CLOSE, serde_json::json!({}))
        .await;
    let _ = run.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_pane_runs_its_brief_once_and_writes_the_answer_back() {
    use runtime::subagent_panes::{Brief, Exit, PROTOCOL_VERSION};

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("the map has three edges\n")
        .await
        .expect("start teammate script");

    let directory = layout.root.path().join("agent-e2e-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    Brief {
        version: PROTOCOL_VERSION,
        agent_id: "agent-e2e-1".to_string(),
        prompt: "Count the edges of the map.".to_string(),
        description: "recon".to_string(),
        subagent_type: Some("Explore".to_string()),
        name: Some("recon-graph".to_string()),
        model: None,
        effort: None,
        permission_mode: Some("read-only".to_string()),
        cwd: None,
        parent_session: Some("session-parent-e2e".to_string()),
        tool_call_id: Some("toolu_e2e".to_string()),
        wave_index: 0,
        ..Brief::default()
    }
    .write(&directory)
    .expect("write brief");

    let brief_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &brief_arg]);

    // Who sent this, before anything else on screen.
    run.wait_for("session-parent-e2e", TEST_TIMEOUT);
    // The brief's prompt is this run's first turn — nobody typed it.
    run.wait_for_history_row("Count the edges of the map.", TEST_TIMEOUT);
    run.wait_for_history_row("three edges", TEST_TIMEOUT);
    // Since t-2513 the pane STAYS after the answer, waiting for its parent;
    // a v1 brief names no parent channel, so the parent's word is the only
    // thing that ends it here. Closed over the channel, it says it handed
    // the answer up before the process leaves.
    let result = wait_for_teammate_result(&directory, Duration::from_secs(20));
    run.wait_for(teammate_idle_line_head(), TEST_TIMEOUT);
    let (mut client, _) = connect_to_teammate(&directory).await;
    let closed = client
        .call(
            runtime::subagent_panes::channel_method::TEAMMATE_CLOSE,
            serde_json::json!({}),
        )
        .await
        .expect("teammate.close");
    assert_eq!(closed["closing"], true);
    run.wait_for("부모에게 돌려줌", TEST_TIMEOUT);
    let closing = wait_for_closing(&directory, Duration::from_secs(10));
    assert_eq!(closing.reason, Some(runtime::subagent_panes::CloseReason::ClosedByParent));
    assert_eq!(result.agent_id, "agent-e2e-1");
    assert_eq!(result.exit, Exit::Ok);
    assert!(
        result.final_message.contains("three edges"),
        "the answer did not reach the parent: {result:?}"
    );
    assert!(result.error.is_none(), "{result:?}");
    assert!(
        result
            .transcript
            .as_deref()
            .is_some_and(std::path::Path::exists),
        "the result points at no transcript: {result:?}"
    );

    // One turn, and out — never a second request, and never a prompt waiting
    // for a person who is not there.
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 1, "a teammate ran more than one turn");
    // A teammate never starts teammates: the spawn family is off in the very
    // harness the model is shown.
    for spawn in ["\"Agent\"", "\"SpawnMultiAgent\"", "\"Workflow\"", "\"Task\""] {
        assert!(
            !requests[0].contains(spawn),
            "a teammate was offered {spawn} and could cut a pane out of a pane"
        );
    }
    let _ = run.finish();
}

/// A pane that is cut after its parent gave up waiting for it starts no work
/// (t-19898). The parent left a note in the child's directory, and the child
/// looks for it before it reads its brief: no model request, no result file
/// for a parent that is not waiting, the strings table's line on the pane, and
/// a clean exit — the pane is not a failure of the child's. The note comes
/// after the brief, because a brief written takes the note away again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_cut_after_its_parent_gave_up_leaves_without_working() {
    use runtime::subagent_panes::{Brief, PROTOCOL_VERSION, SPLIT_GIVEN_UP_FILE};

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("nobody asked for this answer\n")
        .await
        .expect("start teammate script");
    let directory = layout.root.path().join("agent-late-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    Brief {
        version: PROTOCOL_VERSION,
        agent_id: "agent-late-1".to_string(),
        prompt: "Count the edges of the map.".to_string(),
        description: "recon".to_string(),
        subagent_type: Some("Explore".to_string()),
        name: Some("late".to_string()),
        permission_mode: Some("read-only".to_string()),
        parent_session: Some("session-parent-e2e".to_string()),
        tool_call_id: Some("toolu_late".to_string()),
        ..Brief::default()
    }
    .write(&directory)
    .expect("write brief");
    fs::write(directory.join(SPLIT_GIVEN_UP_FILE), "").expect("write the note");

    let dir_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    // It leaves by itself, and only then are its bytes read: a line written
    // just before the exit is in the capture once the reader has ended.
    let code = run.exit_code(Duration::from_secs(5));
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);
    assert_eq!(code, Some(0), "a teammate whose split was given up did not leave by itself; output:\n{shown}");
    assert!(
        shown.contains(zo_ide::tui::strings::TEAMMATE_SPLIT_GIVEN_UP),
        "the pane does not say why it left; output:\n{shown}"
    );
    assert!(
        runtime::subagent_panes::TeammateResult::read(&directory).is_none(),
        "a withdrawn teammate wrote a result for a parent that is not waiting"
    );
    assert!(
        service.request_bodies().await.is_empty(),
        "a withdrawn teammate asked a model for something"
    );
}

/// The note is looked for once more right before the first model request
/// (t-19898): a child that read its brief a moment before its parent gave up
/// is the one the first look cannot catch. Its `SessionStart` hook runs between
/// the two looks, in the child's own boot, and writes the note — the parent
/// giving up at exactly that moment, which no test can time any other way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_whose_parent_gives_up_while_it_boots_leaves_before_its_first_request() {
    use runtime::subagent_panes::{Brief, PROTOCOL_VERSION, SPLIT_GIVEN_UP_FILE};

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("nobody asked for this answer\n")
        .await
        .expect("start teammate script");
    let directory = layout.root.path().join("agent-late-2");
    fs::create_dir_all(&directory).expect("teammate directory");
    Brief {
        version: PROTOCOL_VERSION,
        agent_id: "agent-late-2".to_string(),
        prompt: "Count the edges of the map.".to_string(),
        description: "recon".to_string(),
        subagent_type: Some("Explore".to_string()),
        name: Some("late".to_string()),
        permission_mode: Some("read-only".to_string()),
        parent_session: Some("session-parent-e2e".to_string()),
        tool_call_id: Some("toolu_late".to_string()),
        ..Brief::default()
    }
    .write(&directory)
    .expect("write brief");
    // There is no note yet: the first look finds nothing, and the child boots.
    assert!(!runtime::subagent_panes::split_given_up(&directory));
    let hooks = layout.root.path().join("hooks");
    fs::create_dir_all(&hooks).expect("hook directory");
    let hook = hooks.join("give-up.sh");
    fs::write(
        &hook,
        format!("#!/bin/sh\n: > '{}'\n", directory.join(SPLIT_GIVEN_UP_FILE).display()),
    )
    .expect("write the hook");
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod the hook");
    }
    layout.with_hooks(&serde_json::json!({ "SessionStart": [hook.to_string_lossy()] }));

    let dir_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let code = run.exit_code(Duration::from_secs(10));
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);
    assert!(
        runtime::subagent_panes::split_given_up(&directory),
        "the hook did not run, so this test says nothing; output:\n{shown}"
    );
    assert_eq!(code, Some(0), "a teammate whose parent gave up while it booted did not leave; output:\n{shown}");
    assert!(
        shown.contains(zo_ide::tui::strings::TEAMMATE_SPLIT_GIVEN_UP),
        "the pane does not say why it left; output:\n{shown}"
    );
    assert!(
        runtime::subagent_panes::TeammateResult::read(&directory).is_none(),
        "a withdrawn teammate wrote a result for a parent that is not waiting"
    );
    assert!(
        service.request_bodies().await.is_empty(),
        "a withdrawn teammate asked a model for something"
    );
}

/// Wait for a teammate's `result.json` the way its parent does.
fn wait_for_teammate_result(
    directory: &std::path::Path,
    timeout: Duration,
) -> runtime::subagent_panes::TeammateResult {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(result) = runtime::subagent_panes::TeammateResult::read(directory) {
            return result;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the teammate wrote no result in {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A fresh pane can receive window-owned control noise in the first rendered
/// frame. Those bytes must not turn an empty composer into a user-authored
/// exit; ten seconds later the same pane is alive and accepts ordinary text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fresh_pane_ignores_quit_noise_then_accepts_composer_input() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused")
        .await
        .expect("start unused provider");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);

    run.send(&[0x03, 0x03, 0x04])
        .expect("send launch-road quit noise");
    std::thread::sleep(Duration::from_secs(10));
    assert!(run.rss_kib().is_some(), "fresh zo exited during the ten-second survival window");

    run.send(b"launch-road composer live")
        .expect("type after the survival window");
    run.wait_for_screen("launch-road composer live", 40, TEST_TIMEOUT);
    let _ = run.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_tool_turn_runs_bash_and_read_and_commits_one_activity_row() {
    let layout = Layout::new();
    layout.fixture("fixture content for the deterministic read\n");
    let service = ScriptedAnthropicService::bash_read(
        "### Tool answer\n\n- bash command completed\n- fixture read\n",
    )
    .await
    .expect("start bash/read script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run Bash once and Read fixture.txt once, then summarize\r")
        .expect("send tool prompt");
    run.wait_for_screen("2 tool calls · 1 command, 1 read", 40, TEST_TIMEOUT);
    run.wait_for_history_row("fixture read", TEST_TIMEOUT);
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let capture = run.finish();

    assert_history_golden(&capture, "tool-turn", "tool turn", &layout);
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "one request for tools and one final turn");
    assert!(
        requests[1].contains("tool_result"),
        "second request must carry both tool results"
    );
    assert!(requests[1].contains("fixture.txt"));
}

/// A `ZeroCode` pane is a transport location, not a second TUI theme. The same
/// deterministic tool turn must commit exactly the same styled history bytes
/// as a bare terminal unless the separate fold-marker experiment is enabled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_pane_key_preserves_bare_terminal_history_bytes() {
    async fn capture(in_pane: bool) -> (Layout, Vec<u8>) {
        let layout = Layout::new();
        layout.fixture("fixture content for the deterministic read\n");
        let service = ScriptedAnthropicService::bash_read(
            "### Tool answer\n\n- bash command completed\n- fixture read\n",
        )
        .await
        .expect("start bash/read script");
        let args = interactive_args();
        let mut run = if in_pane {
            PtyRun::spawn_with_env(
                &layout.cwd,
                &layout.home,
                &layout.sessions,
                &layout.state,
                service.base_url(),
                &args,
                &[("ZEROCODE_PANE_KEY", "e2e-pane")],
            )
        } else {
            PtyRun::spawn(
                &layout.cwd,
                &layout.home,
                &layout.sessions,
                &layout.state,
                service.base_url(),
                &args,
            )
        }
        .expect("spawn zo in PTY");
        run.wait_for(READY, TEST_TIMEOUT);
        run.send(b"Run Bash once and Read fixture.txt once, then summarize\r")
            .expect("send tool prompt");
        // The composer placeholder can repaint while the final answer is still
        // draining. Compare only after the last expected history row commits.
        run.wait_for_history_row("fixture read", TEST_TIMEOUT);
        wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
        let capture = run.snapshot_output();
        let _ = run.finish();
        (layout, capture)
    }

    let (bare_layout, bare) = capture(false).await;
    let (pane_layout, pane) = capture(true).await;
    let masked = |capture: &[u8], layout: &Layout| {
        history_rows_raw(capture)
            .iter()
            .map(|row| mask_history_row(row, layout, Seconds::Dropped))
            .collect::<Vec<_>>()
    };
    assert_eq!(masked(&pane, &pane_layout), masked(&bare, &bare_layout));
}

/// The footer shortens a workspace below HOME to `~/…`, but the resume
/// filter must keep using the real filesystem path. Otherwise the default
/// `[Cwd]` view hides the session that was just written in that directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_resume_picker_finds_a_session_below_home() {
    let mut layout = Layout::new();
    // macOS spells the tempfile root through `/var` while `current_dir()`
    // canonicalizes it to `/private/var`. Use one spelling so this scenario
    // exercises HOME shortening rather than that separate symlink case.
    layout.home = layout.home.canonicalize().expect("canonical test home");
    layout.cwd = layout.home.join("workspace");
    fs::create_dir_all(&layout.cwd).expect("home-nested workspace");
    let first_service = ScriptedAnthropicService::text("### Saved\n\n- ready to resume\n")
        .await
        .expect("start first script");
    let args = interactive_args();
    let mut first = pty(&layout, first_service.base_url(), &args);
    first.wait_for(READY, TEST_TIMEOUT);
    first
        .send(b"remember the home nested resume fixture\r")
        .expect("send first prompt");
    first.wait_for("ready to resume", TEST_TIMEOUT);
    let _ = first.finish();

    let second_service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start second script");
    let mut second = pty(&layout, second_service.base_url(), &args);
    second.wait_for(READY, TEST_TIMEOUT);
    second.send(b"/resume\r").expect("open resume picker");
    second.wait_for("Resume a previous session", TEST_TIMEOUT);
    second.wait_for_screen("remember the home nested resume fixture", 40, TEST_TIMEOUT);
    let capture = second.snapshot_output();
    let _ = second.finish();
    let mut terminal = Screen::new(40);
    terminal.feed(&capture);
    let screen = terminal.visible().join("\n");

    assert!(
        screen.contains("remember the home nested resume fixture"),
        "the Cwd filter hid the session below HOME:\n{screen}"
    );
    assert!(!screen.contains("No sessions yet"), "{screen}");
}

/// A disk search wakes the idle picker through its completion channel. The
/// result is older than its first page. No extra key or idle-maintenance tick
/// is supplied after the query; a superseded query must not replace it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_resume_picker_search_completion_wakes_without_another_key() {
    let layout = Layout::new();
    let directory = layout.sessions.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let cwd = layout.cwd.canonicalize().unwrap();
    for index in 0..180_u64 {
        let mut session = core_types::Session::new();
        session.session_id = format!("filler-{index}");
        session.push_user_text(format!("filler conversation {index}")).unwrap();
        let path = directory.join(format!("{}.jsonl", session.session_id));
        session.save_to_path(&path).unwrap();
        fs::write(path.with_extension("cwd"), serde_json::json!({"cwd":cwd}).to_string()).unwrap();
        fs::File::open(path).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(100 + index)).unwrap();
    }
    let mut session = core_types::Session::new();
    session.session_id = "wakeup-match".into();
    session.push_user_text("SESSION_SEARCH_WAKEUP_MATCH").unwrap();
    let path = directory.join("wakeup-match.jsonl");
    session.save_to_path(&path).unwrap();
    fs::write(path.with_extension("cwd"), serde_json::json!({"cwd":cwd}).to_string()).unwrap();
    fs::File::open(path).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1)).unwrap();
    let service = ScriptedAnthropicService::text("unused").await.unwrap();
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/resume\r").unwrap();
    run.wait_for("Resume a previous session", TEST_TIMEOUT);
    run.send(b"discard").unwrap();
    run.send(b"\x7f\x7f\x7f\x7f\x7f\x7f\x7fwakeup-match").unwrap();
    run.wait_for_screen("SESSION_SEARCH_WAKEUP_MATCH", 40, TEST_TIMEOUT);
    let _ = run.finish();
    assert!(service.request_bodies().await.is_empty(), "session search must not ask a model");
}

/// Codex `/new [name]` starts a named resumable chat without touching the
/// terminal, while `/clear [name]` takes the same fresh-session path after one
/// atomic visible-screen + scrollback purge.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_new_and_clear_start_named_resumable_chats() {
    const CLEAR_TERMINAL: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[H";

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);

    let new_at = run.output_len();
    run.send(b"/new planning pass\r").expect("start new chat");
    run.wait_for_after(zo_ide::tui::strings::START_HEADING, new_at, TEST_TIMEOUT);

    let clear_at = run.output_len();
    run.send(b"/clear clean slate\r")
        .expect("clear and start new chat");
    run.wait_for_after(zo_ide::tui::strings::START_HEADING, clear_at, TEST_TIMEOUT);
    let capture = run.finish();

    assert!(
        !capture[new_at..clear_at]
            .windows(CLEAR_TERMINAL.len())
            .any(|window| window == CLEAR_TERMINAL),
        "/new must preserve the terminal"
    );
    assert!(
        capture[clear_at..]
            .windows(CLEAR_TERMINAL.len())
            .any(|window| window == CLEAR_TERMINAL),
        "/clear did not emit Codex's terminal purge sequence"
    );

    let session_dir = layout.sessions.join("sessions");
    let sessions: Vec<runtime::Session> = fs::read_dir(&session_dir)
        .expect("read managed sessions")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| runtime::session_control::is_managed_session_file(path))
        .filter_map(|path| runtime::Session::load_from_path(path).ok())
        .collect();
    assert_eq!(sessions.len(), 3, "startup, /new, and /clear need distinct chats");

    let ids: std::collections::BTreeSet<&str> = sessions
        .iter()
        .map(|session| session.session_id.as_str())
        .collect();
    assert_eq!(ids.len(), 3, "fresh chats must have distinct ids");
    let names: std::collections::BTreeSet<&str> = sessions
        .iter()
        .filter_map(|session| session.name.as_deref())
        .collect();
    assert_eq!(
        names,
        std::collections::BTreeSet::from(["clean slate", "planning pass"])
    );
}

/// Both commands replace the active chat, so Codex rejects them until the
/// current turn finishes rather than steering the command into the model.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_new_and_clear_are_disabled_during_an_active_turn() {
    const CLEAR_TERMINAL: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[H";

    let layout = Layout::new();
    let service = ScriptedAnthropicService::slow_tool("ACTIVE_TURN_DONE\n")
        .await
        .expect("start slow-tool script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the slow command\r").expect("send prompt");
    run.wait_for("sleep 3", TEST_TIMEOUT);
    let session_dir = layout.sessions.join("sessions");
    let managed_sessions = || {
        fs::read_dir(&session_dir)
            .expect("read managed sessions")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| runtime::session_control::is_managed_session_file(path))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let sessions_before_commands = managed_sessions();
    let commands_at = run.output_len();
    run.send(b"/new must not exist\r")
        .expect("submit blocked new command");
    run.wait_for(
        "'/new' is disabled while a task is in progress.",
        TEST_TIMEOUT,
    );
    run.send(b"/clear must not exist\r")
        .expect("submit blocked clear command");
    run.wait_for(
        "'/clear' is disabled while a task is in progress.",
        TEST_TIMEOUT,
    );
    run.wait_for("ACTIVE_TURN_DONE", TEST_TIMEOUT);
    let sessions_after_commands = managed_sessions();
    let capture = run.finish();

    assert!(
        !capture[commands_at..]
            .windows(CLEAR_TERMINAL.len())
            .any(|window| window == CLEAR_TERMINAL),
        "blocked /clear must not touch the terminal"
    );
    assert_eq!(
        sessions_after_commands,
        sessions_before_commands,
        "blocked commands must not create chats"
    );
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "tool request plus its final response");
    assert!(!requests.iter().any(|request| request.contains("must not exist")));
}

// ---------------------------------------------------------------------------
// r28 — a hook's `additionalContext` is prompt material, not a screen cell.
//
// Observed in an IDE zo worker pane: two lines of ZeroCode's orchestration
// contract sat between cells, verbatim. That paragraph is what a hook hands
// the MODEL through `hookSpecificOutput.additionalContext`; codex has no
// hooks, and Claude Code never prints one either (a block or a failure is all
// a person sees). The unit pins in `runtime/src/hooks.rs` fix the parse; these
// pin the whole road — a real settings.json hook, a real turn, and the two
// halves of the claim measured at once: NOT on the screen, and still in the
// request body.
// ---------------------------------------------------------------------------

/// What a `UserPromptSubmit` hook contributes. Distinctive on purpose: the
/// assertions are substring scans over an entire capture.
const PROMPT_HOOK_CONTEXT: &str = "PROMPT_HOOK_CONTEXT_BELONGS_TO_THE_MODEL_ONLY";
/// What a `PreToolUse` hook contributes on the same turn.
const TOOL_HOOK_CONTEXT: &str = "TOOL_HOOK_CONTEXT_BELONGS_TO_THE_MODEL_ONLY";
/// What a *blocking* `PreToolUse` hook contributes — the shape the leak was
/// loudest in, because there the refusal a person reads is built from the very
/// vector the context used to share.
const BLOCKING_HOOK_CONTEXT: &str = "BLOCKING_HOOK_CONTEXT_BELONGS_TO_THE_MODEL_ONLY";

/// One JSON object carrying only `additionalContext`, as a hook prints it.
fn context_only_hook_output(event: &str, context: &str) -> String {
    serde_json::json!({
        "hookSpecificOutput": {"hookEventName": event, "additionalContext": context}
    })
    .to_string()
}

/// Every history row of a capture as one lossy string, for a substring scan.
///
/// Committed rows rather than the raw capture: the viewport is redrawn
/// constantly and a match inside a half-painted frame says nothing about what
/// stayed on the screen. This is the same window `assert_history_golden`
/// compares, so a leak either shows in both or in neither.
fn history_text(capture: &[u8]) -> String {
    history_rows_raw(capture)
        .iter()
        .map(|row| String::from_utf8_lossy(row).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_no_hook_material_on_screen(capture: &[u8], scenario: &str, contexts: &[&str]) {
    let rows = history_text(capture);
    for context in contexts {
        assert!(
            !rows.contains(context),
            "{scenario}: a hook's prompt material reached the screen — {context} is in:\n{rows}"
        );
    }
    // The wrappers too: seeing `Hook feedback:` or a bare `hookSpecificOutput`
    // means the context leaked wearing a different coat (the raw-JSON echo
    // fallback is exactly that second coat).
    for wrapper in ["Hook feedback", "Hook context", "hookSpecificOutput"] {
        assert!(
            !rows.contains(wrapper),
            "{scenario}: {wrapper} was rendered — hook material must not be a cell:\n{rows}"
        );
    }
}

/// A hook's context reaches the model and nothing else.
///
/// Both events at once on one ordinary tool turn, compared byte for byte with
/// the golden of that same turn without hooks. Measured: restoring the
/// `parsed.messages.push(additional_context)` line this replaced leaves THIS
/// screen unchanged — the TUI shows a tool cell's first output line and folds
/// the rest, so a non-blocking hook's paragraph sat one line under the visible
/// edge. The two shapes that did reach a person are pinned below (a blocking
/// hook's banner) and further down (the exec sink, which prints the body
/// whole). What this case pins that neither of those can is the other half of
/// the claim: the context must still ARRIVE — a fix that merely dropped it
/// would pass every screen assertion in this file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_hook_context_reaches_the_model_and_never_the_screen() {
    let layout = Layout::new();
    layout.fixture("fixture content for the deterministic read\n");
    let prompt_hook = layout.hook_script(
        "prompt-context.sh",
        &context_only_hook_output("UserPromptSubmit", PROMPT_HOOK_CONTEXT),
        0,
    );
    let tool_hook = layout.hook_script(
        "tool-context.sh",
        &context_only_hook_output("PreToolUse", TOOL_HOOK_CONTEXT),
        0,
    );
    layout.with_hooks(&serde_json::json!({
        "UserPromptSubmit": [prompt_hook],
        "PreToolUse": [tool_hook],
    }));
    let service = ScriptedAnthropicService::bash_read(
        "### Tool answer\n\n- bash command completed\n- fixture read\n",
    )
    .await
    .expect("start bash/read script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run Bash once and Read fixture.txt once, then summarize\r")
        .expect("send tool prompt");
    run.wait_for_history_row("fixture read", TEST_TIMEOUT);
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let capture = run.finish();

    assert_no_hook_material_on_screen(
        &capture,
        "hook context on a tool turn",
        &[PROMPT_HOOK_CONTEXT, TOOL_HOOK_CONTEXT],
    );
    // The whole screen, byte for byte, against the golden of the SAME turn
    // without hooks. That is the contract stated positively — two hooks
    // contributing context change nothing a person sees — and it is stricter
    // than any substring scan: a stray row, a lost colour, a reordered cell all
    // fail here. It reuses `tool-turn` rather than adding a golden, which is
    // the point: the two scenarios must draw the same bytes.
    assert_history_golden_with(&capture, "tool-turn", "tool turn under context hooks", &layout, Seconds::Dropped);

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "one request for tools and one final turn");
    assert!(
        requests[0].contains(PROMPT_HOOK_CONTEXT),
        "the prompt hook's context must reach the model on the very turn it \
         was contributed for: {}",
        requests[0]
    );
    assert!(
        requests[1].contains(TOOL_HOOK_CONTEXT),
        "the tool hook's context must ride the tool result: {}",
        requests[1]
    );
}

/// A blocking hook's refusal is the runtime's words, not the model's material.
///
/// `decision: block` with no `reason` and only `additionalContext` is the shape
/// a context-contributing gate has when it also says no. The banner a person
/// reads is built from `messages` — which the context was in — so the whole
/// paragraph was printed as `denied '<tool>': …`, and the denied cell repeated
/// it under `└`. That is the leak as it was seen: a wrapped warning row of
/// prompt material sitting between two cells.
///
/// It bites. With the old push restored this fails twice over (measured):
/// `⚠ denied 'Bash': BLOCKING_HOOK_CONTEXT… · /permissions` and
/// `└ BLOCKING_HOOK_CONTEXT…`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_blocking_hooks_refusal_is_not_its_prompt_material() {
    let layout = Layout::new();
    layout.fixture("fixture content for the deterministic read\n");
    let blocking_hook = layout.hook_script(
        "blocking-context.sh",
        &serde_json::json!({
            "decision": "block",
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": BLOCKING_HOOK_CONTEXT,
            },
        })
        .to_string(),
        0,
    );
    layout.with_hooks(&serde_json::json!({
        "PreToolUse": [{"matcher": "bash", "hooks": [{"type": "command", "command": blocking_hook}]}],
    }));
    let service = ScriptedAnthropicService::bash_read(
        "### Tool answer\n\n- bash command completed\n- fixture read\n",
    )
    .await
    .expect("start bash/read script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run Bash once and Read fixture.txt once, then summarize\r")
        .expect("send tool prompt");
    run.wait_for("fixture read", TEST_TIMEOUT);
    let capture = run.finish();

    let rows = history_text(&capture);
    assert!(
        rows.contains(&format!("denied '{}'", core_types::tool_names::CoreTool::Bash.wire())),
        "the block itself must still be visible — a hook that says no is news:\n{rows}"
    );
    assert_no_hook_material_on_screen(
        &capture,
        "a blocking hook that only carries context",
        &[BLOCKING_HOOK_CONTEXT],
    );

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "one request for tools and one final turn");
    assert!(
        requests[1].contains(BLOCKING_HOOK_CONTEXT),
        "a blocked call still hands the model what the gate wanted it to know: {}",
        requests[1]
    );
}

/// The pipe (`exec`) side obeys the same rule.
///
/// Two renderers, one contract: `--plain` builds its cells in `sinks/text.rs`
/// from the same `RenderBlock`s the TUI draws — but it prints a tool body
/// WHOLE where the TUI folds it, so this is the path a non-blocking hook's
/// paragraph actually reached a reader through, and a program piping zo would
/// have had hook material in its stdout.
///
/// No fixture on purpose: `read_file` fails, which routes the batch through the
/// error arm where the rendered body IS the model-facing string. With the old
/// push restored the stdout carries `Hook feedback:` and the whole paragraph
/// under the failed read (measured).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_pipe_mode_keeps_hook_context_out_of_its_stdout() {
    let layout = Layout::new();
    let prompt_hook = layout.hook_script(
        "prompt-context.sh",
        &context_only_hook_output("UserPromptSubmit", PROMPT_HOOK_CONTEXT),
        0,
    );
    let tool_hook = layout.hook_script(
        "tool-context.sh",
        &context_only_hook_output("PreToolUse", TOOL_HOOK_CONTEXT),
        0,
    );
    layout.with_hooks(&serde_json::json!({
        "UserPromptSubmit": [prompt_hook],
        "PreToolUse": [tool_hook],
    }));
    let service = ScriptedAnthropicService::bash_read(
        "### Tool answer\n\n- bash command completed\n- fixture read\n",
    )
    .await
    .expect("start bash/read script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
        b"Run Bash once and Read fixture.txt once, then summarize\n/exit\n",
    )
    .expect("run zo in pipe mode");
    assert!(output.status.success(), "pipe exited with {:?}", output.status);

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    for context in [PROMPT_HOOK_CONTEXT, TOOL_HOOK_CONTEXT] {
        assert!(
            !stdout.contains(context),
            "the exec path printed a hook's prompt material — {context} is in:\n{stdout}"
        );
    }
    for wrapper in ["Hook feedback", "Hook context", "hookSpecificOutput"] {
        assert!(
            !stdout.contains(wrapper),
            "the exec path printed {wrapper}:\n{stdout}"
        );
    }

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "one request for tools and one final turn");
    assert!(requests[0].contains(PROMPT_HOOK_CONTEXT), "{}", requests[0]);
    assert!(requests[1].contains(TOOL_HOOK_CONTEXT), "{}", requests[1]);
}

/// `--json` is a contract another program drives a long run with.
///
/// `--plain` was already there, and it is the reason automation could not use
/// zo: it is prose made pleasant for a person — folded tool output, summaries,
/// colour — and driving it means parsing that back. This asserts the parts that
/// make the JSON usable rather than merely present: every line parses, the
/// vocabulary covers the turn, the final answer arrives whole (not only as
/// deltas), and no banner or stray prose sits in the stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_json_emits_one_parseable_object_per_event() {
    const PROMPT: &str = "Run Bash once and Read fixture.txt once, then summarize";
    let layout = Layout::new();
    layout.fixture("fixture content for the deterministic read\n");
    let service = ScriptedAnthropicService::bash_read(
        "### Tool answer\n\n- bash command completed\n- fixture read\n",
    )
    .await
    .expect("start bash/read script");
    let mut args = interactive_args().to_vec();
    args.push("--json");
    let mut run = pty(&layout, service.base_url(), &args);
    run.send(format!("{PROMPT}\r").as_bytes())
        .expect("send tool prompt");
    run.wait_for("\"type\":\"assistant\"", TEST_TIMEOUT);
    let capture = run.finish();

    let text = String::from_utf8_lossy(&capture);
    let mut kinds: Vec<String> = Vec::new();
    let mut assistant = String::new();
    let mut lines = 0usize;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        // The pty itself echoes what was typed into it — the prompt, and the
        // `/exit` this harness sends to close the session. That is the
        // terminal, not zo (a program driving `--json` pipes stdin and sees
        // none of it), but this harness only has a pty, so the echoed lines are
        // skipped by exact match rather than by loosening the parse.
        if line == PROMPT || line == "/exit" {
            continue;
        }
        lines += 1;
        let value: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("every line must be one JSON object: {error} in {line:?}"));
        let kind = value["type"].as_str().expect("every object names its type");
        if kind == "assistant" {
            assistant = value["text"].as_str().unwrap_or_default().to_string();
        }
        kinds.push(kind.to_string());
    }

    assert!(lines >= 4, "a tool turn is more than a couple of events: {kinds:?}");
    for expected in ["user", "tool_call", "tool_result", "assistant"] {
        assert!(
            kinds.iter().any(|kind| kind == expected),
            "the vocabulary must cover a tool turn — missing {expected} in {kinds:?}"
        );
    }
    assert!(
        assistant.contains("bash command completed") && assistant.contains("fixture read"),
        "the final answer arrives whole, not only as deltas: {assistant:?}"
    );
    assert!(
        !text.contains("Welcome") && !text.contains("directory:"),
        "no banner may sit in the stream — the first line has to parse"
    );
}

/// `--last-message` hands the caller one answer without parsing anything.
///
/// Driven through the **interactive** front-end on purpose: the same flag has
/// to mean the same thing on both paths, or it is not a contract but an
/// accident of which renderer happened to run.
///
/// The point of the file is that it appears **after** the session is settled:
/// a caller watching for it starts its next step on that signal, so hooks and
/// the transcript write must already be done.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_last_message_writes_the_settled_answer() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("### Done\n\n- the settled answer\n")
        .await
        .expect("start text script");
    let answer_path = layout.cwd.join("nested").join("answer.txt");
    let path_arg = answer_path.to_string_lossy().into_owned();
    let mut args = interactive_args().to_vec();
    args.push("--last-message");
    args.push(&path_arg);
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Say the thing\r").expect("send prompt");
    run.wait_for("the settled answer", TEST_TIMEOUT);
    let _ = run.finish();

    let written = std::fs::read_to_string(&answer_path)
        .expect("the file exists once the session has exited — its directory too");
    assert!(
        written.contains("the settled answer"),
        "the whole final answer lands, not a fragment: {written:?}"
    );
    assert!(
        !written.contains('\u{1b}'),
        "no escape byte may reach a file a program reads: {written:?}"
    );
}

/// After a last turn that failed the way back is wanted most: leaving says how
/// to continue the conversation, and the row that says why zo stopped comes
/// after it. The command opens the conversation as it stood before that turn.
/// The run has failed all the same: its exit code is 1, and there is no
/// `--last-message` file, which would read as an empty answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_leaving_after_a_failed_turn_says_how_to_continue() {
    let layout = Layout::new();
    let answers = ScriptedAnthropicService::text("ANSWERED_BEFORE").await.expect("start text script");
    let mut run = pty(&layout, answers.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Words that stay\r").expect("send prompt");
    run.wait_for("ANSWERED_BEFORE", TEST_TIMEOUT);
    let _ = run.finish();
    let id = session_id_of(&wait_for_transcript(&layout, "ANSWERED_BEFORE", TEST_TIMEOUT));

    let service = ScriptedAnthropicService::error_then_text("ANSWERED_AFTER").await.expect("start error-then-text script");
    let answer_path = layout.root.path().join("answer.txt");
    let path_arg = answer_path.to_string_lossy().into_owned();
    let reopened = ["--resume", id.as_str(), "--permission-mode", "danger-full-access"];
    let mut args = reopened.to_vec();
    args.extend(["--last-message", path_arg.as_str()]);
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"This one fails\r").expect("send prompt");
    run.wait_for_screen("turn ended:", 40, TEST_TIMEOUT);
    run.send(b"/exit\r").expect("leave");
    let code = run.exit_code(TEST_TIMEOUT);
    let said = String::from_utf8_lossy(&run.finish()).into_owned();

    assert_eq!(code, Some(1), "{said}");
    let how = said.find(&format!("zo --resume {id}")).unwrap_or_else(|| panic!("no way back: {said}"));
    let why = said.find("zo stopped in ").unwrap_or_else(|| panic!("no last row: {said}"));
    assert!(how < why, "the last row comes last: {said}");
    assert!(!answer_path.exists(), "a failed run left an answer");

    let mut again = pty(&layout, service.base_url(), &reopened);
    again.wait_for(READY, TEST_TIMEOUT);
    again.send(b"Once more\r").expect("go on in the conversation");
    again.wait_for("ANSWERED_AFTER", TEST_TIMEOUT);
    let bodies = service.request_bodies().await;
    let _ = again.finish();
    assert!(
        bodies.iter().any(|body| body.contains("Words that stay") && body.contains("Once more")),
        "the command opened another conversation: {bodies:#?}"
    );
}

/// A turn that fails before its first answer takes the person's words back. A
/// conversation of that turn alone would open empty: leaving names no way back
/// to it, and the reason stands alone, as it did.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_leaving_after_an_only_turn_that_failed_names_no_way_back() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::error_then_text("unused").await.expect("start error-then-text script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"This one fails\r").expect("send prompt");
    run.wait_for_screen("turn ended:", 40, TEST_TIMEOUT);
    run.send(b"/exit\r").expect("leave");
    let code = run.exit_code(TEST_TIMEOUT);
    let said = String::from_utf8_lossy(&run.finish()).into_owned();

    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("zo stopped in "), "no last row: {said}");
    assert!(!said.contains("zo --resume "), "a way back to nothing: {said}");
}

/// Ctrl+T shows what the compact committed cell omitted.
///
/// Codex's compact grouped cell does not commit each tool body to scrollback.
/// The transcript overlay is the person's door to the complete source, and it
/// has to work in a real terminal: the overlay takes the whole viewport, so a
/// wiring mistake shows up as a blank screen rather than as a failing unit.
///
/// It bites: with the Ctrl+T press removed the fixture body is nowhere in the
/// capture at all (measured), which is the whole claim — compaction omits it,
/// and this overlay is what opens it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_t_unfolds_the_tool_body_the_cell_hid() {
    let layout = Layout::new();
    layout.fixture("FIXTURE_MARKER_IN_TRANSCRIPT\n");
    let service = ScriptedAnthropicService::bash_read(
        "### Tool answer\n\n- bash command completed\n- fixture read\n",
    )
    .await
    .expect("start bash/read script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run Bash once and Read fixture.txt once, then summarize\r")
        .expect("send tool prompt");
    run.wait_for("fixture read", TEST_TIMEOUT);

    // Ctrl+T. Codex's own binding, and the same key closes it again.
    run.send(&[0x14]).expect("send ctrl+t");
    run.wait_for_screen("Transcript", 40, TEST_TIMEOUT);
    run.wait_for("FIXTURE_MARKER_IN_TRANSCRIPT", TEST_TIMEOUT);
    run.send(&[0x14]).expect("close transcript");
    run.wait_for_screen(READY, 40, TEST_TIMEOUT);
    let capture = run.finish();
    let text = String::from_utf8_lossy(&capture);

    assert!(
        text.contains("FIXTURE_MARKER_IN_TRANSCRIPT"),
        "the read body the compact cell omitted must be readable in the transcript"
    );
    assert!(
        strip_ansi(&text).contains("ctrl+t/esc close"),
        "the overlay names its own way out"
    );
}

/// The delegation cell reads as a task, not as arguments.
///
/// The screen this fixes showed
/// `Called Agent({"allow_cross_provider":true,"description":"zo 오 …` — a
/// truncated JSON blob that spent the whole line on syntax and cut off before
/// the field a watcher wanted. Codex puts a sentence there. Driven through a
/// real PTY because the defect was only ever visible on a screen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_delegation_cell_shows_its_task_not_its_arguments() {
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::spawn_agent("### Done\n\n- delegated\n")
        .await
        .expect("start spawn script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Delegate the survey\r").expect("send spawn prompt");
    // The humanized detail, straight off the wire's `subagent_type` and
    // `description`.
    run.wait_for("survey the fixture tree", TEST_TIMEOUT);
    let capture = run.finish();
    let screen = String::from_utf8_lossy(&capture);
    let plain_screen = strip_ansi(&screen);

    if std::env::var("SHOW_CELL").is_ok() {
        for line in plain_screen.lines() {
            let line = line.trim_end();
            if line.contains('•') || line.contains('└') || line.contains("Agent") {
                eprintln!("CELL {line:?}");
            }
        }
    }
    assert!(
        plain_screen.contains("general-purpose"),
        "the cell must name the harness the child runs under"
    );
    for syntax in ["allow_cross_provider", "{\"", "\":\""] {
        assert!(
            !plain_screen.contains(syntax),
            "argument syntax reached the screen ({syntax:?}) — this is the defect"
        );
    }

    // A detached spawn commits the collab-shaped completion cell and suppresses
    // the result envelope; the report arrives later as its own AgentResult cell.
    assert!(
        plain_screen.contains("Spawn(agent [general-purpose])"),
        "the result cell must use the spawn row"
    );
    for syntax in ["agentId", "outputFile", "subagentType"] {
        assert!(
            !plain_screen.contains(syntax),
            "result envelope keys reached the screen ({syntax:?})"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_compact_thinking_stays_out_of_the_pty_until_ctrl_t() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::thinking(
        &THINKING_SENTENCES, Duration::from_millis(120), THINKING_ANSWER,
    ).await.expect("thinking script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{THINKING_PROMPT}\r").as_bytes()).unwrap();
    run.wait_for_history_row(strings::TURN_DONE_IN, Duration::from_secs(20));
    let raw = run.snapshot_output();
    assert!(!raw.windows(THINKING_SENTENCES[0].len()).any(|w| w == THINKING_SENTENCES[0].as_bytes()));
    assert!(!String::from_utf8_lossy(&raw).contains("Thought for"));
    assert_the_record_holds_the_turn(&ctrl_t_record(&mut run, 40), "compact view");
    let _ = run.finish();
}

/// Anthropic thinking has no bold heading, so the status row said `Working`
/// for the whole block and the body never reached the screen (2026-09-22,
/// "thinking 중에 뭘 하는지 확인이 안 됨"). Now the row says a complete
/// sentence and the block commits as a titled thinking cell; a `/thinking`
/// keeps the row's word and drops the cell (t-5872).
///
/// The first sentence takes the row at once — its delta-to-screen latency is
/// measured, not assumed: the script writes one SSE event per sentence with
/// its instant, and the screen is polled until the word stands on the row.
/// The two after it end within its dwell
/// ([`zo_ide::tui::view::HEADER_DWELL`]), so the row keeps it: the word
/// changed once a sentence and the row jumped as the model wrote (the
/// person, 2026-11-18: 「working부분이 정신없게 바뀜」).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // one turn read in its order: the row while it thinks, the cell it leaves, then `/thinking` — split, the turn loses its order
async fn e2e_headerless_thinking_names_the_status_row_and_commits_a_titled_cell() {
    let layout = Layout::new();
    layout.set_preference("showThinking", serde_json::json!(true));
    layout.set_preference("conversationView", serde_json::json!("full"));
    let thinking_title = format!("{}{}", style::glyphs().thinking, strings::THINKING);
    let words = THINKING_WORDS;
    let gap = Duration::from_millis(400);
    let service = ScriptedAnthropicService::thinking(&THINKING_SENTENCES, gap, THINKING_ANSWER)
        .await
        .expect("start thinking script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    let timeout = Duration::from_secs(20);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Summarise the fixture\r").expect("send prompt");

    // While thinking is shown, the status names the phase and the row below
    // it carries the sentence. Measure its latency on the rendered screen.
    let mut latencies_ms = Vec::new();
    for (index, word) in words.iter().enumerate().take(1) {
        let deadline = Instant::now() + timeout;
        let seen_at = loop {
            let mut screen = Screen::new(40);
            screen.feed(&run.snapshot_output());
            let visible = screen.visible();
            if row_under_thinking(&visible).is_some_and(|at| visible[at].contains(word)) {
                break Instant::now();
            }
            assert!(
                Instant::now() < deadline,
                "sentence {index} never reached the status row: {visible:#?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        };
        // Event 0 of request 0 is `message_start`, 1 is the block start, so
        // sentence `index` is event `index + 2`.
        let sent_at = service
            .event_marks()
            .into_iter()
            .find(|mark| mark.request_index == 0 && mark.event_index == index + 2)
            .map(|mark| mark.at)
            .expect("the sentence's event mark");
        latencies_ms.push(seen_at.saturating_duration_since(sent_at).as_secs_f64() * 1000.0);
    }
    eprintln!("thinking delta → status row (ms): {latencies_ms:.1?}");
    // A frame is 32 ms and the poll adds 2 ms; measured alone this is under
    // 50 ms. The bound is a second because this binary's PTY cases run
    // beside one another under `just test`: a stall is what it refuses, not
    // a loaded scheduler.
    assert!(
        latencies_ms.iter().all(|ms| *ms < 1_000.0),
        "the status word lagged its delta: {latencies_ms:?}"
    );
    // The detail holds the first sentence for its own dwell. While the
    // answer is still pending it can show the newest sentence after that.
    let first_sent = service.event_marks().into_iter()
        .find(|mark| mark.request_index == 0 && mark.event_index == 2)
        .expect("the first thinking delta").at;
    assert!(
        first_sentence_holds_the_row(&run, first_sent, timeout),
        "the first sentence never stood on the row"
    );

    // The block ends: a titled thinking cell with the sentences under it,
    // then the answer.
    run.wait_for_history_row("Thinking", timeout);
    run.wait_for_history_row("three lines", timeout);
    let mut screen = Screen::new(40);
    screen.feed(&run.snapshot_output());
    let transcript = screen.transcript();
    let title = transcript
        .iter()
        .position(|row| row.trim() == thinking_title)
        .unwrap_or_else(|| panic!("no thinking title row: {transcript:#?}"));
    assert!(
        transcript[title + 1].contains("The person wants the fixture summarised"),
        "the body follows the title: {transcript:#?}"
    );
    assert!(
        transcript
            .iter()
            .position(|row| row.contains("three lines"))
            .is_some_and(|answer| answer > title),
        "the answer follows the thinking cell: {transcript:#?}"
    );

    // `/thinking` hides the next block's cell; the row still gets its word.
    run.send(b"/thinking\r").expect("send /thinking");
    run.wait_for_history_row("thinking hidden", timeout);
    let cells_before = {
        let mut screen = Screen::new(40);
        screen.feed(&run.snapshot_output());
        screen.transcript().iter().filter(|row| row.trim() == thinking_title).count()
    };
    run.send(b"Summarise it again\r").expect("send second prompt");
    let deadline = Instant::now() + timeout;
    loop {
        let mut screen = Screen::new(40);
        screen.feed(&run.snapshot_output());
        if screen
            .visible()
            .iter()
            .any(|row| row.contains("esc to interrupt") && row.contains(words[0]))
        {
            break;
        }
        assert!(Instant::now() < deadline, "the hidden block still names the row");
        std::thread::sleep(Duration::from_millis(5));
    }
    run.wait_for_history_row("three lines", timeout);
    let mut screen = Screen::new(40);
    screen.feed(&run.snapshot_output());
    let cells_after = screen.transcript().iter().filter(|row| row.trim() == thinking_title).count();
    assert_eq!(cells_after, cells_before, "a hidden block commits no thinking cell");
    let _ = run.finish();
}

/// The thinking the two row cases stream, a sentence an event, and the answer
/// after it; [`THINKING_WORDS`] is each sentence as the row says it.
const THINKING_SENTENCES: [&str; 3] = [
    "The person wants the fixture summarised. ",
    "Let me read the fixture before answering. ",
    "It is three lines long, so one sentence will do.",
];
const THINKING_WORDS: [&str; 3] = [
    "The person wants the fixture summarised",
    "Let me read the fixture before answering",
    "It is three lines long, so one sentence will do",
];
const THINKING_ANSWER: &str = "### Summary\n\n- three lines\n";

/// The row under the status row while thinking is shown: the status row
/// names the phase and the interrupt, the row under it the sentence.
fn row_under_thinking(visible: &[String]) -> Option<usize> {
    visible
        .iter()
        .position(|row| row.contains(strings::THINKING) && row.contains("esc to interrupt"))
        .and_then(|header| (header + 1 < visible.len()).then_some(header + 1))
}

/// Watch the screen until `three lines` — the last sentence or the answer —
/// stands on it, and refuse a later sentence on the row under the status row
/// while the first is inside its dwell ([`zo_ide::tui::thinking::ROW_DWELL`]),
/// counted from `first_sent`: the server's write of it, before any screen
/// could have taken it. Whether the first sentence stood on that row then.
fn first_sentence_holds_the_row(run: &PtyRun, first_sent: Instant, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut stood = false;
    loop {
        let mut screen = Screen::new(40);
        screen.feed(&run.snapshot_output());
        let visible = screen.visible();
        if let Some(at) = row_under_thinking(&visible).filter(|_| first_sent.elapsed() < zo_ide::tui::thinking::ROW_DWELL) {
            let row = &visible[at];
            for later in &THINKING_WORDS[1..] {
                assert!(!row.contains(later), "a sentence took the row inside the first one's dwell: {row}");
            }
            stood |= row.contains(THINKING_WORDS[0]);
        }
        if screen.transcript().iter().any(|row| row.contains("three lines")) {
            return stood;
        }
        assert!(Instant::now() < deadline, "the answer never came");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A sentence the screen takes late still stands its whole dwell. The
/// terminal here stops taking zo's output, as a busy one does: once the pty is
/// full, zo's next write waits, and its turn loop with it, while the stream
/// reads on and the first sentence waits in the queue. The row dated a
/// sentence by the turn's clock as the last frame had set it — before the
/// stall here, and up to a frame early on any machine — so the next sentence
/// took the row that much inside the first one's dwell, which the case above
/// lost to now and then (I-t146897-5).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_sentence_the_screen_takes_late_stands_its_dwell_from_then() {
    let layout = Layout::new();
    layout.set_preference("showThinking", serde_json::json!(true));
    layout.set_preference("conversationView", serde_json::json!("full"));
    // A second between events: the first sentence comes two seconds after
    // the terminal stops, when the status row's frames have long filled the
    // pty, and the next one a second into its dwell.
    let service = ScriptedAnthropicService::thinking(&THINKING_SENTENCES, Duration::from_secs(1), THINKING_ANSWER)
        .await
        .expect("start thinking script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    let timeout = Duration::from_secs(20);
    let sent = |event: usize| {
        let deadline = Instant::now() + timeout;
        loop {
            let mark = service.event_marks().into_iter().find(|mark| mark.request_index == 0 && mark.event_index == event);
            if let Some(mark) = mark {
                break mark.at;
            }
            assert!(Instant::now() < deadline, "event {event} was never sent");
            std::thread::sleep(Duration::from_millis(2));
        }
    };

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Summarise the fixture\r").expect("send prompt");
    // The answer has begun, so the turn reads it on whatever the screen does.
    sent(0);
    run.pause_reading().expect("stop the terminal");
    let first_sent = sent(2);
    std::thread::sleep(Duration::from_millis(300));
    run.resume_reading();
    assert!(
        first_sentence_holds_the_row(&run, first_sent, timeout),
        "the first sentence never stood on the row"
    );
    run.wait_for_history_row(strings::TURN_DONE_IN, timeout);
    let _ = run.finish();
}

/// The commands crate reads `/rewind`, and the shipped zo
/// answered "/rewind is not in zo" (t-19459). Now a bare `/rewind` lists the
/// workspace checkpoints, and `/rewind turn` takes the last finished turn out
/// of the conversation AND out of the saved transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_rewind_command_works_in_the_shipped_tui() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("rewind fixture answer")
        .await
        .expect("start text script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    let timeout = Duration::from_secs(20);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"remember the ZEBRA-REWIND prompt\r").expect("send prompt");
    run.wait_for_history_row("rewind fixture answer", timeout);
    // The actions row under the answer is the turn's end: zo draws it after
    // the turn's status is gone, when keys reach the idle composer. Quiet
    // after the answer is not that — on a busy machine the turn went on past
    // 300 ms of quiet, and `/rewind list` met "'/rewind' is disabled while a
    // task is in progress." (10-01, 11-18).
    run.wait_for_history_row(strings::TURN_DONE_IN, timeout);

    run.send(b"/rewind list\r").expect("send /rewind list");
    run.wait_for_history_row("Workspace checkpoints", timeout);
    let mut screen = Screen::new(40);
    screen.feed(&run.snapshot_output());
    assert!(
        !screen.transcript().iter().any(|row| row.contains(strings::UNRECOGNIZED_COMMAND)),
        "/rewind must not fall through to the unknown-command note: {:#?}",
        screen.transcript()
    );

    run.send(b"/rewind turn\r").expect("send /rewind turn");
    run.wait_for_history_row("Rewound 1 turn", timeout);
    let saved: String = transcripts(&layout.sessions)
        .iter()
        .map(|path| fs::read_to_string(path).unwrap_or_default())
        .collect();
    assert!(
        !saved.contains("ZEBRA-REWIND"),
        "the rewound prompt must be gone from the saved transcript"
    );

    run.send(b"/rewind turn\r").expect("send second /rewind turn");
    run.wait_for_history_row("Nothing to rewind", timeout);
    let _ = run.finish();
}

/// `/rewind N` puts a guarded write back (file content asserted), refuses
/// without `force` when the file changed after the checkpoint, and says in
/// words that the conversation was not rewound (t-19459).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_rewind_n_restores_the_guarded_write_and_refuses_a_changed_file_without_force() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::writes_then_bash(
        vec![("rewound.txt".to_string(), "written by the turn\n".to_string())],
        None,
        Duration::ZERO,
        "### Done\n\n- one file written\n",
    )
    .await
    .expect("start write script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    let timeout = Duration::from_secs(20);
    let file = layout.cwd.join("rewound.txt");

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"write one file\r").expect("send prompt");
    run.wait_for_history_row("one file written", timeout);
    wait_until_quiet(&run, Duration::from_millis(300), timeout);
    assert_eq!(fs::read_to_string(&file).expect("the turn wrote the file"), "written by the turn\n");

    // The turn left a checkpoint: the list names it.
    run.send(b"/rewind list\r").expect("send /rewind list");
    run.wait_for_history_row("1 file(s)", timeout);

    // The file changed after the checkpoint: refused, content untouched.
    fs::write(&file, "changed by hand\n").expect("change the file");
    run.send(b"/rewind 1\r").expect("send /rewind 1");
    run.wait_for_history_row("Retry with /rewind 1 force", timeout);
    assert_eq!(fs::read_to_string(&file).unwrap(), "changed by hand\n");

    // With force the write is undone — the file did not exist before the turn.
    run.send(b"/rewind 1 force\r").expect("send /rewind 1 force");
    run.wait_for_history_row("Conflicted       0", timeout);
    assert!(!file.exists(), "the restore must delete the file the turn created");
    let _ = run.finish();
}

/// A `/model` switch leaves a handoff note after the last turn; `/rewind turn`
/// steps over it and still takes the turn out (t-19459).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_rewind_turn_after_a_model_switch_still_takes_the_last_turn() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("handoff fixture answer")
        .await
        .expect("start text script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    let timeout = Duration::from_secs(20);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"remember the OKAPI-REWIND prompt\r").expect("send prompt");
    run.wait_for_history_row("handoff fixture answer", timeout);
    wait_until_quiet(&run, Duration::from_millis(300), timeout);
    run.send(b"/model haiku\r").expect("send /model");
    wait_until_quiet(&run, Duration::from_millis(300), timeout);

    run.send(b"/rewind turn\r").expect("send /rewind turn");
    run.wait_for_history_row("Rewound 1 turn", timeout);
    let saved: String = transcripts(&layout.sessions)
        .iter()
        .map(|path| fs::read_to_string(path).unwrap_or_default())
        .collect();
    assert!(!saved.contains("OKAPI-REWIND"), "the turn must be gone from the saved transcript");
    assert!(saved.contains("Model handoff"), "the handoff note stays where it was");
    let _ = run.finish();
}

/// One turn, one spawn, four ledgers — joined by equality on the attempt key.
///
/// This is the case the attempt-key contract exists for
/// (`docs/design/zo-attempt-key-contract-20260915.md` §3.4). Before it, a
/// turn's request rows, its timing rows and the record of what it decided
/// shared no column at all, so "what did this task cost, and was it verified"
/// could not be asked of the disk. The assertions below are equalities, not
/// shapes: every reader joins on `==` and none parses a key.
///
/// The provider is the local SSE script, so the run spends nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_one_attempt_key_joins_the_request_timing_and_outcome_ledgers() {
    let service = ScriptedAnthropicService::spawn_agent(ATTEMPT_JOIN_DONE)
        .await
        .expect("start spawn script");
    one_attempt_key_joins_the_ledgers(&service).await;
}

/// The same join when the child's request row is on disk well before its run
/// ends and writes the outcome row, the spread a loaded machine shows
/// (t-87369): the outcome row can only appear while the run is alive.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_one_attempt_key_joins_the_request_timing_and_outcome_ledgers_when_the_child_answers_late() {
    // Longer than an idle `/exit` takes, and well under the wait for the row.
    const LATE: Duration = Duration::from_secs(2);
    const _: () = assert!(LATE.as_millis() < TEST_TIMEOUT.as_millis());
    let service = ScriptedAnthropicService::spawn_agent_child_answers_late(ATTEMPT_JOIN_DONE, LATE)
        .await
        .expect("start spawn script");
    one_attempt_key_joins_the_ledgers(&service).await;
}

const ATTEMPT_JOIN_DONE: &str = "### Done\n\n- delegated\n";

async fn one_attempt_key_joins_the_ledgers(service: &ScriptedAnthropicService) {
    let layout = Layout::new();
    layout.fixture("the fixture tree\n");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Delegate the survey\r").expect("send spawn prompt");
    // The delegation cell's detail, the one needle this screen paints without
    // an escape sequence through the middle of it.
    run.wait_for("survey the fixture tree", TEST_TIMEOUT);
    // Then wait for the EFFECT this test is about, not for a wall clock: the
    // rows land while the run is still alive, so poll the ledgers rather than
    // guessing how long a spawn takes on a loaded machine.
    let requests = await_request_rows(&layout, TEST_TIMEOUT);
    // The spawn's outcome row comes when its run ends, after these request
    // rows, and it can only come while the process lives: reading it after
    // `finish` would race `/exit` against the child (t-87369).
    let outcomes = await_outcome_rows(
        &layout,
        attempts_under(&requests, "agent-").first().map(String::as_str),
        TEST_TIMEOUT,
    );
    let _ = run.finish();

    assert!(
        !requests.is_empty(),
        "the run recorded no request rows at all under {}",
        layout.home.display()
    );

    let parent_attempts = attempts_under(&requests, "session-");
    let child_attempts = attempts_under(&requests, "agent-");
    let parent_attempt = assert_turn_keys(&parent_attempts);
    let child_attempt = assert_spawn_key(&child_attempts);

    // Every request row carries the whole bill, not just the input side.
    assert!(
        requests
            .iter()
            .any(|(_, row)| row["output"].as_u64().unwrap_or(0) > 0),
        "no request row recorded its output tokens: {requests:?}"
    );

    // The outcome ledger's spawn row IS the child's attempt, and it names the
    // turn it served.
    let spawn_row = outcomes
        .iter()
        .find(|row| row["runId"].as_str() == Some(child_attempt.as_str()))
        .unwrap_or_else(|| panic!("no outcome row names {child_attempt}: {outcomes:?}"));
    assert_eq!(
        spawn_row["parentAttempt"].as_str(),
        Some(parent_attempt.as_str()),
        "the spawn must name the turn that paid for it"
    );

    // The timing ledger joins on the same key. A row is written from the
    // probe-channel stamps, and a spawned agent's client hands over a whole
    // answer, which leaves none
    // (`StreamStamps::left_the_runtime`). So the child's waits are on its
    // manifest, not here; what this ledger must never do is write a row that
    // names no attempt, because such a row joins to nothing.
    let timings = read_timing_rows(&layout);
    assert!(
        timings
            .iter()
            .any(|row| row["attempt"].as_str() == Some(parent_attempt.as_str())),
        "no timing row carries {parent_attempt}: {timings:?}"
    );
    for row in &timings {
        assert!(
            row["attempt"].as_str().is_some_and(|key| !key.is_empty()),
            "a timing row with no attempt joins to nothing: {row:?}"
        );
    }

    // The join this test exists to prove, printed so a report can quote the
    // real keys rather than describe them (`--nocapture`).
    println!(
        "ATTEMPT-JOIN parent={parent_attempt} child={child_attempt} \
         spawn.runId={:?} spawn.parentAttempt={:?} \
         parent_requests={} child_requests={} timings={}",
        spawn_row["runId"].as_str(),
        spawn_row["parentAttempt"].as_str(),
        parent_attempts.len(),
        child_attempts.len(),
        timings.len(),
    );

    // Hermetic: the script provider billed nothing real.
    let [input, _cache_read, _cache_write] = service.usage().await;
    assert!(input > 0, "the scripted provider answered at least one request");
}

/// Every attempt named by a request row written under a prompt-cache directory
/// whose name starts with `prefix` (`session-` for the turn, `agent-` for a
/// spawn), in the order the rows were written.
fn attempts_under(rows: &[(String, serde_json::Value)], prefix: &str) -> Vec<String> {
    rows.iter()
        .filter(|(dir, _)| dir.starts_with(prefix))
        .filter_map(|(_, row)| row["attempt"].as_str().map(str::to_string))
        .collect()
}

/// Check the session's own keys and answer with the FIRST — the turn that made
/// the spawn.
///
/// A detached agent's result re-enters the session as a follow-up turn of its
/// own, so a run like this legitimately spans more than one attempt. That is
/// the point: each turn pays for its own requests, and the spawn belongs to
/// the turn that asked for it. What must hold is that the ordinals a session
/// hands out run 1, 2, … without a gap or a repeat, so two turns can never
/// collide on one key.
fn assert_turn_keys(attempts: &[String]) -> String {
    let first = attempts
        .first()
        .cloned()
        .expect("no request row of the session carried an attempt");
    let session_of = |attempt: &str| {
        attempt
            .rsplit_once('@')
            .unwrap_or_else(|| panic!("a main-turn attempt is `<sessionId>@<turn>`: {attempt}"))
            .0
            .to_string()
    };
    let mut ordinals = std::collections::BTreeSet::new();
    for attempt in attempts {
        assert!(
            !attempt.contains('#'),
            "a main-turn attempt is not a spawn key: {attempt}"
        );
        assert_eq!(
            session_of(attempt),
            session_of(&first),
            "every turn of one session shares its session id: {attempts:?}"
        );
        let ordinal: u32 = attempt
            .rsplit_once('@')
            .expect("checked above")
            .1
            .parse()
            .unwrap_or_else(|_| panic!("a turn ordinal is a number: {attempt}"));
        assert!(ordinal >= 1, "a turn ordinal is 1-based: {attempt}");
        ordinals.insert(ordinal);
    }
    assert_eq!(
        ordinals.iter().copied().collect::<Vec<_>>(),
        (1..=u32::try_from(ordinals.len()).expect("small")).collect::<Vec<_>>(),
        "turn ordinals must run 1..n without a gap: {attempts:?}"
    );
    first
}

/// Check the spawned agent's keys and answer with the one they all name — the
/// equality that lets a spawn's tokens be added to the turn that paid.
fn assert_spawn_key(attempts: &[String]) -> String {
    let first = attempts
        .first()
        .cloned()
        .expect("the spawned agent recorded no request rows — its cost is off the disk");
    assert!(
        attempts.iter().all(|attempt| *attempt == first),
        "one run spends on one attempt: {attempts:?}"
    );
    assert!(
        first.contains('#') && !first.contains('@'),
        "a spawn attempt is `<agentId>#<generation>`: {first}"
    );
    first
}

/// Poll until both the session's and the spawned agent's request rows carry an
/// attempt, or the deadline passes — then answer with whatever is on disk, so
/// the assertions (not this helper) say what was missing.
fn await_request_rows(layout: &Layout, within: Duration) -> Vec<(String, serde_json::Value)> {
    let deadline = Instant::now() + within;
    loop {
        let rows = read_request_rows(layout);
        let attempted = |prefix: &str| {
            rows.iter().any(|(dir, row)| {
                dir.starts_with(prefix)
                    && row["attempt"].as_str().is_some_and(|key| !key.is_empty())
            })
        };
        if attempted("session-") && attempted("agent-") {
            return rows;
        }
        if Instant::now() >= deadline {
            return rows;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Poll until an outcome row names `attempt`, or the deadline passes — then
/// answer with whatever is on disk, so the assertions (not this helper) say
/// what was missing. With no attempt to look for there is nothing to wait on.
fn await_outcome_rows(
    layout: &Layout,
    attempt: Option<&str>,
    within: Duration,
) -> Vec<serde_json::Value> {
    let deadline = Instant::now() + within;
    loop {
        let rows = read_outcome_rows(layout);
        let Some(attempt) = attempt else {
            return rows;
        };
        if rows.iter().any(|row| row["runId"].as_str() == Some(attempt)) {
            return rows;
        }
        if Instant::now() >= deadline {
            return rows;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `(<prompt-cache dir name>, row)` for every request row the run wrote.
fn read_request_rows(layout: &Layout) -> Vec<(String, serde_json::Value)> {
    let root = layout.home.join("cache").join("prompt-cache");
    let mut rows = Vec::new();
    let Ok(entries) = fs::read_dir(&root) else {
        return rows;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path().join("requests.jsonl");
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(row) = serde_json::from_str::<serde_json::Value>(line) {
                rows.push((name.clone(), row));
            }
        }
    }
    rows
}

fn read_project_state_rows(layout: &Layout, relative: &[&str]) -> Vec<serde_json::Value> {
    let projects = layout.state.join("projects");
    let mut rows = Vec::new();
    let Ok(entries) = fs::read_dir(&projects) else {
        return rows;
    };
    for entry in entries.flatten() {
        let mut path = entry.path().join("state");
        for part in relative {
            path = path.join(part);
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        rows.extend(
            text.lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()),
        );
    }
    rows
}

fn read_outcome_rows(layout: &Layout) -> Vec<serde_json::Value> {
    read_project_state_rows(layout, &["smart-router", "route-outcomes.jsonl"])
}

fn read_timing_rows(layout: &Layout) -> Vec<serde_json::Value> {
    read_project_state_rows(layout, &["request-timings", "timings.jsonl"])
}

/// A Workflow owns one outer tool call while two real helpers execute below
/// it. The first frame that exposes their tool activity must already contain
/// the complete helper rows and wave tally; a later reconciliation is too
/// late for the person deciding whether the run is hung.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_workflow_first_tool_frame_shows_both_live_helpers() {
    let service = ScriptedAnthropicService::workflow_two_helpers(WORKFLOW_TWO_HELPERS_DONE)
        .await
        .expect("start workflow script");
    first_tool_frame_shows_both_live_helpers(&service);
}

/// The same first frame when one helper's first request reaches the provider
/// late, the spread two child spawns land with on a loaded machine (t-82615):
/// the other helper's tool must not stand alone on the first frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_workflow_first_tool_frame_shows_both_live_helpers_when_one_helper_answers_late() {
    // Past the one-second beat the helper rows are redrawn on
    // (`session::pulse`), so a beat always falls between the two first
    // tools unless the script answers both together; under the 20 s waits.
    const LATE: Duration = Duration::from_secs(2);
    const _: () = assert!(LATE.as_millis() < HELPER_RENDEZVOUS_DEADLINE.as_millis());
    let service =
        ScriptedAnthropicService::workflow_two_helpers_one_late(WORKFLOW_TWO_HELPERS_DONE, LATE)
            .await
            .expect("start workflow script");
    first_tool_frame_shows_both_live_helpers(&service);
}

const WORKFLOW_TWO_HELPERS_DONE: &str = "### Workflow done\n\n- both helpers returned\n";

/// How long a two-helper scene waits for each screen it expects. The script's
/// barrier gives up first, so a helper that never asks still ends the scene on
/// its own assertion rather than on a wait.
const WORKFLOW_HELPER_WAIT: Duration = Duration::from_secs(20);
const _: () = assert!(HELPER_RENDEZVOUS_DEADLINE.as_millis() < WORKFLOW_HELPER_WAIT.as_millis());

fn first_tool_frame_shows_both_live_helpers(service: &ScriptedAnthropicService) {
    let layout = Layout::new();
    // Both helpers must be live together, which is the cap the child reads:
    // cores minus two but at least four. Hand the child its own two, so the
    // run does not depend on the machine's core count.
    let mut run = pty_with_env(
        &layout,
        service.base_url(),
        &interactive_args(),
        &[("ZO_WORKFLOW_MAX_CONCURRENCY", "2")],
    );
    let timeout = WORKFLOW_HELPER_WAIT;

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the two-helper workflow\r")
        .expect("send workflow prompt");
    run.wait_for_screen("agents 2 · running 2 · done 0", 40, timeout);
    run.wait_for("Bash · sleep", timeout);

    let mut screen = Screen::new(40);
    screen.feed(&run.snapshot_output());
    let visible = screen.visible();
    let live_helpers = visible
        .iter()
        .filter(|row| row.contains("tool use") && row.contains("Bash · sleep"))
        .count();
    assert_eq!(
        live_helpers, 2,
        "the first visible helper-tool frame did not carry both rows: {visible:#?}"
    );
    assert!(
        visible
            .iter()
            .any(|row| row.contains("agents 2 · running 2 · done 0")),
        "the helper rows arrived without their wave summary: {visible:#?}"
    );

    run.wait_for_history_row("both helpers returned", timeout);
    let _ = run.finish();
}

/// A helper at work is said once on the screen (t-164368), in real runs of
/// this zo, in a tall pane (where the run list under the footer has room)
/// and in a short one.
///
/// - Two `Workflow` helpers, whose call waits on them: each is named by its
///   row in the call's live cell, which says what it runs (`Bash · sleep`),
///   and the run list does not name it again.
/// - A helper of an `Agent` call: the call returns at once and the person's
///   turn ends, so no `Working` line or live cell is left on the screen, and
///   the run list says the helper, once.
///
/// The provider is the local SSE script; the helpers are real child runs of
/// this zo. With `ZO_DUMP_HELPER_RUN` set, each screen read is written there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_helper_at_work_is_said_once_on_the_screen() {
    // The Agent helper's last answer is held this long, so its row is read
    // while it works.
    const LATE: Duration = Duration::from_secs(4);
    const _: () = assert!(LATE.as_millis() < TEST_TIMEOUT.as_millis());
    let read = |run: &PtyRun, rows: u16, name: String| {
        let mut screen = Screen::new(usize::from(rows));
        screen.feed(&run.snapshot_output());
        let visible = screen.visible();
        if let Ok(folder) = std::env::var("ZO_DUMP_HELPER_RUN") {
            let _ = fs::write(format!("{folder}/{name}.txt"), visible.join("\n"));
        }
        visible
    };
    let mut screens = Vec::new();
    for (rows, cols) in [(40_u16, 120_u16), (24, 80)] {
        let service = ScriptedAnthropicService::workflow_two_helpers(WORKFLOW_TWO_HELPERS_DONE)
            .await
            .expect("start workflow script");
        let layout = Layout::new();
        let mut run = PtyRun::spawn_sized(
            rows,
            cols,
            &layout.cwd,
            &layout.home,
            &layout.sessions,
            &layout.state,
            service.base_url(),
            &interactive_args(),
            // Both helpers live together, whatever the machine's core count.
            &[("ZO_WORKFLOW_MAX_CONCURRENCY", "2")],
        )
        .expect("spawn zo in PTY");
        run.wait_for(READY, TEST_TIMEOUT);
        run.send(b"Run the two-helper workflow\r").expect("send workflow prompt");
        run.wait_for_screen("agents 2 · running 2 · done 0", usize::from(rows), WORKFLOW_HELPER_WAIT);
        run.wait_for("Bash · sleep", WORKFLOW_HELPER_WAIT);
        let workflow = read(&run, rows, format!("helper-run-workflow-{cols}x{rows}"));
        let _ = run.finish();

        let service = ScriptedAnthropicService::spawn_agent_child_answers_late(ATTEMPT_JOIN_DONE, LATE)
            .await
            .expect("start spawn script");
        let layout = Layout::new();
        layout.fixture("the fixture tree\n");
        let mut run = PtyRun::spawn_sized(
            rows,
            cols,
            &layout.cwd,
            &layout.home,
            &layout.sessions,
            &layout.state,
            service.base_url(),
            &interactive_args(),
            &[],
        )
        .expect("spawn zo in PTY");
        run.wait_for(READY, TEST_TIMEOUT);
        run.send(b"Delegate the survey\r").expect("send spawn prompt");
        run.wait_for_screen("○ survey the fixture", usize::from(rows), TEST_TIMEOUT);
        let agent = read(&run, rows, format!("helper-run-agent-{cols}x{rows}"));
        let _ = run.finish();
        screens.push((cols, rows, workflow, agent));
    }
    let said = |visible: &[String], words: &str| visible.iter().filter(|row| row.contains(words)).count();
    for (cols, rows, workflow, agent) in &screens {
        for helper in ["inspect:ALPHA", "inspect:BETA"] {
            assert_eq!(said(workflow, helper), 1, "{helper} is said once at {cols}x{rows}: {workflow:#?}");
        }
        assert_eq!(said(agent, "○ survey the fixture"), 1, "the Agent helper is said once at {cols}x{rows}: {agent:#?}");
    }
}

/// A broad request goes to the model as it was typed, with the turn's first
/// request: nothing splits it, asks about it or starts a helper of its own
/// first. Whether the work is shared out is the model's to say, with the
/// tools it has for it. The prompt is one `tools` reads as `Large` with
/// lanes named in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_broad_turn_reaches_the_model_with_its_first_request() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("### Migrated\n\n- one request was enough\n")
        .await
        .expect("start text script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());

    run.wait_for(READY, TEST_TIMEOUT);
    run.send("레포 전체를 훑어서 parser/lexer 모듈을 모두 마이그레이션해줘. 여러 단계에 걸쳐 진행해야 한다.\r".as_bytes())
        .expect("send the broad prompt");
    run.wait_for_history_row("one request was enough", TEST_TIMEOUT);

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 1, "the turn is one request: {bodies:?}");
    assert!(bodies[0].contains("마이그레이션해줘"), "and it carries what the person typed: {}", bodies[0]);
    let _ = run.finish();
}

/// Type into a BUSY turn and the model actually receives it.
///
/// The complaint was "말을 걸어도 대답이 없다": a line typed while a tool ran
/// showed `steer queued` and then nothing. Nothing was lost — the wire shape
/// puts a `tool_result` after a `tool_use`, so the steer can only land at the
/// tool-result boundary — but until that boundary arrives the screen looks
/// ignored, and if the tool runs for minutes it IS ignored for minutes.
///
/// This drives the real thing: a tool that takes seconds, a line typed while
/// it runs, and then the NEXT provider request inspected for the words. The
/// request body is the only place that can prove delivery; the screen can only
/// show that something was queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_line_typed_during_a_running_tool_reaches_the_model() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::slow_tool("### Answered\n\n- yes, still running\n")
        .await
        .expect("start slow-tool script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the slow command\r").expect("send prompt");
    // The tool is now running for ~3s. Type into it, the way a person does.
    run.wait_for("sleep 3", TEST_TIMEOUT);
    run.send("아직 도는중?\r".as_bytes()).expect("steer mid-tool");
    run.wait_for(
        "Messages to be submitted after next tool call",
        TEST_TIMEOUT,
    );
    let preview = run.snapshot_output();
    assert!(
        !history_rows_raw(&preview)
            .iter()
            .any(|row| find_bytes(row, "아직 도는중?".as_bytes()).is_some()),
        "a pending steer was committed before the runtime consumed it"
    );
    run.wait_for("yes, still running", TEST_TIMEOUT);
    run.wait_for_history_row("yes, still running", TEST_TIMEOUT);
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let capture = run.finish();

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "one tool turn and one final turn");
    assert!(
        requests[1].contains("도는중"),
        "the steer never reached the model — request was {}",
        &requests[1][..requests[1].len().min(2000)]
    );
    assert!(
        requests[1].contains("tool_result"),
        "the steer must ride WITH the tool result, not as a second user turn"
    );
    let screen = String::from_utf8_lossy(&capture);
    assert!(
        screen.contains("yes, still running"),
        "the model's answer to the steer must reach the screen"
    );
    assert!(!screen.contains("↳ steer queued"));
    assert!(!screen.contains("⤷ steering:"));
    let steer_rows = history_rows_raw(&capture)
        .into_iter()
        .filter(|row| find_bytes(row, "아직 도는중?".as_bytes()).is_some())
        .count();
    assert_eq!(steer_rows, 1, "the consumed steer must be one user row");
    assert_history_golden(
        &capture,
        "steer-preview",
        "pending steer preview and consumed user cell",
        &layout,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_tab_queues_a_follow_up_turn_without_optimistic_history() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::slow_tool("R34_FOLLOW_UP_DONE\n")
        .await
        .expect("start slow-tool script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the slow command\r").expect("send prompt");
    run.wait_for("sleep 3", TEST_TIMEOUT);
    run.send(b"R34_QUEUED_FOLLOW_UP\t")
        .expect("queue follow-up with Tab");
    run.wait_for("Queued follow-up inputs", TEST_TIMEOUT);
    let preview = run.snapshot_output();
    assert!(
        !history_rows_raw(&preview)
            .iter()
            .any(|row| find_bytes(row, b"R34_QUEUED_FOLLOW_UP").is_some()),
        "a Tab-queued draft was committed before its turn started"
    );

    // The queued turn starts on the child's clock: its answer can be in the
    // capture before this thread reads the length, so the second wait
    // resumes from the first match's end, not from a fresh length.
    let after_first_answer = run.wait_for("R34_FOLLOW_UP_DONE", TEST_TIMEOUT);
    run.wait_for_after("R34_FOLLOW_UP_DONE", after_first_answer, TEST_TIMEOUT);
    let capture = run.finish();
    let requests = service.request_bodies().await;
    assert_eq!(
        requests.len(),
        3,
        "tool request, its final response, then one queued follow-up turn"
    );
    assert!(requests[2].contains("R34_QUEUED_FOLLOW_UP"));
    assert!(
        !requests[1].contains("R34_QUEUED_FOLLOW_UP"),
        "Tab must queue a new turn, not steer the running one"
    );
    let queued_rows = history_rows_raw(&capture)
        .into_iter()
        .filter(|row| find_bytes(row, b"R34_QUEUED_FOLLOW_UP").is_some())
        .count();
    assert_eq!(queued_rows, 1, "the queued turn must commit one user row");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_alt_up_edits_the_latest_queued_message() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::slow_tool("R34_EDITED_DONE\n")
        .await
        .expect("start slow-tool script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the slow command\r").expect("send prompt");
    run.wait_for("sleep 3", TEST_TIMEOUT);
    run.send(b"R34_QUEUED_DRAFT\t")
        .expect("queue draft with Tab");
    run.wait_for("Queued follow-up inputs", TEST_TIMEOUT);
    let before_edit = run.output_len();
    run.send(b"\x1b[1;3A").expect("Alt+Up queued edit");
    run.wait_for_after("R34_QUEUED_DRAFT", before_edit, TEST_TIMEOUT);
    run.send(b"\r").expect("submit restored draft as steer");
    run.wait_for(
        "Messages to be submitted after next tool call",
        TEST_TIMEOUT,
    );
    run.wait_for("R34_EDITED_DONE", TEST_TIMEOUT);
    let capture = run.finish();

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "the edited draft must not start a third turn");
    assert!(requests[1].contains("R34_QUEUED_DRAFT"));
    let rows = history_rows_raw(&capture);
    assert_eq!(
        rows.iter()
            .filter(|row| find_bytes(row, b"R34_QUEUED_DRAFT").is_some())
            .count(),
        1,
        "the edited draft must commit only when its steer is consumed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_esc_with_pending_steer_resubmits_it_as_a_fresh_turn() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::slow_tool("R34_STEERED_AFTER_ESC\n")
        .await
        .expect("start slow-tool script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the slow command\r").expect("send prompt");
    run.wait_for("sleep 3", TEST_TIMEOUT);
    run.send(b"R34_SEND_NOW\r").expect("submit pending steer");
    run.wait_for(
        "Messages to be submitted after next tool call",
        TEST_TIMEOUT,
    );
    run.send(b"\x1b").expect("Esc send immediately");
    run.wait_for(
        "Model interrupted to submit steer instructions.",
        TEST_TIMEOUT,
    );
    run.wait_for("R34_STEERED_AFTER_ESC", TEST_TIMEOUT);
    let capture = run.finish();

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "cancelled tool turn plus one fresh steer turn");
    assert!(requests[1].contains("R34_SEND_NOW"));
    let screen = String::from_utf8_lossy(&capture);
    assert!(!screen.contains("↳ steer queued"));
    assert!(!screen.contains("⤷ steering:"));
    assert_eq!(
        history_rows_raw(&capture)
            .iter()
            .filter(|row| find_bytes(row, b"R34_SEND_NOW").is_some())
            .count(),
        1,
        "fresh steer turn must have exactly one user row"
    );
}

/// What the person types while a `/loop` turn runs starts its turn as that one
/// ends, before the loop's next: a line queued with Tab, and the words Esc
/// sends at once. A queued line waited until a turn of another kind had ended,
/// and the words Esc sent for whatever turn came next. After Esc alone a queued
/// line stays in the queue, as after a person's own turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_words_typed_during_a_loop_turn_go_before_the_loops_next() {
    const QUEUED: &str = "Queued follow-up inputs";
    const STEERED: &str = "Messages to be submitted after next tool call";
    for (typed, waits_as, esc, requests, theirs) in [
        // The loop's first turn in two requests, the person's, the loop's second.
        ("TYPED_MEANWHILE\t", QUEUED, false, 4, Some(2)),
        // The turn Esc stopped, and the person's; the loop is paused.
        ("TYPED_MEANWHILE\r", STEERED, true, 2, Some(1)),
        ("TYPED_MEANWHILE\t", QUEUED, true, 1, None),
    ] {
        let layout = Layout::new();
        let hold = layout.root.path().join("hold");
        fs::create_dir(&hold).expect("make the held command's folder");
        let service = ScriptedAnthropicService::held_tool(&hold, "Answered.\n").await.expect("start held-tool script");
        let mut run = pty(&layout, service.base_url(), &interactive_args());
        run.wait_for(READY, TEST_TIMEOUT);
        run.send(b"/loop 2 Run the held command\r").expect("start a loop of two turns");
        wait_for_path(&hold.join("started"), TEST_TIMEOUT);
        run.send(typed.as_bytes()).expect("type during the loop's turn");
        run.wait_for(waits_as, TEST_TIMEOUT);
        if waits_as == STEERED {
            // Said once the command has run a while, beside the key that ends it.
            run.wait_for_screen("ctrl+b to send", 40, TEST_TIMEOUT);
        }
        if esc {
            run.send(b"\x1b").expect("stop the loop's turn");
            run.wait_for("· paused ·", TEST_TIMEOUT);
        } else {
            fs::write(hold.join("release"), "").expect("let the held command end");
        }
        wait_for_request_count(&service, requests).await;
        wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
        let bodies = service.request_bodies().await;
        let _ = run.finish();

        let first = bodies.iter().position(|body| body.contains("TYPED_MEANWHILE"));
        assert_eq!((bodies.len(), first), (requests, theirs), "{typed:?}, Esc {esc}: {bodies:#?}");
    }
}

/// What the person opens during a `/loop` or `/goal` turn, the next one waits
/// for: the rewind view, queued with Tab, until they close it, and a saved
/// conversation that cannot be opened, until that is said.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_the_next_autonomous_turn_waits_for_what_is_opened_during_one() {
    const NEXT: &str = "autonomous → ";
    for (start, rewinds) in [("/loop 2 Run the held command\r", true), ("/goal Run the held command --no-plan\r", false)] {
        let layout = Layout::new();
        let hold = layout.root.path().join("hold");
        fs::create_dir(&hold).expect("make the held command's folder");
        let service = ScriptedAnthropicService::held_tool(&hold, "Answered.\n").await.expect("start held-tool script");
        let mut run = pty(&layout, service.base_url(), &interactive_args());
        run.wait_for(READY, TEST_TIMEOUT);
        run.send(start.as_bytes()).expect("start a run of two turns");
        let first = run.wait_for(NEXT, TEST_TIMEOUT);
        wait_for_path(&hold.join("started"), TEST_TIMEOUT);
        // Behind the space no list of commands is open, so Tab queues the line.
        let (typed, taken) = if rewinds {
            ("/rewind \t".to_string(), "Queued follow-up inputs")
        } else {
            (format!("/resume {}\r", layout.root.path().join("missing.jsonl").display()), "/resume runs when this turn ends")
        };
        run.send(typed.as_bytes()).expect("type during the first turn");
        run.wait_for(taken, TEST_TIMEOUT);
        fs::write(hold.join("release"), "").expect("let the held command end");
        let over = if rewinds {
            run.wait_for_screen("Return to an earlier turn", 40, TEST_TIMEOUT);
            wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
            assert_eq!(service.request_bodies().await.len(), 2, "the loop went on under the view");
            let closed = run.output_len();
            run.send(b"\x03").expect("close the view");
            closed
        } else {
            run.wait_for_after("Could not open saved conversation", first, TEST_TIMEOUT)
        };
        run.wait_for_after(NEXT, over, TEST_TIMEOUT);
        // A closed view gives back the rows under it, the first turn's note
        // among them. The second turn's own request says that it runs.
        wait_for_request_count(&service, 3).await;
        let _ = run.finish();
    }
}

/// The model's own latency in the t-11354 scenarios: every answer is held
/// this long, so "answered" is measured against a model that takes time.
const TALK_LATENCY_MS: u64 = 300;

/// How long the person reads the main's reply before asking. Long enough that
/// whatever the main does next after that reply is under way — on 2026-09-27
/// the person's words met a poll already running, not one still being
/// written (a call still being written is abandoned for the words at once).
const TALK_ASK_AFTER: Duration = Duration::from_secs(2);

/// The last message of one recorded request, as sent.
fn last_message(row: &e2e::measure::Recorded) -> String {
    serde_json::from_str::<serde_json::Value>(&row.body)
        .ok()
        .and_then(|body| {
            body.get("messages")
                .and_then(serde_json::Value::as_array)
                .and_then(|messages| messages.last())
                .map(serde_json::Value::to_string)
        })
        .unwrap_or_default()
}

/// One t-11354 session up to the moment the person asks: the main has handed
/// its task to a background agent and replied with what it awaits. Returns
/// the run and the screen offset of that reply.
fn talk_session(layout: &Layout, service: &e2e::measure::MeasureService) -> (PtyRun, usize) {
    let mut run = pty(layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{} build the board\r", e2e::measure::TALK_DELEGATE).as_bytes())
        .expect("send the task");
    let promised = run.wait_for(e2e::measure::TALK_PROMISE, TEST_TIMEOUT);
    (run, promised)
}

/// Talking to the main while its agent works (t-11354). On 2026-09-27 a
/// person could not reach the main for hours: the turn-end gate sent back the
/// reply that handed the work to background agents, and the main polled their
/// state with sleep loops that held every line typed at it. Here the main
/// hands a task to a background agent and replies with what it awaits; the
/// person asks, and is answered at once; the agent keeps working — every
/// step, one run — and its result reaches the main exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_person_is_answered_while_a_background_agent_works_and_its_result_lands_once() {
    let plan = e2e::measure::Plan {
        latency_ms: TALK_LATENCY_MS,
        child_steps: 5,
        child_sleep_secs: 3,
        ..e2e::measure::Plan::default()
    };
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start the talk provider");
    let (mut run, promised) = talk_session(&layout, &service);
    tokio::time::sleep(TALK_ASK_AFTER).await;

    let asked = Instant::now();
    run.send(format!("{} 1 현재 상황\r", e2e::measure::TALK_ASK).as_bytes())
        .expect("ask while the agent works");
    let answer = format!("{} 1", e2e::measure::TALK_ANSWER);
    let answered = run.wait_for_after(&answer, promised, TEST_TIMEOUT);
    let answered_in = asked.elapsed();
    eprintln!("[t-11354] typed → answered in {} ms", answered_in.as_millis());

    run.wait_for_after(e2e::measure::TALK_NOTED, answered, Duration::from_secs(60));
    let recorded = service.recorded().await;
    let _ = run.finish();

    let is_child = |row: &&e2e::measure::Recorded| row.opens_with(e2e::measure::TALK_CHILD);
    let child: Vec<&e2e::measure::Recorded> = recorded.iter().filter(is_child).collect();
    assert_eq!(
        child.len(),
        plan.child_steps + 1,
        "the agent took every step in one run — nothing cancelled or restarted it"
    );
    let asked_at = recorded
        .iter()
        .filter(|row| !is_child(row))
        .find(|row| last_message(row).contains(e2e::measure::TALK_ASK))
        .map(|row| row.at_ms)
        .expect("the person's words reached the main");
    assert!(
        child.iter().any(|row| row.at_ms > asked_at),
        "the agent was still working after the person was answered"
    );
    let delivered: Vec<String> = recorded
        .iter()
        .filter(|row| !is_child(row))
        .map(last_message)
        .filter(|last| last.contains(e2e::measure::TALK_CHILD_DONE))
        .collect();
    assert_eq!(delivered.len(), 1, "the agent's result reached the main once: {delivered:#?}");
    assert_eq!(
        delivered[0].matches(e2e::measure::TALK_CHILD_DONE).count(),
        1,
        "and once within that message"
    );
}

/// A model the person names in their own words runs the helper the main starts,
/// and the main stays on its own: the name is in place before the turn's first
/// request, so the spawn that request brings back already runs on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_helper_runs_on_the_model_the_person_named() {
    let plan = e2e::measure::Plan { child_steps: 1, child_sleep_secs: 0, ..e2e::measure::Plan::default() };
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start the talk provider");
    let args = ["--permission-mode", "danger-full-access", "--model", "opus"];
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{} build the board with sonnet\r", e2e::measure::TALK_DELEGATE).as_bytes())
        .expect("send the task");
    run.wait_for(e2e::measure::TALK_NOTED, TEST_TIMEOUT);
    let recorded = service.recorded().await;
    let _ = run.finish();

    let models = |of_child: bool| -> std::collections::BTreeSet<String> {
        recorded
            .iter()
            .filter(|row| row.opens_with(e2e::measure::TALK_CHILD) == of_child)
            .map(|row| {
                let body: serde_json::Value = serde_json::from_str(&row.body).expect("request body is JSON");
                body["model"].as_str().unwrap_or_default().to_string()
            })
            .collect()
    };
    let (child, main) = (models(true), models(false));
    assert!(!child.is_empty() && child.iter().all(|model| model.contains("sonnet")), "the helper: {child:?}");
    assert!(!main.is_empty() && main.iter().all(|model| model.contains("opus")), "the main: {main:?}");
}

/// Esc while the main's own tool runs and its background agent works
/// (t-11354): the pending line says the agents keep running, Esc sends the
/// person's words at once, and the agent is untouched — it takes every step
/// and its result still reaches the main, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_esc_sends_the_words_now_and_leaves_the_background_agent_running() {
    let plan = e2e::measure::Plan {
        latency_ms: TALK_LATENCY_MS,
        child_steps: 6,
        child_sleep_secs: 3,
        ..e2e::measure::Plan::default()
    };
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start the talk provider");
    let (mut run, promised) = talk_session(&layout, &service);
    tokio::time::sleep(TALK_ASK_AFTER).await;

    run.send(format!("{} run the check\r", e2e::measure::TALK_SLOW).as_bytes())
        .expect("ask for a foreground check");
    // The tool cell names its command once it runs.
    let running = run.wait_for_after("sleep 5", promised, TEST_TIMEOUT);
    run.send(format!("{} 2\r", e2e::measure::TALK_ASK).as_bytes())
        .expect("type while the check runs");
    let pending = run.wait_for_after(
        "to interrupt and send immediately — agents keep running",
        running,
        TEST_TIMEOUT,
    );
    run.send(b"\x1b").expect("Esc: send now");
    let answer = format!("{} 2", e2e::measure::TALK_ANSWER);
    let answered = run.wait_for_after(&answer, pending, TEST_TIMEOUT);
    run.wait_for_after(e2e::measure::TALK_NOTED, answered, Duration::from_secs(60));
    let recorded = service.recorded().await;
    let _ = run.finish();

    let is_child = |row: &&e2e::measure::Recorded| row.opens_with(e2e::measure::TALK_CHILD);
    assert_eq!(
        recorded.iter().filter(is_child).count(),
        plan.child_steps + 1,
        "Esc ended the main's turn only — the agent took every step in one run"
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|row| !is_child(row))
            .filter(|row| last_message(row).contains(e2e::measure::TALK_CHILD_DONE))
            .count(),
        1,
        "the agent's result reached the main once"
    );
}

/// The text of the tool result `tool_use_id` in one request's last message —
/// what the model was told its call came to.
fn tool_result_text(row: &e2e::measure::Recorded, tool_use_id: &str) -> Option<String> {
    let body: serde_json::Value = serde_json::from_str(&row.body).ok()?;
    let last = body.get("messages")?.as_array()?.last()?;
    let block = last.get("content")?.as_array()?.iter().find(|block| {
        block.get("type").and_then(serde_json::Value::as_str) == Some("tool_result")
            && block.get("tool_use_id").and_then(serde_json::Value::as_str) == Some(tool_use_id)
    })?;
    Some(match block.get("content")? {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    })
}

/// The main's requests whose last message carries `needle` — what reached it.
fn main_took(recorded: &[e2e::measure::Recorded], needle: &str) -> Vec<String> {
    recorded
        .iter()
        .filter(|row| !row.opens_with(e2e::measure::TALK_CHILD))
        .map(last_message)
        .filter(|last| last.contains(needle))
        .collect()
}

/// A helper's words to the main while it works (t-11459). Until now the pump
/// dropped them and the helper was told they were delivered. Here the main
/// hands a task to a background agent and goes idle; halfway through, the
/// agent sends it words and is told they were delivered — and the main takes
/// them exactly once, as a follow-up, before the agent's result lands once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_helpers_words_to_the_main_land_once_and_the_helper_is_told_so() {
    let plan = e2e::measure::Plan {
        latency_ms: TALK_LATENCY_MS,
        child_steps: 2,
        child_sleep_secs: 1,
        child_says_at: Some(1),
        ..e2e::measure::Plan::default()
    };
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start the talk provider");
    let (mut run, promised) = talk_session(&layout, &service);
    run.wait_for_after(e2e::measure::TALK_NOTED, promised, Duration::from_secs(60));
    let recorded = service.recorded().await;
    let _ = run.finish();

    let told = recorded
        .iter()
        .filter(|row| row.opens_with(e2e::measure::TALK_CHILD))
        .find_map(|row| tool_result_text(row, e2e::measure::TALK_SAYS_ID))
        .expect("the helper heard back from its SendMessage");
    assert!(
        told.contains("\"delivered\": true") || told.contains("\"delivered\":true"),
        "the helper was not told its words were delivered: {told}"
    );
    // What the main ended with is its whole conversation: the words are in it
    // exactly once, ahead of the result. (Not "in some request's last
    // message": the host may put a reminder of its own after the words that
    // opened a turn.)
    let conversation = recorded
        .iter()
        .rev()
        .find(|row| !row.opens_with(e2e::measure::TALK_CHILD))
        .map(e2e::measure::Recorded::messages_json)
        .expect("the main sent requests");
    assert_eq!(
        conversation.matches(e2e::measure::TALK_CHILD_SAYS).count(),
        1,
        "the main took the helper's words once: {conversation}"
    );
    assert_eq!(
        conversation.matches(e2e::measure::TALK_CHILD_DONE).count(),
        1,
        "the helper's result reached the main once: {conversation}"
    );
    let said = conversation.find(e2e::measure::TALK_CHILD_SAYS).unwrap_or(usize::MAX);
    let ended = conversation.find(e2e::measure::TALK_CHILD_DONE).unwrap_or(usize::MAX);
    assert!(said < ended, "the words reached the main after the result: {conversation}");
}

/// Esc on a blocking `Agent` call (t-11460). The call ends with the turn and
/// the helper keeps working — but its result never reached the main, because
/// only a wait that ran out its 20-minute window handed the helper over to
/// the background. Here the person stops the turn while the helper works: it
/// takes every step in one run, and its result lands in the main exactly once
/// as soon as it ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_esc_on_a_blocking_agent_call_keeps_the_helper_working_and_its_result_lands_once() {
    let plan = e2e::measure::Plan {
        latency_ms: TALK_LATENCY_MS,
        child_steps: 3,
        child_sleep_secs: 2,
        ..e2e::measure::Plan::default()
    };
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start the talk provider");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    let ready = run.wait_for(READY, TEST_TIMEOUT);
    // The person asks for the delegation in words: a small task handed to a
    // helper without that is refused and done inline.
    run.send(format!("{} delegate the board and wait for it\r", e2e::measure::TALK_WAIT).as_bytes())
        .expect("send the task");
    let asked = Instant::now();
    while !service
        .recorded()
        .await
        .iter()
        .any(|row| row.opens_with(e2e::measure::TALK_CHILD))
    {
        assert!(asked.elapsed() < TEST_TIMEOUT, "the blocking helper never started");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    run.send(b"\x1b").expect("Esc while the helper works");
    let stopped = run.wait_for_after("interrupted", ready, TEST_TIMEOUT);
    run.wait_for_after(e2e::measure::TALK_NOTED, stopped, Duration::from_secs(30));
    let recorded = service.recorded().await;
    let _ = run.finish();

    assert_eq!(
        recorded
            .iter()
            .filter(|row| row.opens_with(e2e::measure::TALK_CHILD))
            .count(),
        plan.child_steps + 1,
        "Esc ended the call only — the helper took every step in one run"
    );
    let delivered = main_took(&recorded, e2e::measure::TALK_CHILD_DONE);
    assert_eq!(delivered.len(), 1, "the helper's result reached the main once: {delivered:#?}");
    assert_eq!(
        delivered[0].matches(e2e::measure::TALK_CHILD_DONE).count(),
        1,
        "and once within that message"
    );
}

/// How many helpers [`errands_at_work`] has.
const ERRANDS: usize = 6;

/// A session whose turn waits for six helpers a skill brought, each in its one
/// call of `tool`.
async fn errands_at_work(layout: &Layout, tool: &str) -> (e2e::measure::MeasureService, StopSession) {
    let skill = layout.cwd.join(".zo/skills/errands");
    fs::create_dir_all(&skill).expect("the skill's folder");
    let errand = format!("---\ndescription: One errand\ntools: {tool}\n---\nRun it.\n");
    for (file, text) in [
        ("SKILL.md", "---\nname: errands\ndescription: Errands\n---\nRun them.\n"),
        ("errand.agent.md", errand.as_str()),
    ] {
        fs::write(skill.join(file), text).expect("the skill");
    }
    let service = e2e::measure::MeasureService::start(e2e::measure::Plan {
        children: ERRANDS,
        child_kind: "errand",
        child_sleep_secs: 20,
        ..e2e::measure::Plan::default()
    })
    .await
    .expect("start the errands' provider");
    let mut session = stop_session(layout, service.base_url()).await;
    session.run.send(b"R23_SPAWN delegate the errands\r").expect("send the errands");
    let asked = Instant::now();
    while helper_requests(&service.recorded().await, "R23_SLEEP") < ERRANDS {
        assert!(asked.elapsed() < TEST_TIMEOUT, "the six helpers never worked at once");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The list of running helpers is looked at once a second: by now it names them.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    (service, session)
}

/// Esc, and the turn it ends says it left nothing running: on the row it ends
/// on, and in the frame by which the window would hold the pane at work.
async fn esc_leaves_nothing_running(session: &mut StopSession, service: &e2e::measure::MeasureService) {
    session.run.send(b"\x1b").expect("Esc while they work");
    session.run.wait_for_history_row(strings::TURN_STOPPED_IN, TEST_TIMEOUT);
    let left = wait_for_state("the end of the stopped turn", TEST_TIMEOUT, session, service, || {
        let frames = session.frames.lock().unwrap();
        let end = frames.iter().find(|frame| frame["type"] == "turn" && frame["outcome"] == "cancelled")?;
        Some(end["background"].clone())
    })
    .await;
    let row = history_rows_raw(&session.run.snapshot_output())
        .iter()
        .map(|row| String::from_utf8_lossy(row).into_owned())
        .find(|row| row.contains(strings::TURN_STOPPED_IN))
        .expect("the row the turn ends on");
    assert!(!row.contains(strings::STILL_RUNNING), "{row}");
    assert!(left.is_null(), "the window hears of {left} still at work");
}

/// Esc on the helpers a skill brought. They do what the conversation would have
/// done itself, so the one key ends all six, and none of their results opens a
/// turn later. Any other helper goes on: the test above.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_esc_ends_every_helper_a_skill_brought_and_no_result_opens_a_turn() {
    let layout = Layout::new();
    let (service, mut session) = errands_at_work(&layout, "Bash").await;

    esc_leaves_nothing_running(&mut session, &service).await;
    let stopped = session.run.output_len();
    // Esc ends the command each was in, so one that went on would ask at once.
    tokio::time::sleep(Duration::from_secs(2)).await;
    session.run.send(b"what now?\r").expect("the person's next words");
    session.run.wait_for_after(e2e::measure::TURN_SETTLED, stopped, TEST_TIMEOUT);
    let recorded = service.recorded().await;
    let _ = session.run.finish();
    session.watcher.abort();

    assert_eq!(helper_requests(&recorded, "R23_SLEEP"), ERRANDS, "a helper went on after Esc");
    let conversation = recorded
        .iter()
        .rev()
        .find(|row| !row.opens_with("R23_SLEEP"))
        .map(e2e::measure::Recorded::messages_json)
        .expect("the conversation asked");
    assert!(conversation.contains("what now?"), "{conversation}");
    assert!(
        !conversation.contains(e2e::measure::HELPER_NOTICE_HEAD),
        "a helper's result opened a turn of its own: {conversation}"
    );
}

/// A helper that was told to stop and is still in its last program is no work
/// the turn left, though its record says `running` until the program is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_stopped_turn_does_not_count_helpers_that_are_in_their_last_program() {
    let layout = Layout::new();
    let (service, mut session) = errands_at_work(&layout, "REPL").await;

    esc_leaves_nothing_running(&mut session, &service).await;

    fs::write(layout.cwd.join(e2e::measure::PROGRAMS_OVER), "").expect("end the programs");
    let _ = session.run.finish();
    session.watcher.abort();
}

/// The channel method the window stops ONE helper by id with (t-16031), as zo's
/// catalog row spells it (`AgentVoice::helper_stop`).
const HELPER_STOP: &str = "helper.stop";
/// The key an answer names the words of a person's stop by.
const STOPPED_BY_PERSON: &str = "stopped_by_person";
/// The words that key stands for — what the stop leaves in the record and what
/// the parent's notice says — read from the table
/// (`tools::StopReason::StoppedByPerson`), not copied out of it.
const STOPPED_BY_PERSON_WORDS: &str = tools::StopReason::StoppedByPerson.words();

/// The token the two-helper sessions' channel is opened with: an interactive
/// session generates one of its own when none is given, and refuses a caller
/// without it.
const HELPER_STOP_TOKEN: &str = "helper-stop-token";

/// The frames one connection to the channel has seen, newest last.
type Frames = std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>;

/// Follow the channel's frames on a connection of their own, so the caller's
/// requests never queue behind a stream.
async fn watch_frames(
    address: &std::path::Path,
    session: &str,
) -> (Frames, tokio::task::JoinHandle<()>) {
    let frames = Frames::default();
    let sink = Frames::clone(&frames);
    let mut watcher = connect_to_addr_file(address, HELPER_STOP_TOKEN).await;
    watcher.subscribe(session, true).await.expect("subscribe the watcher");
    let reader = tokio::spawn(async move {
        while let Ok(Some(incoming)) = watcher.next_incoming().await {
            if let zerocode_harness::Incoming::Frame(frame) = incoming {
                sink.lock().unwrap().push(frame);
            }
        }
    });
    (frames, reader)
}

/// The id of the helper whose label carries `word`, read off any roster the
/// channel has published: a short helper may already have left the newest one
/// by the time the caller looks.
fn helper_named(frames: &Frames, word: &str) -> Option<String> {
    let frames = frames.lock().unwrap();
    frames
        .iter()
        .filter(|frame| frame["type"] == "subagents")
        .flat_map(|frame| frame["running"].as_array().into_iter().flatten())
        .find(|row| row["label"].as_str().is_some_and(|label| label.contains(word)))
        .and_then(|row| row["id"].as_str().map(str::to_string))
}

/// Whether the helper `id` has started a tool step, read off any roster the
/// channel has published (`tool_calls` counts the calls it has begun). A model
/// message streams its prose before its tool call, so a helper that is seen in
/// a step has already put its prose into its work so far — what a stop of it
/// carries to the main. Being on the roster says only that it was spawned.
fn helper_in_a_step(frames: &Frames, id: &str) -> bool {
    let frames = frames.lock().unwrap();
    frames
        .iter()
        .filter(|frame| frame["type"] == "subagents")
        .flat_map(|frame| frame["running"].as_array().into_iter().flatten())
        .any(|row| row["id"] == id && row["tool_calls"].as_u64().is_some_and(|calls| calls > 0))
}

/// The turn the parent has open now: the newest `turn` frame is a start.
fn open_turn(frames: &Frames) -> Option<u64> {
    let frames = frames.lock().unwrap();
    let newest = frames.iter().rev().find(|frame| frame["type"] == "turn")?;
    (newest["phase"] == "start").then(|| newest["turn_id"].as_u64()).flatten()
}

/// How a turn ended, once it has: the outcome its `end` frame carries.
fn turn_outcome(frames: &Frames, turn_id: u64) -> Option<String> {
    let frames = frames.lock().unwrap();
    frames
        .iter()
        .find(|frame| {
            frame["type"] == "turn" && frame["turn_id"] == turn_id && frame["phase"] == "end"
        })
        .and_then(|frame| frame["outcome"].as_str().map(str::to_string))
}

/// Every turn any frame says was cancelled.
fn cancelled_turns(frames: &Frames) -> Vec<u64> {
    frames
        .lock()
        .unwrap()
        .iter()
        .filter(|frame| frame["type"] == "turn" && frame["outcome"] == "cancelled")
        .filter_map(|frame| frame["turn_id"].as_u64())
        .collect()
}

/// Both helpers seen on a roster and a turn open — the moment the scenario
/// stands ready: `(first helper's id, second helper's id, the open turn)`.
fn scenario_ready(frames: &Frames) -> Option<(String, String, u64)> {
    let alpha = helper_named(frames, "alpha")?;
    let beta = helper_named(frames, "beta")?;
    Some((alpha, beta, open_turn(frames)?))
}

/// What the channel, the provider and the screen have shown so far, for the
/// message of a wait that ran out: without it a scenario that never started
/// and one that started and went wrong read the same.
async fn describe_scenario(
    stopping: &StopSession,
    service: &e2e::measure::MeasureService,
) -> String {
    let (turns, rosters) = {
        let frames = stopping.frames.lock().unwrap();
        let turns: Vec<String> = frames
            .iter()
            .filter(|frame| frame["type"] == "turn")
            .map(|frame| format!("{}#{} {}", frame["phase"], frame["turn_id"], frame["outcome"]))
            .collect();
        let rosters: Vec<String> = frames
            .iter()
            .filter(|frame| frame["type"] == "subagents")
            .map(|frame| {
                frame["running"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["label"].as_str())
                    .collect::<Vec<_>>()
                    .join("+")
            })
            .collect();
        (turns, rosters)
    };
    let recorded = service.recorded().await;
    let asked: Vec<String> = recorded
        .iter()
        .map(|row| {
            let last: String = last_message(row).chars().take(90).collect();
            format!("[{} messages] {last}", row.message_count())
        })
        .collect();
    let mut screen = Screen::new(40);
    screen.feed(&stopping.run.snapshot_output());
    let visible: Vec<String> = screen.visible().into_iter().filter(|row| !row.trim().is_empty()).collect();
    format!("turn frames {turns:?}; roster frames {rosters:?}; the provider saw {} request(s) {asked:#?}; the screen: {visible:#?}", recorded.len())
}

/// Poll `probe` until it finds something, or fail describing the scenario.
async fn wait_for_state<T>(
    what: &str,
    timeout: Duration,
    stopping: &StopSession,
    service: &e2e::measure::MeasureService,
    mut probe: impl FnMut() -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "{what} was not seen within {timeout:?}: {}",
            describe_scenario(stopping, service).await
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The main's conversation as of its newest request (a helper's own requests
/// open with its brief, not with the person's words).
fn main_conversation(recorded: &[e2e::measure::Recorded]) -> Option<String> {
    recorded
        .iter()
        .rev()
        .find(|row| {
            !row.opens_with(e2e::measure::HSTOP_ALPHA) && !row.opens_with(e2e::measure::HSTOP_BETA)
        })
        .map(e2e::measure::Recorded::messages_json)
}

/// How many requests one helper has sent the provider.
fn helper_requests(recorded: &[e2e::measure::Recorded], marker: &str) -> usize {
    recorded.iter().filter(|row| row.opens_with(marker)).count()
}

/// A session with the events channel open, on the two-helper provider.
struct StopSession {
    run: PtyRun,
    client: Client,
    session: String,
    frames: Frames,
    watcher: tokio::task::JoinHandle<()>,
}

async fn stop_session(layout: &Layout, base_url: &str) -> StopSession {
    let address = layout.root.path().join("helper-stop.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        base_url,
        &interactive_args(),
        &[("ZO_EVENTS_ADDR_FILE", &address_text), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session = info["id"].as_str().expect("the channel names its session").to_string();
    let (frames, watcher) = watch_frames(&address, &session).await;
    StopSession { run, client, session, frames, watcher }
}

/// A window may start a worker on its briefing instead of typing it: the words
/// stand in a file, zo says them as the person's and begins by itself, and a
/// window that subscribes after that is told that the turn runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_screen_started_on_a_prompt_file_begins_by_itself_and_tells_a_late_window() {
    const BRIEFING: &str = "Tidy the shelf before noon";
    let layout = Layout::new();
    let plan = e2e::measure::Plan { latency_ms: 4_000, ..e2e::measure::Plan::default() };
    let service = e2e::measure::MeasureService::start(plan).await.expect("start the provider");
    let briefing = layout.root.path().join("briefing.md");
    fs::write(&briefing, BRIEFING).expect("write the briefing");
    let briefing_text = briefing.to_string_lossy().into_owned();
    let address = layout.root.path().join("late.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut args: Vec<&str> = interactive_args().to_vec();
    args.extend(["--prompt-file", briefing_text.as_str()]);
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("ZO_EVENTS_ADDR_FILE", &address_text), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)],
    )
    .expect("spawn zo in PTY");
    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    // Nobody types: the words stand on the screen and their turn runs. Only
    // now does the window subscribe, while the model is still awaited.
    run.wait_for_screen(BRIEFING, 40, TEST_TIMEOUT);
    run.wait_for_screen("esc stop", 40, TEST_TIMEOUT);
    let joined = client.subscribe(info["id"].as_str().expect("a session"), true).await.expect("subscribe");
    let turn = joined["history"].as_array().into_iter().flatten().find(|frame| frame["type"] == "turn");
    assert_eq!(turn.map(|frame| &frame["phase"]), Some(&serde_json::json!("start")), "{joined}");
    run.wait_for(e2e::measure::TURN_SETTLED, TEST_TIMEOUT);
    let _ = run.finish();
    let recorded = service.recorded().await;
    let first = recorded.first().expect("the briefing opened a request").messages_json();
    assert_eq!(first.matches(BRIEFING).count(), 1, "the model was given the briefing once: {first}");
}

/// The person stops ONE inline helper by id over the channel (t-16031): the
/// helper stops and its work so far reaches the main under the words of a
/// person's stop; the other helper runs on and finishes; the main's own turn
/// is never cancelled. The answer names the outcome and the key of the words
/// it left in the record. The window's button builds on exactly this.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // one ordered scenario: two helpers, one stop, the main's whole conversation — split, it loses its order
async fn e2e_the_person_stops_one_helper_by_id_and_the_parent_and_the_other_helper_go_on() {
    use zerocode_harness::HarnessError;

    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(e2e::measure::Plan::default())
        .await
        .expect("start the two-helper provider");
    let mut stopping = stop_session(&layout, service.base_url()).await;
    // The person asks for the delegation in words.
    stopping
        .run
        .send(
            format!(
                "{} delegate two checks to two helpers and do a step of your own meanwhile\r",
                e2e::measure::HSTOP_GO
            )
            .as_bytes(),
        )
        .expect("send the task");

    // Both helpers have been running, and the main is busy with its own step.
    let (alpha, beta, turn) = wait_for_state(
        "both helpers on the roster under an open turn",
        Duration::from_secs(30),
        &stopping,
        &service,
        || scenario_ready(&stopping.frames),
    )
    .await;
    // The stop is the person's, aimed at work in progress: wait until the first
    // helper has begun its long step (its prose is then in its work so far)
    // rather than racing its first response under load (t-22035). The main is
    // still busy: its own step runs ten seconds.
    wait_for_state(
        "the first helper in its long step",
        Duration::from_secs(30),
        &stopping,
        &service,
        || helper_in_a_step(&stopping.frames, &alpha).then_some(()),
    )
    .await;
    assert_eq!(
        open_turn(&stopping.frames),
        Some(turn),
        "the main's turn ended before the first helper went into its step"
    );
    let session = stopping.session.clone();

    // Another session's id is refused, and stops nothing.
    let refused = stopping
        .client
        .call(HELPER_STOP, serde_json::json!({"id": "someone-elses-session", "agent_id": alpha}))
        .await
        .expect_err("a stop that names another session");
    assert!(matches!(refused, HarnessError::Rpc { code: -32000, .. }), "{refused}");

    // The person's stop of the first helper: its answer is the whole contract.
    let stopped = stopping
        .client
        .call(HELPER_STOP, serde_json::json!({"id": session, "agent_id": alpha}))
        .await
        .expect("helper.stop of the first helper");
    assert_eq!(
        stopped,
        serde_json::json!({"status": "stopped", "agent_id": alpha, "record_key": STOPPED_BY_PERSON}),
        "the wrong-session call stopped nothing, and this one answers the contract"
    );
    assert_eq!(
        open_turn(&stopping.frames),
        Some(turn),
        "the stop left the main's own turn open"
    );

    // The main's turn finishes on its own, the second helper finishes, and both
    // notices reach the main.
    let outcome = wait_for_state(
        "the main's turn to end",
        Duration::from_secs(60),
        &stopping,
        &service,
        || turn_outcome(&stopping.frames, turn),
    )
    .await;
    assert_eq!(outcome, "completed", "the stop cancelled the main's turn");
    let deadline = Instant::now() + Duration::from_secs(60);
    let conversation = loop {
        let conversation = main_conversation(&service.recorded().await).unwrap_or_default();
        if conversation.contains(e2e::measure::HSTOP_BETA_DONE)
            && conversation.contains(STOPPED_BY_PERSON_WORDS)
        {
            break conversation;
        }
        assert!(
            Instant::now() < deadline,
            "the main never received both notices: {conversation}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(conversation.contains(&alpha), "the notice names the stopped helper: {conversation}");
    assert!(
        conversation.contains(e2e::measure::HSTOP_ALPHA_PARTIAL),
        "the stopped helper's work so far did not reach the main: {conversation}"
    );
    assert!(
        !conversation.contains(e2e::measure::HSTOP_ALPHA_DONE),
        "the stopped helper went on to finish: {conversation}"
    );
    let recorded = service.recorded().await;
    assert_eq!(
        helper_requests(&recorded, e2e::measure::HSTOP_ALPHA),
        1,
        "the stopped helper asked the provider again after it was stopped"
    );
    assert_eq!(
        helper_requests(&recorded, e2e::measure::HSTOP_BETA),
        2,
        "the other helper did not take its step and finish"
    );
    assert!(cancelled_turns(&stopping.frames).is_empty(), "a turn was cancelled");

    // A helper that has finished, or was already stopped, answers
    // `already_finished`, records nothing, and sends the main nothing more.
    let before = recorded.len();
    for finished in [&alpha, &beta] {
        let again = stopping
            .client
            .call(HELPER_STOP, serde_json::json!({"id": session, "agent_id": finished}))
            .await
            .expect("helper.stop of a finished helper");
        assert_eq!(
            again,
            serde_json::json!({"status": "already_finished", "agent_id": finished, "record_key": null}),
        );
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        service.recorded().await.len(),
        before,
        "a repeated stop reached the provider or the main"
    );
    stopping.watcher.abort();
    let _ = stopping.run.finish();
}

/// The refusals of `helper.stop` (t-16031), on a session with nothing running:
/// another session's id is refused by name, a call without a helper is an
/// invalid request, and an id nobody owns answers `not_found` with nothing
/// recorded. None of them touches the session's turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_helper_stop_refuses_another_session_and_names_a_helper_nobody_owns() {
    use zerocode_harness::HarnessError;

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("nothing is running")
        .await
        .expect("start the script");
    let mut stopping = stop_session(&layout, service.base_url()).await;
    let session = stopping.session.clone();

    let stranger = stopping
        .client
        .call(HELPER_STOP, serde_json::json!({"id": "someone-elses-session", "agent_id": "agent-1"}))
        .await
        .expect_err("a stop that names another session");
    assert!(matches!(stranger, HarnessError::Rpc { code: -32000, .. }), "{stranger}");
    let bare = stopping
        .client
        .call(HELPER_STOP, serde_json::json!({"id": session}))
        .await
        .expect_err("a stop that names no helper");
    assert!(matches!(bare, HarnessError::Rpc { code: -32602, .. }), "{bare}");
    let unknown = stopping
        .client
        .call(HELPER_STOP, serde_json::json!({"id": session, "agent_id": "agent-nobody-owns"}))
        .await
        .expect("helper.stop of an id nobody owns");
    assert_eq!(
        unknown,
        serde_json::json!({"status": "not_found", "agent_id": "agent-nobody-owns", "record_key": null}),
    );
    assert!(cancelled_turns(&stopping.frames).is_empty(), "a refusal cancelled a turn");
    assert!(open_turn(&stopping.frames).is_none(), "a refusal opened a turn");
    stopping.watcher.abort();
    let _ = stopping.run.finish();
}

/// The number the brief asks for: from the moment the person types to the
/// moment the main's answer is on screen, p50 and p95 over fresh sessions,
/// against a model that takes `TALK_LATENCY_MS` to answer. Run against any
/// build with `ZO_E2E_BIN` to put the before and after side by side.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement, not a contract"]
async fn t11354_talk_while_an_agent_works_latency() {
    let samples = measure_env("TALK_SAMPLES", 5_usize);
    let ask_after = Duration::from_millis(measure_env(
        "TALK_ASK_AFTER_MS",
        u64::try_from(TALK_ASK_AFTER.as_millis()).unwrap_or(u64::MAX),
    ));
    let plan = e2e::measure::Plan {
        latency_ms: measure_env("TALK_LATENCY_MS", TALK_LATENCY_MS),
        child_steps: 30,
        child_sleep_secs: 4,
        ..e2e::measure::Plan::default()
    };
    let mut took = Vec::with_capacity(samples);
    for sample in 1..=samples {
        let layout = Layout::new();
        let service = e2e::measure::MeasureService::start(plan)
            .await
            .expect("start the talk provider");
        let (mut run, promised) = talk_session(&layout, &service);
        tokio::time::sleep(ask_after).await;
        let asked = Instant::now();
        run.send(format!("{} {sample}\r", e2e::measure::TALK_ASK).as_bytes())
            .expect("ask");
        run.wait_for_after(
            &format!("{} {sample}", e2e::measure::TALK_ANSWER),
            promised,
            Duration::from_secs(e2e::measure::TALK_POLL_SECS * 2),
        );
        took.push(asked.elapsed());
        let _ = run.finish();
    }
    took.sort_unstable();
    let at = |percent: usize| took[(took.len() * percent).div_ceil(100).max(1) - 1];
    eprintln!(
        "[t-11354-talk] samples={samples} model_latency={}ms asked_after={}ms → p50={}ms p95={}ms all={:?}",
        plan.latency_ms,
        ask_after.as_millis(),
        at(50).as_millis(),
        at(95).as_millis(),
        took.iter().map(Duration::as_millis).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_table_answer_is_held_until_the_final_commit() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text(TABLE_ANSWER)
        .await
        .expect("start table script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Print the deterministic table exactly\r")
        .expect("send table prompt");
    run.wait_for_history_row("4444", TEST_TIMEOUT);
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let capture = run.finish();

    assert_history_golden(&capture, "table", "table answer", &layout);
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 1, "unexpected requests: {requests:#?}");
}

/// Repaint cost of one turn, measured on today's bytes.
///
/// Not a contract — a MEASUREMENT, so it is `#[ignore]`d and prints instead of
/// asserting. It exists because the archived zo captures are days old and this
/// repo has already been fooled once by reading a stale one as a live defect
/// (the bare-truecolor SGR).
///
/// Run it against either scenario:
///
/// ```text
/// MEASURE=table cargo test -p zo-ide --test e2e_hermetic repaint_cost -- --ignored --nocapture
/// MEASURE=slow  cargo test -p zo-ide --test e2e_hermetic repaint_cost -- --ignored --nocapture
/// MEASURE=table-big cargo test -p zo-ide --test e2e_hermetic repaint_cost -- --ignored --nocapture
/// ```
///
/// **Read two sizes, never one.** A single capture cannot separate a turn's
/// fixed cost — the boot banner, and the composer echoing every character of
/// the typed prompt — from what one more line of output costs. Dividing total
/// bytes by committed lines blames the streaming for the fixed part, and the
/// smaller the answer the louder that lie gets:
///
/// ```text
/// MEASURE=table      19 lines   21,639 bytes   1,139 B/line   6.10 EL/line
/// MEASURE=table-big  83 lines   27,831 bytes     335 B/line   2.43 EL/line
/// marginal                       6,192 / 64        97 B/line   1.34 EL/line
/// ```
///
/// That is the correction to `docs/captures/frame-diff-r9.md`, which read the
/// 19-line capture against codex's 54-line one and concluded zo repaints twice
/// per line. At comparable output size zo is **cheaper on both axes** than
/// codex's own table capture (734 B/line, 3.06 EL/line), and codex's captures
/// spread 734–3,389 B/line among themselves — the ratio is a property of how
/// much the answer said, not of the renderer.
///
/// EL per FRAME is no better: zo batches more work into fewer frames (83 lines
/// and 19 lines both took 49), so it *rises* as the renderer does better.
/// `docs/captures/frame-diff-r10.md` carries the full re-measurement.
/// One measurement scenario: the scripted answer, the prompt to type, and the
/// text whose arrival means the turn finished.
async fn repaint_scenario(which: &str) -> (ScriptedAnthropicService, &'static str, &'static str) {
    match which {
        "table-big" => (
            ScriptedAnthropicService::text(TABLE_ANSWER_BIG)
                .await
                .expect("big table"),
            "Print the deterministic table exactly",
            "lamed",
        ),
        "slow" => (
            ScriptedAnthropicService::slow_tool("### Done\n\n- slow finished\n")
                .await
                .expect("slow"),
            "Run the slow command",
            "slow finished",
        ),
        _ => (
            ScriptedAnthropicService::text(TABLE_ANSWER)
                .await
                .expect("table"),
            "Print the deterministic table exactly",
            "delta",
        ),
    }
}

#[ignore = "measurement, not a contract"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repaint_cost() {
    let layout = Layout::new();
    let which = std::env::var("MEASURE").unwrap_or_else(|_| "table".to_string());
    let (service, prompt, marker) = repaint_scenario(&which).await;
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    let mut line = prompt.as_bytes().to_vec();
    line.push(b'\r');
    run.send(&line).expect("send");
    run.wait_for(marker, TEST_TIMEOUT);
    let capture = run.finish();

    let needle = b"\r\n\x1b[39;49m\x1b[K";
    let hist = capture.windows(needle.len()).filter(|w| *w == needle).count();
    let el = capture.windows(3).filter(|w| *w == b"\x1b[K").count();
    let frames = capture.windows(8).filter(|w| *w == b"\x1b[?2026h").count();
    // Ratios in hundredths, kept integer: these are counts of escape
    // sequences, and a float here buys nothing but a clippy exemption.
    let per = |numerator: usize, denominator: usize| {
        let denominator = denominator.max(1);
        format!("{}.{:02}", numerator / denominator, numerator * 100 / denominator % 100)
    };
    eprintln!(
        "[{which}] bytes={} committed_lines={hist} EL={el} frames={frames} \
         EL/line={} EL/frame={}",
        capture.len(),
        per(el, hist),
        per(el, frames)
    );

    // Where the repaints land. A CUP followed by the viewport payload
    // (`ESC[0m ESC[K`) is one repainted row, so the histogram says which part
    // of the screen is doing the work.
    let text = String::from_utf8_lossy(&capture);
    let mut rows: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    let mut rest = text.as_ref();
    while let Some(at) = rest.find("\u{1b}[") {
        let after = &rest[at + 2..];
        if let Some(end) = after.find('H') {
            if let Some((row, _)) = after[..end].split_once(';') {
                if let Ok(row) = row.parse::<u32>() {
                    if after[end + 1..].starts_with("\u{1b}[0m\u{1b}[K") {
                        *rows.entry(row).or_default() += 1;
                    }
                }
            }
        }
        rest = &rest[at + 2..];
    }
    eprintln!("[{which}] repainted rows: {rows:?}");

    if std::env::var("MEASURE_ROW").is_ok() {
        let hottest = rows.iter().max_by_key(|(_, count)| **count).map(|(row, _)| *row);
        if let Some(hot) = hottest {
            let mut payloads: Vec<String> = Vec::new();
            let mut rest = text.as_ref();
            while let Some(at) = rest.find("\u{1b}[") {
                let after = &rest[at + 2..];
                if let Some(end) = after.find('H') {
                    if let Some((row, _)) = after[..end].split_once(';') {
                        if row.parse::<u32>() == Ok(hot) {
                            let body = &after[end + 1..];
                            if body.starts_with("\u{1b}[0m\u{1b}[K") {
                                let cut = body[2..]
                                    .find("\u{1b}[")
                                    .map_or(body.len(), |next| next + 2);
                                let mut piece = body[..cut.min(body.len())].to_string();
                                if let Some(stop) = piece.find("\u{1b}[?25") {
                                    piece.truncate(stop);
                                }
                                payloads.push(piece.replace('\u{1b}', "^"));
                            }
                        }
                    }
                }
                rest = &rest[at + 2..];
            }
            eprintln!("[{which}] row {hot}: {} repaints", payloads.len());
            let mut previous: Option<&String> = None;
            let mut shown = 0;
            for payload in &payloads {
                if previous.is_some_and(|old| old == payload) {
                    eprintln!("   IDENTICAL repaint (the dirty check should have skipped this)");
                } else if shown < 6 {
                    eprintln!("   {}", &payload[..payload.len().min(150)]);
                    shown += 1;
                }
                previous = Some(payload);
            }
        }
    }
}

/// Does a long session grow without bound?
///
/// The claim this repo needs to be able to make is "usable for hours", and the
/// honest test of it is a real process under a real terminal answering turn
/// after turn while its resident set is sampled. A unit test cannot see the
/// allocator's high-water mark; `ps` can.
///
/// Measurement, not a contract — `#[ignore]`d, prints, asserts only the shape
/// that would make the numbers meaningless (a child that died mid-run).
///
/// ```text
/// cargo test -p zo-ide --test e2e_hermetic long_session_rss -- --ignored --nocapture
/// ```
#[ignore = "measurement, not a contract"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn long_session_rss() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text(TABLE_ANSWER)
        .await
        .expect("table script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);

    let mut samples = Vec::new();
    for turn in 1..=12u32 {
        run.send(b"Print the deterministic table exactly\r").expect("send");
        run.wait_for("delta", TEST_TIMEOUT);
        let rss = run.rss_kib().expect("the child is still alive");
        samples.push(rss);
        eprintln!("turn {turn:2}: rss={rss} KiB");
    }
    // The average hides the shape. What decides "usable for hours" is whether
    // the curve FLATTENS: early growth is warm-up (allocator arenas, lazily
    // built caches), and a leak keeps the late half rising at the early rate.
    let half = samples.len() / 2;
    let early = samples[half].saturating_sub(samples[0]);
    let late = samples[samples.len() - 1].saturating_sub(samples[half]);
    eprintln!(
        "RSS {} -> {} KiB over {} turns · first half +{early} KiB · second half +{late} KiB",
        samples[0],
        samples[samples.len() - 1],
        samples.len()
    );
    let _ = run.finish();
}

/// The model menu speaks the language the environment names
/// (`ModelMenu::new`); a scenario that reads its words pins English.
const ENGLISH_MENU: (&str, &str) = ("LC_ALL", "en_US.UTF-8");
/// The model menu's title as `/model` opens it on the lead role
/// (`ModelMenu::refresh`); the scope that follows it depends on the session.
const MODEL_MENU_TITLE: &str = "Lead  ·  Save:";
/// The words the menu's footer ends on at the suite's 120 columns
/// (`ModelMenu::resize`).
const MODEL_MENU_FOOTER_END: &str = "Esc cancel";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_model_picker_opens_and_esc_returns_to_the_composer() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start picker provider");
    let args = interactive_args();
    let mut run = pty_with_env(&layout, service.base_url(), &args, &[ENGLISH_MENU]);

    run.wait_for(READY, TEST_TIMEOUT);
    let painted = Instant::now();
    run.send(b"/model\r").expect("open model picker");
    run.wait_for_screen(MODEL_MENU_TITLE, 40, TEST_TIMEOUT);
    run.wait_for_screen("(current)", 40, TEST_TIMEOUT);
    run.wait_for(MODEL_MENU_FOOTER_END, TEST_TIMEOUT);
    let capture = run.snapshot_output();
    std::thread::sleep(LATE_OSC_WINDOW.saturating_sub(painted.elapsed()));
    let close_at = run.output_len();
    run.send(b"\x1b").expect("close model picker");
    run.wait_for_after(READY, close_at, TEST_TIMEOUT);
    let _ = run.finish();

    assert_block_golden(
        &capture,
        "model-picker",
        "model picker",
        &layout,
        MODEL_MENU_TITLE.as_bytes(),
        MODEL_MENU_FOOTER_END.as_bytes(),
    );
    assert_eq!(service.request_bodies().await.len(), 0);
}

/// The inline viewport may use three blank rows between the submitted slash
/// cell and the composer (one cell tail plus the bottom-pane top padding).
/// Anything larger is unused screen, not UI chrome.
const MAX_INLINE_BLANK_ROWS: usize = 3;

/// Replay a capture around the same row growth the PTY underwent. The final
/// row must be the footer: locating a cursor near the bottom is weaker because
/// a later frame can still leave the visible footer parked above blank rows.
fn assert_footer_on_last_row_after_grow(capture: &[u8], grow_at: usize, scenario: &str) {
    let grow_at = grow_at.min(capture.len());
    let mut screen = Screen::new(40);
    screen.feed(&capture[..grow_at]);
    screen.resize(60);
    screen.feed(&capture[grow_at..]);
    let visible = screen.visible();
    if let Ok(path) = std::env::var("ZO_E2E_DUMP") {
        fs::write(format!("{path}.bin"), capture).expect("dump grow capture");
        fs::write(format!("{path}.screen.txt"), visible.join("\n"))
            .expect("dump settled grow screen");
    }
    let footer_row = footer_last_row(&visible)
        .unwrap_or_else(|| panic!("{scenario}: no footer on the settled screen: {visible:#?}"));
    assert_eq!(
        footer_row,
        visible.len() - 1,
        "{scenario}: footer stopped on row {} of {}; blank rows below it: {visible:#?}",
        footer_row + 1,
        visible.len(),
    );
}

fn growing_pty(layout: &Layout, base_url: &str, cursor_row: u16) -> PtyRun {
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling_sized(
        40,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        base_url,
        &args,
        &[],
    )
    .expect("spawn growing PTY");
    // Queue the DSR reply before crossterm asks. Zed may answer with the cursor
    // in the middle of its grid; that is the state the old grow rule preserved.
    run.send(format!("\x1b[{cursor_row};1R").as_bytes())
        .expect("answer cursor position query");
    run
}

fn wait_for_bottom_anchored_frame(run: &mut PtyRun, grow_at: usize) {
    const LAST_ROW_CUP: &[u8] = b"\x1b[60;1H";
    run.wait_until(grow_at, TEST_TIMEOUT, |bytes| {
        find_bytes(bytes, LAST_ROW_CUP)
            .is_some_and(|last_row| find_bytes(&bytes[last_row..], SYNC_END).is_some())
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_grow_during_a_live_spinner_pins_the_footer_to_the_last_row() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::slow_tool("### Done\n\n- settled\n")
        .await
        .expect("start slow-tool provider");
    let mut run = growing_pty(&layout, service.base_url(), 18);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the slow command\r").expect("send prompt");
    run.wait_for("sleep 3", TEST_TIMEOUT);

    let grow_at = run.output_len();
    run.resize(60, 120).expect("grow PTY");
    wait_for_bottom_anchored_frame(&mut run, grow_at);
    let capture = run.snapshot_output();
    run.kill9();
    let _ = run.finish();

    assert_footer_on_last_row_after_grow(&capture, grow_at, "live spinner grow");
}

/// The approved zo design's running footer in a real pane (t-95970 C1):
/// while a turn runs, a typed draft turns row two into what Enter and Tab do
/// to it, and a quiet row under it names the transcript keys — the footer's
/// last row. When the turn ends the draft waits, row two goes quiet and the
/// transcript row goes with the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_running_turn_footer_says_what_enter_and_tab_do() {
    const ROWS: u16 = 30;
    const DRAFT_HINTS: &str = "enter to add to this turn · tab to queue next turn";
    let layout = Layout::new();
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "### Done\n\n- slow work settled\n")
        .await
        .expect("start held-tool script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the held command\r").expect("send prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);
    run.wait_for_screen("esc stop · ctrl+b background · ctrl+o details · ctrl+t transcript · ? shortcuts", usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"\x0f").expect("expand live details");
    run.wait_for_screen("esc stop · ctrl+b background · ctrl+o fold · ctrl+t transcript · ? shortcuts", usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"also check the tests").expect("type a draft mid-turn");
    run.wait_for_screen(DRAFT_HINTS, usize::from(ROWS), TEST_TIMEOUT);
    let live = settled_screen(&run.snapshot_output(), ROWS).visible();
    let last = live.len() - 1;
    assert_eq!(
        live[last].trim_end(),
        format!("  {DRAFT_HINTS}"),
        "{live:#?}"
    );
    assert!(
        live[last - 2].contains('\u{2570}'),
        "the model row and hint row stand under the field: {live:#?}"
    );

    fs::write(hold.join("release"), "").expect("let the held command end");
    run.wait_for_history_row("slow work settled", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let idle = settled_screen(&run.snapshot_output(), ROWS).visible();
    let _ = run.finish();
    assert!(
        !idle.iter().any(|row| row.contains("enter to add")),
        "the running rows end with the turn: {idle:#?}"
    );
    assert!(idle.iter().any(|row| row.contains("also check the tests")), "the draft waits: {idle:#?}");
}

/// During work the footer reflects the view immediately. Switching views
/// must not add a row to the conversation, even during a deferred redraw.
const COMPACT_HINT: &str = "ctrl+o details";

fn assert_no_view_notices(transcript: &[String]) {
    for row in transcript {
        assert!(!row.contains("turns view ·") && !row.contains("full view ·"), "{row}");
    }
}

fn assert_drawn_again_when_the_turn_ended(capture: &[u8], rows: u16, answer: &str, scenario: &str) {
    let transcript = settled_screen(capture, rows).transcript();
    assert_no_view_notices(&transcript);
    assert_eq!(times_cleared(capture), 1, "{scenario}: redraw once at turn end");
    assert!(transcript.iter().any(|row| row.contains(answer)), "{scenario}: {transcript:#?}");
    assert!(transcript.iter().any(|row| row.starts_with('›')), "{scenario}: compact question after replay: {transcript:#?}");
}

/// The prompt given on the command line runs its turn before the idle loop
/// reads a key: ctrl+o during it draws the conversation again when it ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_o_during_the_command_lines_turn_draws_the_conversation_again_when_it_ends() {
    const ROWS: u16 = 40;
    const ANSWER: &str = "slow work settled";
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::slow_tool(format!("### Done\n\n- {ANSWER}\n"))
        .await
        .expect("start slow-tool provider");
    let [mode, permission] = interactive_args();
    let args = [mode, permission, "Run the slow command"];
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for("sleep 3", TEST_TIMEOUT);
    run.send(b"\x0f").expect("turn the view mid-turn");
    run.wait_for_screen(COMPACT_HINT, usize::from(ROWS), TEST_TIMEOUT);
    run.wait_for_history_row(ANSWER, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    // Read before `finish` types `/exit`: that key would draw it again.
    let capture = run.snapshot_output();
    let _ = run.finish();
    dump_capture(&capture, "ctrl-o-command-line-turn");
    assert_drawn_again_when_the_turn_ended(&capture, ROWS, ANSWER, "the command line's turn");
}

/// A background command's completion opens a turn of its own, with no key
/// behind it: ctrl+o during that turn draws the conversation again when it
/// ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_o_during_a_background_commands_follow_up_turn_draws_the_conversation_again_when_it_ends() {
    const ROWS: u16 = 40;
    const ANSWER: &str = "background work settled";
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::background_bash_with_followup_held(
        "sleep 3",
        Duration::from_secs(3),
        format!("### Done\n\n- {ANSWER}\n"),
    )
    .await
    .expect("start background bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the command in the background\r").expect("send prompt");
    // The turn that started the command ends, and the pane rests …
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    // … until the command's completion opens the follow-up turn, held for
    // its answer: ctrl+o lands in it.
    run.wait_for_screen("esc stop", usize::from(ROWS), TEST_TIMEOUT);
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view mid-turn");
    run.wait_for_screen(COMPACT_HINT, usize::from(ROWS), TEST_TIMEOUT);
    run.wait_until(toggled_at, TEST_TIMEOUT, |bytes| find_bytes(bytes, ANSWER.as_bytes()).is_some());
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    // Read before `finish` types `/exit`: that key would draw it again.
    let capture = run.snapshot_output();
    let _ = run.finish();
    dump_capture(&capture, "ctrl-o-follow-up-turn");
    assert_drawn_again_when_the_turn_ended(&capture, ROWS, ANSWER, "the follow-up turn");
}

/// The redraw's first write: the screen and its scrollback cleared
/// (`Painter::clear_terminal`).
const SCREEN_CLEARED: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[H";

fn times_cleared(bytes: &[u8]) -> usize {
    bytes.windows(SCREEN_CLEARED.len()).filter(|window| *window == SCREEN_CLEARED).count()
}

/// A failure, interruption or compaction result survives a redraw once,
/// even though switching views no longer appends a history row.
fn assert_said_once_under_the_redraw(capture: &[u8], rows: u16, toggled_at: usize, said: &str, scenario: &str) {
    let transcript = settled_screen(capture, rows).transcript();
    assert_no_view_notices(&transcript);
    let matching = transcript.iter().filter(|row| row.contains(said)).count();
    assert_eq!(matching, 1, "{scenario}: {transcript:#?}");
    let cleared = capture.windows(SCREEN_CLEARED.len()).rposition(|part| part == SCREEN_CLEARED).expect("redraw");
    let replay = settled_screen(&capture[cleared..], rows).transcript();
    assert!(replay.iter().any(|row| row.contains(said)), "{scenario}: notice after redraw: {replay:#?}");
    assert_eq!(times_cleared(&capture[toggled_at..]), 1, "{scenario}: one request draws the conversation again once");
}

/// A turn the view was turned in that then fails says why under the
/// conversation drawn again as it ends (t-167039). `turn ended: …` was said
/// just before the redraw, and a turn that ran no tool ends on no row of its
/// own: nothing on the screen said it had failed. The prompt queued behind it
/// runs as the next turn of the chain, which draws nothing again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_turn_that_fails_after_ctrl_o_says_why_under_the_conversation_drawn_again() {
    const ROWS: u16 = 40;
    const FAILED: &str = "turn ended:";
    const WHY: &str = "scripted first-turn failure";
    const ANSWER: &str = "the queued turn answered";
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::held_error_then_text(Duration::from_secs(8), format!("### Done\n\n- {ANSWER}\n"))
        .await
        .expect("start held-error script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Start the work\r").expect("send prompt");
    run.wait_for_screen("esc stop", usize::from(ROWS), TEST_TIMEOUT);
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view mid-turn");
    run.wait_for_screen(COMPACT_HINT, usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"then say what you found").expect("type the next prompt");
    run.wait_for_screen("tab to queue next turn", usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"\t").expect("queue it behind the turn");
    run.wait_until(toggled_at, Duration::from_secs(30), |after| find_bytes(after, ANSWER.as_bytes()).is_some());
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    // Read before `finish` types `/exit`: that key would draw it again.
    let capture = run.snapshot_output();
    let _ = run.finish();
    dump_capture(&capture, "ctrl-o-failed-turn");
    assert_said_once_under_the_redraw(&capture, ROWS, toggled_at, FAILED, "the failed turn");
    // The note wraps at the pane's width: its rows read as one line.
    let transcript = settled_screen(&capture, ROWS).transcript();
    let at = transcript.iter().position(|row| row.contains(FAILED)).unwrap_or_default();
    let said = std::iter::once(&transcript[at])
        .chain(transcript[at + 1..].iter().take_while(|row| row.starts_with("  ") && !row.trim().is_empty()))
        .flat_map(|row| row.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(said.contains(WHY), "the failed turn: the whole of why it ended: {transcript:#?}");
}

/// Esc in a turn the view was turned in says that the turn was stopped under
/// the conversation drawn again as it ends (t-167039): `interrupted` was said
/// as the turn wound down and went with the redraw, and a turn that ran no
/// tool ends on no row that says it was stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_turn_stopped_after_ctrl_o_says_so_under_the_conversation_drawn_again() {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::held_error_then_text(Duration::from_secs(10), "unused\n")
        .await
        .expect("start held-error script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Start the work\r").expect("send prompt");
    run.wait_for_screen("esc stop", usize::from(ROWS), TEST_TIMEOUT);
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view mid-turn");
    run.wait_for_screen(COMPACT_HINT, usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"\x1b").expect("press Esc");
    run.wait_until(toggled_at, TEST_TIMEOUT, |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    // Read before `finish` types `/exit`: that key would draw it again.
    let capture = run.snapshot_output();
    let _ = run.finish();
    dump_capture(&capture, "ctrl-o-stopped-turn");
    // The note's own row: `• ` and the word, as `cells::system_cell` draws it.
    assert_said_once_under_the_redraw(&capture, ROWS, toggled_at, "• interrupted", "the stopped turn");
}

/// `/compact` with the view turned while it worked says what it did under the
/// conversation drawn again as it ends (t-167039): its line was said just
/// before the redraw and went with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_compact_after_ctrl_o_says_what_it_did_under_the_conversation_drawn_again() {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    write_long_transcript(&layout, C10956_SESSION, C10956_EXCHANGES, C10956_LINES);
    let service = ScriptedAnthropicService::slow_summary("C10956 ok", C10956_PIECES, C10956_GAP)
        .await
        .expect("start the slow-summary provider");
    let args = ["--resume", C10956_SESSION, "--permission-mode", "danger-full-access"];
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(&format!("C10956 answer {}", C10956_EXCHANGES - 1), C10956_TIMEOUT);
    run.send(b"/compact\r").expect("run /compact");
    wait_for_summary_request(&service).await;
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view while it works");
    run.wait_for_screen(COMPACT_HINT, usize::from(ROWS), C10956_TIMEOUT);
    run.wait_until(toggled_at, C10956_TIMEOUT, |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(500), C10956_TIMEOUT);
    // Read before `finish` types `/exit`: that key would draw it again.
    let capture = run.snapshot_output();
    let _ = run.finish();
    dump_capture(&capture, "ctrl-o-compact");
    assert_said_once_under_the_redraw(&capture, ROWS, toggled_at, " removed · ", "/compact");
}

/// The line `/context` typed during a turn says until the turn ends.
const CONTEXT_WAITS: &str = "runs when this turn ends";

/// The rows of the `/context` breakdown in these sessions, title to last
/// (`ConversationRuntime::context_breakdown_report`), each `#` a figure. The
/// compaction window is not the model's, so the row naming it stands; no
/// reminder waits and no memory recall is set up, so neither of their rows
/// does; auto-compaction is on.
const CONTEXT_BREAKDOWN: [&str; 11] = [
    "Context",
    "  Window             # tokens",
    "  In use             # (#%)",
    "    System prompt    #",
    "    Messages         # · # messages",
    "  Compaction window  # tokens (ladder % of this; In use % of Window)",
    "  Ladder",
    "    Microcompact     # (#%)",
    "    Warn             # (#%)",
    "    Auto compact     # (#%)",
    "  Headroom           # until auto-compact",
];

/// `/context` typed while a held command keeps the turn going — after ctrl+o
/// turned the view, when `turn_the_view` says so — and the capture once the
/// turn has ended and the screen rests, with its length when the keys began.
async fn context_typed_mid_turn(rows: u16, turn_the_view: bool) -> (Vec<u8>, usize) {
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "### Done\n\n- the held command settled\n")
        .await
        .expect("start held-tool script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        rows,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the held command\r").expect("send prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);
    let keys_at = run.output_len();
    if turn_the_view {
        run.send(b"\x0f").expect("turn the view mid-turn");
        run.wait_for_screen(COMPACT_HINT, usize::from(rows), TEST_TIMEOUT);
    }
    run.send(b"/context\r").expect("ask for the breakdown mid-turn");
    run.wait_for_screen(CONTEXT_WAITS, usize::from(rows), TEST_TIMEOUT);
    fs::write(hold.join("release"), "").expect("let the held command end");
    // The replay must include the end row before the deferred breakdown.
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let transcript = settled_screen(bytes, rows).transcript();
        let said = |needle: &str| transcript.iter().any(|row| row.contains(needle));
        said(strings::TURN_DONE_IN) && (!turn_the_view || times_cleared(&bytes[keys_at..]) > 0)
    });
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    // Read before `finish` types `/exit`: that key would draw it again.
    let capture = run.snapshot_output();
    let _ = run.finish();
    (capture, keys_at)
}

/// Where each of `needles` stands among `rows`, one list a needle.
fn rows_holding(rows: &[String], needles: &[&str]) -> Vec<Vec<usize>> {
    needles
        .iter()
        .map(|needle| rows.iter().enumerate().filter(|(_, row)| row.contains(needle)).map(|(at, _)| at).collect())
        .collect()
}

/// Whether `row` reads as `shape`, each `#` in it a figure as the breakdown
/// writes one: a count, or past a thousand its thousands to a tenth and a
/// `k` (`format_kilo_tokens`).
fn row_has_shape(row: &str, shape: &str) -> bool {
    let mut rest = row;
    for (at, words) in shape.split('#').enumerate() {
        if at > 0 {
            let whole = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if whole == 0 {
                return false;
            }
            rest = &rest[whole..];
            if let Some(tenth) = rest.strip_prefix('.') {
                let Some(after) = tenth.strip_prefix(|c: char| c.is_ascii_digit()).and_then(|kilo| kilo.strip_prefix('k')) else {
                    return false;
                };
                rest = after;
            }
        }
        let Some(after) = rest.strip_prefix(words) else {
            return false;
        };
        rest = after;
    }
    rest.is_empty()
}

/// The row the `/context` breakdown's title stands on among `rows`, when
/// every row of [`CONTEXT_BREAKDOWN`] stands there once, whole, in order and
/// one under another.
fn breakdown_at(rows: &[String]) -> Option<usize> {
    let title = rows.iter().position(|row| row_has_shape(row, CONTEXT_BREAKDOWN[0]))?;
    let once = CONTEXT_BREAKDOWN.iter().enumerate().all(|(n, shape)| {
        let mut holding = rows.iter().enumerate().filter(|(_, row)| row_has_shape(row, shape)).map(|(at, _)| at);
        holding.next() == Some(title + n) && holding.next().is_none()
    });
    once.then_some(title)
}

/// `/context` typed in a turn the view was turned in is answered under the
/// conversation drawn again as the turn ends: the breakdown stands there,
/// whole and once, and the line that said it would run then is not said
/// again (t-167273). The turn's end ran it and then drew the conversation
/// again: the breakdown, written straight to the screen, went with the
/// redraw, and the line saying it waited stood alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_context_typed_after_ctrl_o_is_answered_under_the_conversation_drawn_again() {
    const ROWS: u16 = 40;
    let (capture, toggled_at) = context_typed_mid_turn(ROWS, true).await;
    dump_capture(&capture, "ctrl-o-context");
    let transcript = settled_screen(&capture, ROWS).transcript();
    assert_no_view_notices(&transcript);
    let rows = rows_holding(&transcript, &["the held command settled", CONTEXT_WAITS]);
    let (answered, waits) = (&rows[0], &rows[1]);
    assert!(
        answered.last().is_some_and(|answer| breakdown_at(&transcript).is_some_and(|title| *answer < title)),
        "the breakdown stands whole and once under the conversation drawn again: {transcript:#?}"
    );
    assert!(waits.is_empty(), "the line that said `/context` waited is not said again once it has run: {transcript:#?}");
    assert_eq!(times_cleared(&capture[toggled_at..]), 1, "one request draws the conversation again once");
}

/// `/context` typed in a turn nobody asked to draw again is answered as that
/// turn ends, under the line that said it would be, as before t-167273.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_context_typed_mid_turn_is_answered_under_the_line_that_said_it_waited() {
    const ROWS: u16 = 40;
    let (capture, typed_at) = context_typed_mid_turn(ROWS, false).await;
    dump_capture(&capture, "context-mid-turn");
    let transcript = settled_screen(&capture, ROWS).transcript();
    let rows = rows_holding(&transcript, &[CONTEXT_WAITS, "the held command settled"]);
    let (waits, answered) = (&rows[0], &rows[1]);
    assert!(
        waits.len() == 1
            && answered.last().is_some_and(|answered| {
                waits[0] < *answered && breakdown_at(&transcript).is_some_and(|title| *answered < title)
            }),
        "the breakdown stands whole and once under the answer, below the line that said it waited: {transcript:#?}"
    );
    assert_eq!(times_cleared(&capture[typed_at..]), 0, "nothing asked to draw the conversation again");
}

/// The prompt of the turns that think aloud in [`THINKING_SENTENCES`].
const THINKING_PROMPT: &str = "Summarise the fixture";

/// What Ctrl+T shows: the overlay opened on the screen as it stands, its rows
/// between the line under its title and the line that closes it, joined with
/// their blanks made one, so a sentence the overlay wraps reads whole. Read
/// once the line under the title no longer says the saved history is being
/// read: opened with no search, the overlay goes on showing this
/// conversation's record after that read. The overlay is closed again before
/// this returns.
fn ctrl_t_record(run: &mut PtyRun, rows: u16) -> String {
    const TITLE: &str = "Transcript";
    const READING: &str = "reading saved history";
    const CLOSES: &str = "ctrl+t/esc close";
    let shown = |bytes: &[u8], read: bool| {
        let visible = settled_screen(bytes, rows).visible();
        visible.iter().any(|row| row.contains(CLOSES)) && !(read && visible.iter().any(|row| row.contains(READING)))
    };
    run.send(&[0x14]).expect("open Ctrl+T");
    run.wait_until(0, TEST_TIMEOUT, |bytes| shown(bytes, true));
    wait_until_quiet(run, Duration::from_millis(300), TEST_TIMEOUT);
    let visible = settled_screen(&run.snapshot_output(), rows).visible();
    run.send(&[0x14]).expect("close Ctrl+T");
    run.wait_until(0, TEST_TIMEOUT, |bytes| !shown(bytes, false));
    let title = visible.iter().position(|row| row.trim() == TITLE).expect("the overlay's title");
    let closes = visible.iter().rposition(|row| row.contains(CLOSES)).expect("the overlay's closing line");
    visible[title + 2..closes].join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The Ctrl+T record of one turn that thought aloud holds its prompt, its
/// thought word for word and its answer, each once and in that order.
fn assert_the_record_holds_the_turn(record: &str, scenario: &str) {
    let words = THINKING_SENTENCES.concat();
    let once = |needle: &str| {
        assert_eq!(record.matches(needle).count(), 1, "{scenario}: `{needle}` stands once in Ctrl+T: {record}");
        record.find(needle).unwrap_or_default()
    };
    let (prompt, thought, answer) = (once(THINKING_PROMPT), once(words.as_str()), once("Summary"));
    assert!(prompt < thought && thought < answer, "{scenario}: in the order it came: {record}");
}

/// A thought the view turned under during the turn stays in the Ctrl+T
/// record, word for word and once, after the turn's end draws the
/// conversation again (t-167039). The redraw emptied the record and built it
/// again from the saved turns, which hold no thinking: the thought that row
/// said Ctrl+T keeps whole was gone the moment the turn ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_t_keeps_a_thought_the_view_turned_under_once_the_turn_has_ended() {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::thinking(&THINKING_SENTENCES, Duration::from_millis(500), THINKING_ANSWER)
        .await
        .expect("start thinking script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{THINKING_PROMPT}\r").as_bytes()).expect("send prompt");
    // The second sentence is out (event 3), so the first has come: the view
    // turns inside the block.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !service.event_marks().iter().any(|mark| mark.request_index == 0 && mark.event_index == 3) {
        assert!(Instant::now() < deadline, "the second sentence was never sent");
        std::thread::sleep(Duration::from_millis(5));
    }
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view inside the thought");
    run.wait_for_screen(COMPACT_HINT, usize::from(ROWS), TEST_TIMEOUT);
    run.wait_until(toggled_at, Duration::from_secs(30), |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let record = ctrl_t_record(&mut run, ROWS);
    let _ = run.finish();
    assert_the_record_holds_the_turn(&record, "after the turn's redraw");
}

/// Ctrl+T before and after a redraw the person asks for while zo rests: one
/// turn that thought aloud, then `redraw` typed and the screen cleared.
async fn ctrl_t_around_a_redraw(redraw: &[u8], env: &[(&str, &str)]) -> (String, String) {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::thinking(&THINKING_SENTENCES, Duration::from_millis(50), THINKING_ANSWER)
        .await
        .expect("start thinking script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        env,
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{THINKING_PROMPT}\r").as_bytes()).expect("send prompt");
    run.wait_for_history_row(strings::TURN_DONE_IN, Duration::from_secs(20));
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let before = ctrl_t_record(&mut run, ROWS);
    let asked_at = run.output_len();
    run.send(redraw).expect("ask for the redraw");
    run.wait_until(asked_at, TEST_TIMEOUT, |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let after = ctrl_t_record(&mut run, ROWS);
    let _ = run.finish();
    (before, after)
}

/// Ctrl+O while zo rests draws the conversation again in the other view, and
/// the Ctrl+T record is what it was, its thought too (t-167039). The redraw
/// built the record again from the saved turns, which hold no thinking.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_t_holds_what_it_held_after_ctrl_o_draws_the_conversation_again() {
    let (before, after) = ctrl_t_around_a_redraw(b"\x0f", &[]).await;
    assert_the_record_holds_the_turn(&before, "before ctrl+o");
    assert_eq!(after, before, "Ctrl+T holds what it held before ctrl+o");
}

/// A theme chosen while zo rests draws the conversation again in it, and the
/// Ctrl+T record is what it was, its thought too, with the command under it
/// as any command is (t-167039).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_t_holds_what_it_held_after_a_theme_draws_the_conversation_again() {
    let (before, after) = ctrl_t_around_a_redraw(b"/theme dracula\r", &[("COLORTERM", "truecolor")]).await;
    assert_the_record_holds_the_turn(&before, "before /theme");
    assert!(
        after.strip_prefix(&before).is_some_and(|added| added.matches("/theme dracula").count() == 1),
        "Ctrl+T holds what it held before /theme, and the command under it:\nbefore: {before}\nafter: {after}"
    );
}

/// A session resumed after ctrl+o drew the one before it again has its own
/// Ctrl+T record, built from its saved turns, as before t-167039: the record
/// ctrl+o keeps is the session's own and goes with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_t_after_resume_holds_the_resumed_sessions_record() {
    const ROWS: u16 = 40;
    const FIRST: &str = "PROMPT-OF-THE-FIRST-CHAT";
    const SECOND: &str = "PROMPT-OF-THE-SECOND-CHAT";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("answered\n").await.expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{FIRST}\r").as_bytes()).expect("send the first prompt");
    run.wait_for_history_row(strings::TURN_DONE_IN, Duration::from_secs(20));
    let first = session_id_of(&wait_for_transcript(&layout, FIRST, TEST_TIMEOUT));
    let new_at = run.output_len();
    run.send(b"/new\r").expect("start a new chat");
    run.wait_for_after(strings::START_HEADING, new_at, TEST_TIMEOUT);
    run.send(format!("{SECOND}\r").as_bytes()).expect("send the second prompt");
    // `/new` leaves the first chat's rows on the screen: its turn ended too.
    run.wait_until(0, Duration::from_secs(20), |bytes| {
        settled_screen(bytes, ROWS).transcript().iter().filter(|row| row.contains(strings::TURN_DONE_IN)).count() >= 2
    });
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view");
    run.wait_until(toggled_at, TEST_TIMEOUT, |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    run.send(format!("/resume {first}\r").as_bytes()).expect("resume the first chat");
    // ctrl+o cleared the first chat's rows; the resume draws them again.
    run.wait_until(0, TEST_TIMEOUT, |bytes| settled_screen(bytes, ROWS).visible().iter().any(|row| row.contains(FIRST)));
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let record = ctrl_t_record(&mut run, ROWS);
    let _ = run.finish();
    assert!(
        record.matches(FIRST).count() == 1 && !record.contains(SECOND),
        "Ctrl+T after /resume is the resumed chat's, once: {record}"
    );
}

/// `/rewind turn` takes the last turn out of the conversation and leaves the
/// Ctrl+T record as it was until the conversation is drawn again. The first
/// redraw after it takes the record from the saved turns, as every redraw
/// did before t-167039: the turn taken out is gone, and the turn before keeps
/// its question and answer but not its thought, which no saved turn holds
/// (t-167273). That redraw is the only one: a turn after it keeps its
/// thought across the next ctrl+o. The record kept the turn the conversation
/// no longer held, and a redraw keeps the record: it stood there until the
/// session changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_t_lets_go_of_the_turn_rewind_took_out() {
    const ROWS: u16 = 40;
    const SECOND: &str = "PROMPT-OF-THE-TURN-REWOUND";
    const THIRD: &str = "PROMPT-OF-THE-TURN-AFTER-THE-REDRAW";
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::thinking(&THINKING_SENTENCES, Duration::from_millis(50), THINKING_ANSWER)
        .await
        .expect("start thinking script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(format!("{THINKING_PROMPT}\r").as_bytes()).expect("send the first prompt");
    run.wait_for_history_row(strings::TURN_DONE_IN, Duration::from_secs(20));
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    run.send(format!("{SECOND}\r").as_bytes()).expect("send the second prompt");
    run.wait_until(0, Duration::from_secs(20), |bytes| {
        settled_screen(bytes, ROWS).transcript().iter().filter(|row| row.contains(strings::TURN_DONE_IN)).count() >= 2
    });
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    run.send(b"/rewind turn\r").expect("rewind the last turn");
    run.wait_for_screen("Rewound 1 turn", usize::from(ROWS), TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let rewound = ctrl_t_record(&mut run, ROWS);
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view");
    run.wait_until(toggled_at, TEST_TIMEOUT, |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let redrawn = ctrl_t_record(&mut run, ROWS);
    let third_at = run.output_len();
    run.send(format!("{THIRD}\r").as_bytes()).expect("send a prompt after the redraw");
    run.wait_until(third_at, Duration::from_secs(20), |after| find_bytes(after, strings::TURN_DONE_IN.as_bytes()).is_some());
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let toggled_back_at = run.output_len();
    run.send(b"\x0f").expect("turn the view back");
    run.wait_until(toggled_back_at, TEST_TIMEOUT, |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let turned_back = ctrl_t_record(&mut run, ROWS);
    let _ = run.finish();
    let records = format!("right after /rewind turn: {rewound}\nafter ctrl+o: {redrawn}\nafter a turn and ctrl+o again: {turned_back}");
    let thought = THINKING_SENTENCES.concat();
    assert!(rewound.contains(SECOND), "right after /rewind turn, Ctrl+T is as it was until a redraw\n{records}");
    assert!(
        !redrawn.contains(SECOND)
            && redrawn.matches(THINKING_PROMPT).count() == 1
            && redrawn.matches("Summary").count() == 1
            && !redrawn.contains(thought.as_str()),
        "the first redraw after /rewind turn takes Ctrl+T from the saved turns: the turn before, question and answer, and no thought\n{records}"
    );
    assert!(
        !turned_back.contains(SECOND)
            && turned_back.matches(thought.as_str()).count() == 1
            && turned_back.find(THIRD).zip(turned_back.find(thought.as_str())).is_some_and(|(asked, thought_at)| asked < thought_at),
        "a turn after that redraw keeps its thought across the next ctrl+o\n{records}"
    );
}

/// A turn asked in a command's own words — `//rewind turn` sends the words
/// `/rewind turn` — leaves Ctrl+T, question and answer, once `/rewind turn`
/// has taken it out and ctrl+o has drawn the conversation again, and the
/// turn before stays (t-167273). Ctrl+T kept the record as it was, and a
/// redraw keeps the record (t-167039).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_turn_asked_in_a_commands_words_leaves_ctrl_t_once_rewound_and_drawn_again() {
    const ROWS: u16 = 40;
    const FIRST: &str = "PROMPT-OF-THE-TURN-THAT-STAYS";
    const ANSWER: &str = "ANSWER-OF-EVERY-TURN";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text(format!("{ANSWER}\n")).await.expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    for prompt in [FIRST, "//rewind turn"] {
        let sent_at = run.output_len();
        run.send(format!("{prompt}\r").as_bytes()).expect("send a prompt");
        run.wait_until(sent_at, TEST_TIMEOUT, |after| find_bytes(after, strings::TURN_DONE_IN.as_bytes()).is_some());
        wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    }
    run.send(b"/rewind turn\r").expect("rewind the last turn");
    run.wait_for_screen("Rewound 1 turn", usize::from(ROWS), TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let toggled_at = run.output_len();
    run.send(b"\x0f").expect("turn the view");
    run.wait_until(toggled_at, TEST_TIMEOUT, |after| times_cleared(after) > 0);
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let redrawn = ctrl_t_record(&mut run, ROWS);
    let _ = run.finish();
    assert!(
        !redrawn.contains("rewind turn") && redrawn.matches(FIRST).count() == 1 && redrawn.matches(ANSWER).count() == 1,
        "after /rewind turn and ctrl+o, Ctrl+T holds the turn before, question and answer once, and nothing of the turn asked in the command's words: {redrawn}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_grow_after_context_trim_with_a_live_spinner_pins_the_footer() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::context_trim_then_slow_tool()
        .await
        .expect("start context-trim provider");
    let mut run = growing_pty(&layout, service.base_url(), 12);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Trim old context\r").expect("send trim prompt");
    run.wait_for_history_row("Context trim", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    run.send(b"Keep working while the pane grows\r")
        .expect("send slow turn");
    run.wait_for("sleep 3", TEST_TIMEOUT);

    let grow_at = run.output_len();
    run.resize(60, 120).expect("grow PTY after trim");
    wait_for_bottom_anchored_frame(&mut run, grow_at);
    let capture = run.snapshot_output();
    run.kill9();
    let _ = run.finish();

    let screen_text = String::from_utf8_lossy(&capture);
    assert!(screen_text.contains("Context trim"), "the trim line never landed");
    assert_footer_on_last_row_after_grow(&capture, grow_at, "post-trim live spinner grow");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_late_silent_size_poll_pins_the_footer_to_the_last_row() {
    let layout = Layout::new();
    layout.set_preference("startScreen", serde_json::json!("line"));
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start idle provider");
    let mut run = growing_pty(&layout, service.base_url(), 18);
    run.wait_for(READY, TEST_TIMEOUT);

    let grow_at = run.output_len();
    run.resize_silently(60, 120).expect("grow PTY without SIGWINCH");
    // No input and no signal can wake the UI; only the once-a-second size poll
    // notices this. Wait for that complete bottom-anchored frame, not a spinner
    // frame that happened to cross the byte offset just before the resize.
    wait_for_bottom_anchored_frame(&mut run, grow_at);
    let capture = run.snapshot_output();
    let _ = run.finish();

    assert_footer_on_last_row_after_grow(&capture, grow_at, "silent size-poll grow");
}

/// The screen a capture leaves on a pane of `rows` rows.
fn settled_screen(capture: &[u8], rows: u16) -> Screen {
    let mut screen = Screen::new(usize::from(rows));
    screen.feed(capture);
    screen
}

/// The row the footer stands on — it must be the last one.
fn assert_footer_on_the_last_row(visible: &[String], scenario: &str, moment: &str) {
    let footer_row = footer_last_row(visible)
        .unwrap_or_else(|| panic!("{scenario} ({moment}): no footer on the settled screen: {visible:#?}"));
    assert_eq!(
        footer_row,
        visible.len() - 1,
        "{scenario} ({moment}): footer on row {} of {}, blank rows below it: {visible:#?}",
        footer_row + 1,
        visible.len(),
    );
}

/// The longest run of blank rows strictly inside `rows`.
fn longest_blank_run(rows: &[String]) -> usize {
    let mut longest = 0;
    let mut run = 0;
    for row in rows {
        if row.trim().is_empty() {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest
}

/// The head sits on the floor from the first frame and the transcript fills
/// the pane from the top — like Claude Code, not codex's inline head that
/// opened at the cursor and followed the transcript down, leaving a short
/// one mid-pane with blank rows under the composer (the 2026-09-06
/// screenshot). Fresh: the boot card on the top rows, the footer on the last.
/// After three short turns the transcript is one unbroken column from the
/// top, in order, and the footer is still on the last row. The blank rows
/// between the two are the band the next turn fills.
///
/// With `ZO_E2E_DUMP=<path>` the fresh and the settled captures are written
/// to `<path>.<scenario>.{fresh,settled}.bin` before anything is asserted,
/// so a red run still yields the bytes for a terminal-emulator replay.
async fn a_fresh_session_fills_the_pane_from_the_top(rows: u16, scenario: &str) {
    let layout = Layout::new();
    layout.set_preference("startScreen", serde_json::json!("line"));
    let service = ScriptedAnthropicService::text("Settled.\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling_sized(
        rows,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    // A fresh pane: the cursor on the first row, as the window's own pane
    // hands it over.
    run.send(b"\x1b[1;1R").expect("answer cursor position query");
    run.wait_for(READY, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let fresh = run.snapshot_output();
    let dump = std::env::var("ZO_E2E_DUMP").ok();
    if let Some(path) = &dump {
        fs::write(format!("{path}.{scenario}.fresh.bin"), &fresh).expect("dump the fresh capture");
    }

    for turn in 1..=3u32 {
        let at = run.output_len();
        run.send(format!("turn {turn}\r").as_bytes()).expect("send prompt");
        run.wait_for_after("Settled.", at, TEST_TIMEOUT);
        wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    }
    let settled = run.snapshot_output();
    let _ = run.finish();
    if let Some(path) = &dump {
        fs::write(format!("{path}.{scenario}.settled.bin"), &settled).expect("dump the settled capture");
    }

    let visible = settled_screen(&fresh, rows).visible();
    assert_footer_on_the_last_row(&visible, scenario, "fresh");
    // The card's title row is the second or third row: row one holds the
    // harness's echoed cursor reply (the pty echoes it before raw mode), and
    // the band starts under the cursor.
    let card = visible
        .iter()
        .position(|row| row.trim_start().starts_with(&format!("{} zo ", style::glyphs().working)))
        .unwrap_or_else(|| panic!("{scenario}: no boot card on the fresh screen: {visible:#?}"));
    assert!(
        card <= 2,
        "{scenario}: the boot card is not on the top rows (title on row {}): {visible:#?}",
        card + 1
    );

    let screen = settled_screen(&settled, rows);
    let visible = screen.visible();
    assert_footer_on_the_last_row(&visible, scenario, "after three turns");
    let first_content = visible
        .iter()
        .position(|row| !row.trim().is_empty())
        .expect("something on screen");
    // Row one is the band's anchor row; on a short pane the transcript has
    // scrolled and the top rows can be a cell's two-row margin.
    assert!(
        first_content <= 2,
        "{scenario}: the transcript does not start at the top (first content on row {}): {visible:#?}",
        first_content + 1
    );
    // The six cells stand in order — on a short pane the first of them have
    // scrolled into scrollback, which is where a person finds them.
    let transcript = screen.transcript();
    let mut from = 0;
    for needle in ["turn 1", "Settled.", "turn 2", "Settled.", "turn 3", "Settled."] {
        let at = transcript[from..]
            .iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{scenario}: {needle:?} is missing or out of order after transcript row {from}: {transcript:#?}"));
        from += at + 1;
    }
    let last_answer = visible
        .iter()
        .rposition(|row| row.contains("Settled."))
        .expect("the last answer is on screen");
    let void = longest_blank_run(&visible[first_content..=last_answer]);
    assert!(
        void <= 2,
        "{scenario}: a void of {void} blank rows opened inside the transcript: {visible:#?}"
    );
}

/// With `ZO_E2E_DUMP=<path>` a capture is written to `<path>.<scenario>.bin`
/// before anything is asserted — the bytes for a terminal-emulator replay on
/// the other side of the pty (`python3 -c 'import pyte'`).
fn dump_capture(capture: &[u8], scenario: &str) {
    if let Ok(path) = std::env::var("ZO_E2E_DUMP") {
        fs::write(format!("{path}.{scenario}.bin"), capture).expect("dump the capture");
    }
}

/// A background command's completion is the cell the same command draws in
/// the foreground. It used to come back as an agent card — `Failed background
/// bash`, twenty rows of `[stderr]`-tagged stack and an `[exit 1]` closer
/// (07:10 screenshot, t-3177) — while codex closes the exec cell in place.
/// Two sessions run the same failing command, once in the foreground and once
/// with `run_in_background`; the background completion must be the foreground
/// cell plus one dim word, on the screen and in the scrollback alike, and its
/// header must carry the command sentence the call announced with.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_background_bash_completes_as_the_foreground_ran_cell() {
    const COMMAND: &str = "sh -c 'echo x >&2; exit 1'";
    const BACKGROUND_WORD: &str = "· background";

    // The control: the same command, run in the foreground.
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::bash(COMMAND, "### Done\n\n- foreground settled\n")
        .await
        .expect("start foreground bash script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the command\r").expect("send foreground prompt");
    run.wait_for_history_row("foreground settled", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let capture = run.finish();
    dump_capture(&capture, "background-bash-foreground-control");
    let foreground = settled_screen(&capture, 40).transcript();
    let control = command_cell(&foreground, "Run(sh -c")
        .unwrap_or_else(|| panic!("no foreground Run row: {foreground:#?}"));
    let glyphs = style::glyphs();
    assert_eq!(control[1], format!("{}x", glyphs.result_first), "{control:#?}");

    // The same command in the background: the start call answers at once,
    // the turn settles, and the task's completion re-enters as its own cell.
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::background_bash(
        COMMAND,
        "### Done\n\n- background settled\n",
    )
    .await
    .expect("start background bash script");
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the command in the background\r").expect("send background prompt");
    run.wait_for(BACKGROUND_WORD, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let capture = run.finish();
    dump_capture(&capture, "background-bash");
    let screen = settled_screen(&capture, 40);

    for (name, rows) in [("visible", screen.visible()), ("transcript", screen.transcript())] {
        for word in ["[stderr]", "[exit", "background bash", "Failed"] {
            assert!(
                !rows.iter().any(|row| row.contains(word)),
                "`{word}` reached the {name} rows: {rows:#?}"
            );
        }
    }
    let transcript = screen.transcript();
    let completion_at = transcript
        .iter()
        .position(|row| row.contains(BACKGROUND_WORD))
        .unwrap_or_else(|| panic!("no completion header: {transcript:#?}"));
    // Each row wears its own call's outcome: the start succeeded,
    // the task exited 1. So the completion is the foreground row's verb and
    // command, the one dim word, and its own result at the edge.
    let command = format!("{}({COMMAND})", strings::TOOL_RUN);
    // The control failed too, and says so: until the result formatter read
    // the exit the bash tool words, a failed foreground command was drawn as
    // one that passed, and this row was the start row's twin by accident.
    assert!(
        control[0].starts_with(&format!("{} {command}", glyphs.tool_failed)) && control[0].trim_end().ends_with("exit 1"),
        "the foreground cell says its command failed: {control:#?}"
    );
    assert!(
        transcript[completion_at].starts_with(&format!("{} {}({COMMAND} {BACKGROUND_WORD})", glyphs.tool_failed, strings::TOOL_RUN)),
        "the row is the foreground row's command plus one dim word: {transcript:#?}"
    );
    assert!(
        transcript[completion_at].trim_end().ends_with("exit 1"),
        "the completion carries its own exit: {transcript:#?}"
    );
    let completion = command_cell(&transcript[completion_at..], "Run(sh -c")
        .unwrap_or_else(|| panic!("no completion cell: {transcript:#?}"));
    assert!(completion.iter().any(|row| row.trim() == "x"), "original command output remains: {completion:?}");
    assert_eq!(completion.iter().filter(|row| row.contains("background task") && row.contains("exited (code 1)")).count(), 1);
    // The start is a call of its own, and it went through.
    let started_at = transcript
        .iter()
        .position(|row| row.starts_with(&format!("{} {command}", glyphs.tool_done)))
        .unwrap_or_else(|| panic!("the call that started the task has no cell: {transcript:#?}"));
    assert!(
        started_at < completion_at,
        "the completion stands before the call that started it: {transcript:#?}"
    );
    assert!(
        screen.visible().iter().any(|row| row.contains(BACKGROUND_WORD)),
        "the completion cell is not on the settled screen: {:#?}",
        screen.visible()
    );
}

/// A search that found nothing ends 1 (t-168942): `grep` says so when no
/// line matched. The person's turn ended on `· 1 failed` for one though
/// nothing in it failed. Three steps in the turns view, zo's default, the
/// middle one a `grep` that finds nothing: the turn ends as one that ran to
/// its end with nothing failed, and the search's row keeps its `exit 1` with
/// neither mark (t-169195).
/// With `ZO_E2E_DUMP` the screen is kept for a look before and after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_search_that_found_nothing_ends_the_turn_without_a_failed_step() {
    const SEARCH: &str = "echo alpha | grep beta";
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("turns"));
    let service = ScriptedAnthropicService::tool_calls(
        &[
            ("bash", serde_json::json!({ "command": "echo one" })),
            ("bash", serde_json::json!({ "command": SEARCH })),
            ("bash", serde_json::json!({ "command": "echo three" })),
        ],
        "### Done\n\n- searched\n",
    )
    .await
    .expect("start the three-step script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Look for beta\r").expect("send prompt");
    run.wait_for_history_row("3 steps", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let capture = run.snapshot_output();
    dump_capture(&capture, "search-found-nothing");
    let transcript = settled_screen(&capture, 40).transcript();
    let end = transcript
        .iter()
        .find(|row| row.contains("3 steps") && [strings::TURN_DONE_IN, strings::TURN_ENDED_IN].iter().any(|lead| row.contains(lead)))
        .unwrap_or_else(|| panic!("no end row: {transcript:#?}"));
    assert!(
        end.contains(strings::TURN_DONE_IN) && !end.contains(strings::TOOL_FAILED_RESULT),
        "the turn ended on a failed step: {transcript:#?}"
    );
    let search = format!("{}({SEARCH})", strings::TOOL_RUN);
    let row = transcript
        .iter()
        .find(|row| row.contains(&search))
        .unwrap_or_else(|| panic!("no search row: {transcript:#?}"));
    assert!(
        row.contains("exit 1") && !row.contains(strings::TOOL_DONE) && !row.contains(strings::TOOL_FAILED),
        "the search's row: {transcript:#?}"
    );
    let _ = run.finish();
}

/// The person's step itself (t-169195): one read whose last `grep` finds
/// nothing, in the turns view. The turn ends with nothing failed, the step's
/// row keeps its `exit 1` with neither mark, and Ctrl+T does not call the
/// step an error. With `ZO_E2E_DUMP` both screens are kept before anything
/// is asserted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_the_persons_read_that_ended_on_a_search_that_found_nothing() {
    const READ: &str = "cd tree && grep -n \"turnEnd\" ui/tests/window.mjs | head -20; sed -n 760,830p ui/tests/window.mjs; grep -n \"turnEnd\" ui/shell.js";
    const CLOSES: &str = "ctrl+t/esc close";
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("turns"));
    let ui = layout.cwd.join("tree/ui");
    fs::create_dir_all(ui.join("tests")).expect("the read's folders");
    fs::write(ui.join("tests/window.mjs"), "turnEnd(row);\n").expect("a file the first search finds in");
    fs::write(ui.join("shell.js"), "paint(row);\n").expect("a file the last search finds nothing in");
    let service = ScriptedAnthropicService::tool_calls(&[("bash", serde_json::json!({ "command": READ }))], "### Done\n\n- read\n")
        .await
        .expect("start the one-step script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Read where turnEnd is\r").expect("send prompt");
    run.wait_for_history_row("1 step", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let turn = run.snapshot_output();
    dump_capture(&turn, "persons-read");
    let pager_open = |bytes: &[u8]| settled_screen(bytes, 40).visible().iter().any(|row| row.contains(CLOSES));
    run.send(&[0x14]).expect("open Ctrl+T");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        pager_open(bytes) && !settled_screen(bytes, 40).visible().iter().any(|row| row.contains("reading saved history"))
    });
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let pager = run.snapshot_output();
    dump_capture(&pager, "persons-read-transcript");
    run.send(&[0x14]).expect("close Ctrl+T");
    run.wait_until(0, TEST_TIMEOUT, |bytes| !pager_open(bytes));
    let _ = run.finish();
    let transcript = settled_screen(&turn, 40).transcript();
    let end = transcript
        .iter()
        .find(|row| row.contains("1 step") && [strings::TURN_DONE_IN, strings::TURN_ENDED_IN].iter().any(|lead| row.contains(lead)))
        .unwrap_or_else(|| panic!("no end row: {transcript:#?}"));
    assert!(
        end.contains(strings::TURN_DONE_IN) && !end.contains(strings::TOOL_FAILED_RESULT),
        "the turn ended on a failed step: {transcript:#?}"
    );
    let row = transcript
        .iter()
        .find(|row| row.contains("Run(cd tree"))
        .unwrap_or_else(|| panic!("no read row: {transcript:#?}"));
    assert!(
        row.contains("exit 1") && !row.contains(strings::TOOL_DONE) && !row.contains(strings::TOOL_FAILED),
        "the read's row: {transcript:#?}"
    );
    let shown = settled_screen(&pager, 40).visible();
    assert!(shown.iter().any(|row| row.contains("turnEnd(row);")), "Ctrl+T without the step: {shown:#?}");
    assert!(!shown.iter().any(|row| row.contains("⎿ error")), "Ctrl+T calls the step an error: {shown:#?}");
}

/// The visible rows of a `rows`-row pane once `ready` holds for them — what a
/// person sees, asked again until it does.
fn wait_for_rows(run: &mut PtyRun, rows: u16, mut ready: impl FnMut(&[String]) -> bool) -> Vec<String> {
    let mut seen = Vec::new();
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let mut screen = Screen::new(usize::from(rows));
        screen.feed(bytes);
        let visible = screen.visible();
        let held = ready(&visible);
        if held {
            seen = visible;
        }
        held
    });
    seen
}

fn shows(rows: &[String], words: &str) -> bool {
    rows.iter().any(|row| row.contains(words))
}

/// Every file under `dir`, read as text.
fn texts_under(dir: &std::path::Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(texts_under(&path));
        } else if let Ok(bytes) = fs::read(&path) {
            found.push((path, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    found
}

/// A shell the model left running opens from the helpers' list (t-167212).
/// The run list under the prompt said `$ shell background bash` and nothing
/// more, and nothing opened it. The bottom row names the key; `←` on the
/// empty prompt lists the shell by its command; Enter shows how long it has
/// run and the end of its output; Esc goes back to the list and Esc again
/// closes it. The output is drawn on the screen only: the session's record
/// never holds it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_background_shell_opens_from_the_helpers_list_on_the_end_of_its_output() {
    const ROWS: u16 = 40;
    // Prints words its own text does not hold, so only the page can show
    // them; outlasts every wait below, and ends by itself should zo die unasked.
    const COMMAND: &str = "printf 'shell-out-%s\\n' 1 2; sleep 40";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::background_bash(COMMAND, "### Done\n\n- printer started\n")
        .await
        .expect("start background bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Start the printer\r").expect("send prompt");
    run.wait_for_history_row("printer started", TEST_TIMEOUT);
    run.wait_for_screen("1 shell running", usize::from(ROWS), TEST_TIMEOUT);

    run.send(b"\x1b[D").expect("press left on the empty prompt");
    let list = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Running shells"));
    assert!(
        list.iter().any(|row| row.contains(&format!("1. $ {COMMAND}")) && row.trim_end().ends_with("running")),
        "the list holds the shell by its command: {list:#?}"
    );

    run.send(b"\r").expect("open the shell");
    let page = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "shell-out-2"));
    assert!(page.iter().any(|row| row.trim() == COMMAND), "the page is titled by the command: {page:#?}");
    assert!(
        page.iter().any(|row| row.trim_start().starts_with("shell · ") && row.trim_end().ends_with(" · running")),
        "the page says how long the shell has run, and that it runs: {page:#?}"
    );
    assert!(shows(&page, "shell-out-1"), "the output's earlier line stands above: {page:#?}");
    assert!(shows(&page, "esc back"), "the page says how to leave it: {page:#?}");

    run.send(b"\x1b").expect("back to the list");
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Running shells") && !shows(rows, "shell-out-2"));
    run.send(b"\x1b").expect("close the list");
    let closed = wait_for_rows(&mut run, ROWS, |rows| !shows(rows, "Running shells") && shows(rows, "1 shell running"));
    assert!(
        closed.iter().any(|row| row.trim_end().ends_with("$ 1 shell running · alt+a to view")),
        "the bottom row names the key that opens the shell: {closed:#?}"
    );
    // Read while zo still runs: what opening the page left behind, not
    // what its exit does with a shell still running.
    for (path, text) in texts_under(&layout.sessions) {
        assert!(!text.contains("shell-out-2"), "the shell's output reached the session's record: {}", path.display());
    }
    let capture = run.snapshot_output();
    dump_capture(&capture, "background-shell-opens");
    let _ = run.finish();
}

/// A shell that ends while its page is open says how it ended, and the page
/// stays on what it said until the person closes it (t-167212); the list it
/// goes back to no longer holds it, as the run list under the prompt does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_background_shell_that_ends_while_its_page_is_open_says_its_exit_and_the_page_stays() {
    const ROWS: u16 = 40;
    // Prints a word its own text does not hold; ends with 3 once the test
    // makes `release`, by itself after 40 s.
    const COMMAND: &str = "printf 'last-%s\\n' words; for i in $(seq 1 400); do [ -e release ] && exit 3; sleep 0.1; done";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::background_bash(COMMAND, "### Done\n\n- waiter started\n")
        .await
        .expect("start background bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Start the waiter\r").expect("send prompt");
    run.wait_for_history_row("waiter started", TEST_TIMEOUT);
    run.wait_for_screen("1 shell running", usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"\x1b[D").expect("press left on the empty prompt");
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Running shells"));
    run.send(b"\r").expect("open the shell");
    // The page's own row: the shell's end also says its last line in the
    // conversation (`— last: last-words`).
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "output  last-words"));

    fs::write(layout.cwd.join("release"), "").expect("let the shell end");
    let ended = wait_for_rows(&mut run, ROWS, |rows| shows(rows, " · ended · exit 3"));
    assert!(shows(&ended, "output  last-words"), "the page stays on what the shell said: {ended:#?}");
    // The shell's end opens a turn of its own; the page outlives it.
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let settled = settled_screen(&run.snapshot_output(), ROWS).visible();
    assert!(
        shows(&settled, " · ended · exit 3") && shows(&settled, "output  last-words"),
        "the page is still up once the shell's turn has ended: {settled:#?}"
    );

    run.send(b"\x1b").expect("back to the list");
    let list = wait_for_rows(&mut run, ROWS, |rows| !shows(rows, "esc back") && shows(rows, "No running agents in this session."));
    assert!(!shows(&list, "Running shells"), "the ended shell left the list: {list:#?}");
    let capture = run.snapshot_output();
    dump_capture(&capture, "background-shell-ends-while-open");
    let _ = run.finish();
}

// ---------------------------------------------------------------------------
// t-167212: a click in the window on a row of the run list opens that row,
// through zo's own channel. The window types nothing into the pane: it calls
// `session.open_run` on the channel of the zo that drew the row, and zo opens
// the row only while its own list holds it and nothing else is in front.
// The method and the link's head are written out here as the window sends
// and reads them (`zerocode_core::run_link`).
// ---------------------------------------------------------------------------

const OPEN_RUN: &str = "session.open_run";
const RUN_LINK_HEAD: &str = "\u{1b}]8;;zo-task://";
/// What the window's pane gives `TERM_PROGRAM`.
const WINDOW_TERMINAL: (&str, &str) = ("TERM_PROGRAM", "ZeroCode");

/// Every id a run list row linked to in `capture`, first seen first.
fn run_link_ids(capture: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(capture);
    let mut ids: Vec<String> = Vec::new();
    for piece in text.split(RUN_LINK_HEAD).skip(1) {
        let id = piece.split('\u{1b}').next().unwrap_or_default().to_string();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// A shell's task id (`task_<8 hex>_<n>`) in `text`, as a background bash's
/// result names it to the model.
fn shell_task_id(text: &str) -> Option<String> {
    text.match_indices("task_").find_map(|(at, _)| {
        let id: String = text[at..]
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect();
        let mut parts = id.split('_').skip(1);
        let hex = parts.next()?;
        let count = parts.next()?;
        (hex.len() == 8
            && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !count.is_empty()
            && count.bytes().all(|byte| byte.is_ascii_digit())
            && parts.next().is_none())
        .then_some(id)
    })
}

/// A screen as a person compares it: every elapsed time (`5s`, `1m 05s`) one
/// mark and every run of spaces one space, so a run list row whose clock runs
/// reads the same while nothing else moves.
fn still(rows: &[String]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            let mut words: Vec<&str> = Vec::new();
            for word in row.split_whitespace() {
                let clock = word
                    .strip_suffix(|ch: char| matches!(ch, 's' | 'm' | 'h'))
                    .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()));
                let word = if clock { "<clock>" } else { word };
                if !(clock && words.last() == Some(&"<clock>")) {
                    words.push(word);
                }
            }
            words.join(" ")
        })
        .collect()
}

/// The screen once zo has drawn nothing for a while: what a click must leave.
fn still_screen(run: &PtyRun, rows: u16) -> Vec<String> {
    wait_until_quiet(run, Duration::from_millis(700), TEST_TIMEOUT);
    still(&settled_screen(&run.snapshot_output(), rows).visible())
}

/// zo in a pane of the window with its channel open on `address`: the
/// channel's session, a client to call it with, and a watcher reading its
/// frames as the window does.
async fn window_pane(
    layout: &Layout,
    base_url: &str,
    rows: u16,
    address: &std::path::Path,
    env: &[(&str, &str)],
) -> (PtyRun, Client, String) {
    window_pane_sized(layout, base_url, rows, 120, address, env).await
}

/// [`window_pane`] in a pane `cols` columns wide.
async fn window_pane_sized(
    layout: &Layout,
    base_url: &str,
    rows: u16,
    cols: u16,
    address: &std::path::Path,
    env: &[(&str, &str)],
) -> (PtyRun, Client, String) {
    let address_text = address.to_string_lossy().into_owned();
    let mut pane_env = vec![("ZO_EVENTS_ADDR_FILE", address_text.as_str()), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)];
    pane_env.extend_from_slice(env);
    let mut run = PtyRun::spawn_sized(
        rows,
        cols,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        base_url,
        &interactive_args(),
        &pane_env,
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    let mut client = connect_to_addr_file(address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session = info["id"].as_str().expect("the channel names its session").to_string();
    (run, client, session)
}

/// The run list's link to its one shell, once a redraw has carried it.
fn the_shells_link(run: &mut PtyRun) -> String {
    run.wait_until(0, TEST_TIMEOUT, |bytes| !run_link_ids(bytes).is_empty());
    let ids = run_link_ids(&run.snapshot_output());
    assert_eq!(ids.len(), 1, "one row, one link: {ids:?}");
    assert!(shell_task_id(&ids[0]).as_deref() == Some(ids[0].as_str()), "the row links to its shell's id: {ids:?}");
    ids[0].clone()
}

/// Whether `capture` draws a letter of a step row (`zo-task://steps-…`) with the
/// underline attribute (SGR 4). The window shows what a step row opens by its
/// accent and a ground under the pointer, never by a line, so zo must not draw one.
fn step_rows_underlined(capture: &[u8]) -> bool {
    let text = String::from_utf8_lossy(capture);
    let mut chars = text.chars();
    let (mut underline, mut in_step) = (false, false);
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            if in_step && underline && !ch.is_control() && ch != ' ' {
                return true;
            }
            continue;
        }
        match chars.next() {
            Some('[') => {
                let mut params = String::new();
                for next in chars.by_ref() {
                    if !('\u{40}'..='\u{7e}').contains(&next) {
                        params.push(next);
                        continue;
                    }
                    if next == 'm' {
                        let mut params = params.split(';');
                        while let Some(param) = params.next() {
                            match param {
                                // A colour names its own numbers: `38;5;4` is not an underline.
                                "38" | "48" | "58" => match params.next() {
                                    Some("5") => {
                                        params.next();
                                    }
                                    Some("2") => {
                                        params.by_ref().take(3).for_each(drop);
                                    }
                                    _ => {}
                                },
                                "" | "0" | "24" | "4:0" => underline = false,
                                "4" => underline = true,
                                other if other.starts_with("4:") => underline = true,
                                _ => {}
                            }
                        }
                    }
                    break;
                }
            }
            Some(']') => {
                let mut osc = String::new();
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' {
                        chars.next();
                        break;
                    }
                    osc.push(next);
                }
                if let Some(address) = osc.strip_prefix("8;;") {
                    in_step = address.starts_with("zo-task://steps-");
                }
            }
            _ => {}
        }
    }
    false
}

/// The step ids `capture` linked: a group's own, which has no dot, and the
/// ones a call under it adds.
fn step_ids(capture: &[u8]) -> (Vec<String>, Vec<String>) {
    let ids: Vec<String> = run_link_ids(capture).into_iter().filter(|id| id.starts_with("steps-")).collect();
    ids.into_iter().partition(|id| !id.contains('.'))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_click_on_a_compact_command_group_opens_only_its_evidence() {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::many_bash(
        3, "echo check-{n}", Duration::ZERO, "Commands finished. [The report](https://example.com/report)\n",
    ).await.expect("command script");
    let address = layout.root.path().join("command-row.addr");
    let (mut run, mut client, session) =
        window_pane(&layout, service.base_url(), ROWS, &address, &[WINDOW_TERMINAL]).await;
    let (_frames, watcher) = watch_frames(&address, &session).await;
    // This local command is in Ctrl+T, but not in the saved model turns.
    let at = run.output_len();
    run.send(b"/status\r").unwrap();
    run.wait_for_after("Permissions", at, TEST_TIMEOUT);
    run.send(b"Run three checks\r").unwrap();
    run.wait_for_history_row("Commands finished.", TEST_TIMEOUT);
    let before = still_screen(&run, ROWS);
    assert!(shows(&before, "Ran 3 commands") && !shows(&before, "check-0"), "{before:#?}");
    assert!(shows(&before, "› Run three checks") && shows(&before, "• Commands finished."), "{before:#?}");
    assert!(!shows(&before, "/diff") && !shows(&before, "/rewind"), "{before:#?}");
    let capture = run.snapshot_output();
    let (groups, calls) = step_ids(&capture);
    assert!(calls.is_empty(), "a closed group links itself and nothing under it: {calls:?}");
    // One group, one id, from its first call to the end of the turn.
    let [row] = groups.as_slice() else { panic!("one group, one id: {groups:?}") };
    assert!(!row.contains("check"));
    assert!(!capture.windows(6).any(|s| s == b"]7788;"));
    // The answer's own link stays what it was, and no step row draws a line.
    assert!(find_bytes(&capture, b"\x1b]8;;https://example.com/report\x1b\\").is_some());
    assert!(!step_rows_underlined(&capture));
    let click = client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    assert_eq!(click["queued"], true);
    // The group opens where it stands: a row for each call, between the words
    // it answers and the answer, with no page and no output yet.
    let opened = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 3 commands"));
    let at = |rows: &[String], words: &str| rows.iter().position(|row| row.contains(words)).unwrap_or(usize::MAX);
    for n in 0..3 {
        assert!(shows(&opened, &format!("▸ Ran echo check-{n}")), "{opened:#?}");
    }
    assert!(!shows(&opened, "Tool details") && !shows(&opened, "│ check-"), "{opened:#?}");
    assert!(
        at(&opened, "› Run three checks") < at(&opened, "▾ Ran 3 commands")
            && at(&opened, "▾ Ran 3 commands") < at(&opened, "▸ Ran echo check-0")
            && at(&opened, "▸ Ran echo check-2") < at(&opened, "• Commands finished."),
        "{opened:#?}"
    );
    // A call opens its own output under it, and only its own.
    let call = format!("{row}.1");
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": call})).await.unwrap();
    let child = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran echo check-1"));
    assert!(shows(&child, "│ check-1") && !shows(&child, "│ check-0") && !shows(&child, "│ check-2"), "{child:#?}");
    assert!(shows(&child, "▸ Ran echo check-0") && shows(&child, "▸ Ran echo check-2"), "{child:#?}");
    assert!(
        at(&child, "▾ Ran echo check-1") < at(&child, "│ check-1") && at(&child, "│ check-1") < at(&child, "▸ Ran echo check-2"),
        "{child:#?}"
    );
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": call})).await.unwrap();
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▸ Ran echo check-1") && !shows(rows, "│ check-1"));
    // The group closes by itself, and the screen is the one it was.
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▸ Ran 3 commands") && !shows(rows, "Ran echo check-0"));
    assert_eq!(before, still_screen(&run, ROWS));
    // Nothing was asked of the model, and no row of a step is underlined.
    assert_eq!(service.request_bodies().await.len(), 4);
    assert!(!step_rows_underlined(&run.snapshot_output()));
    run.send(b"\x0f").unwrap();
    run.wait_for_screen("Run(echo check-2)", usize::from(ROWS), TEST_TIMEOUT);
    let at_redraw = run.output_len();
    run.send(b"\x0f").unwrap();
    run.wait_for_screen("Ran 3 commands", usize::from(ROWS), TEST_TIMEOUT);
    assert_no_view_notices(&settled_screen(&run.snapshot_output(), ROWS).transcript());
    // The redrawn group is as clickable as the first one was.
    let (groups, _) = step_ids(&run.snapshot_output()[at_redraw..]);
    let row = groups.last().expect("a redrawn command link");
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    let page = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 3 commands"));
    assert!(shows(&page, "▸ Ran echo check-2") && shows(&page, "› Run three checks"), "{page:#?}");
    assert!(!shows(&page, "Tool details"), "{page:#?}");
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▸ Ran 3 commands") && !shows(rows, "Ran echo check-0"));
    dump_capture(&run.snapshot_output(), "command-group-click");
    watcher.abort();
    let _ = run.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_resumed_command_rows_open_even_when_the_window_subscribes_after_replay() {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::many_bash(
        2, "echo saved-{n}", Duration::ZERO, "Checks saved.\n",
    ).await.expect("command script");
    let mut first = pty(&layout, service.base_url(), &interactive_args());
    first.wait_for(READY, TEST_TIMEOUT);
    first.send(b"Run saved checks\r").unwrap();
    first.wait_for_history_row("Checks saved.", TEST_TIMEOUT);
    first.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let _ = first.finish();

    let address = layout.root.path().join("resume-command.addr");
    let mut run = PtyRun::spawn_sized(
        ROWS, 120, &layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--continue", "--permission-mode", "danger-full-access"],
        &[WINDOW_TERMINAL, ("ZO_EVENTS_ADDR_FILE", address.to_str().unwrap()), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)],
    ).expect("resume zo in PTY");
    run.wait_for_history_row("Ran 2 commands", TEST_TIMEOUT);
    let (groups, _) = step_ids(&run.snapshot_output());
    let [row] = groups.as_slice() else { panic!("the saved group has one link: {groups:?}") };
    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.unwrap();
    let session = info["id"].as_str().unwrap();
    let (_frames, watcher) = watch_frames(&address, session).await;
    let caps = client.call("session.capabilities", serde_json::json!({})).await.unwrap();
    assert_eq!(caps["support"]["open_run"]["method"], OPEN_RUN);
    // The saved group opens where it stands, and so does each of its calls.
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    let opened = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 2 commands"));
    assert!(shows(&opened, "▸ Ran echo saved-0") && shows(&opened, "▸ Ran echo saved-1"), "{opened:#?}");
    assert!(!shows(&opened, "Tool details") && !shows(&opened, "│ saved-"), "{opened:#?}");
    let call = format!("{row}.0");
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": call})).await.unwrap();
    let child = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran echo saved-0"));
    assert!(shows(&child, "│ saved-0") && !shows(&child, "│ saved-1"), "{child:#?}");
    watcher.abort();
    let _ = run.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_single_script_and_mixed_work_open_only_their_recorded_output() {
    const ROWS: u16 = 40;
    const COMMAND: &str = "WT=/Users/dev/workspaces/sample/project; printf 'shell-evidence'";
    for mixed in [false, true] {
        let layout = Layout::new();
        layout.fixture("file-evidence\n");
        let mut calls = vec![("bash", serde_json::json!({"command": COMMAND}))];
        if mixed {
            calls.push(("Read", serde_json::json!({"file_path": "fixture.txt"})));
        }
        let service = ScriptedAnthropicService::tool_calls(&calls, "All settled.\n").await.unwrap();
        let address = layout.root.path().join("tools.addr");
        let (mut run, mut client, session) =
            window_pane(&layout, service.base_url(), ROWS, &address, &[WINDOW_TERMINAL]).await;
        let (_frames, watcher) = watch_frames(&address, &session).await;
        run.send(b"Check the project\r").unwrap();
        run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
        let before = still_screen(&run, ROWS);
        let summary = if mixed { "▸ 2 tool calls · 1 command, 1 read" } else { "▸ Ran 1 command" };
        assert!(shows(&before, summary), "{before:#?}");
        assert!(!shows(&before, "WT=") && !shows(&before, "shell-evidence"), "{before:#?}");
        let links = run_link_ids(&run.snapshot_output());
        let row = links.last().expect("an inspectable summary");
        client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
        if mixed {
            // Work that is not all commands keeps its page.
            let page = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Tool details"));
            assert!(shows(&page, COMMAND) && !shows(&page, "All settled."), "{page:#?}");
            assert!(page.iter().any(|r| r.contains("shell-evidence") && !r.contains("printf")), "{page:#?}");
            assert!(shows(&page, "file-evidence"), "{page:#?}");
            run.send(b"\x1b").unwrap();
            wait_for_rows(&mut run, ROWS, |rows| shows(rows, summary) && !shows(rows, "Tool details"));
        } else {
            // A lone command shows its source and its output right under its row.
            let opened = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 1 command"));
            assert!(shows(&opened, COMMAND) && shows(&opened, "│ shell-evidence"), "{opened:#?}");
            assert!(shows(&opened, "All settled.") && !shows(&opened, "Tool details"), "{opened:#?}");
            assert!(!shows(&opened, "file-evidence"), "{opened:#?}");
            client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
            wait_for_rows(&mut run, ROWS, |rows| shows(rows, summary) && !shows(rows, "shell-evidence"));
        }
        assert_eq!(before, still_screen(&run, ROWS));
        assert_eq!(service.request_bodies().await.len(), calls.len() + 1);
        watcher.abort();
        let _ = run.finish();
    }
}

/// A group opened while calls still join it stays one group: the same id and
/// the same open parts as its count grows, the call that runs shows what it has
/// printed so far and then the rest in the same rows, and the group is the
/// same group once the turn has ended. A click asks the model for nothing and
/// leaves what was typed in the composer alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_opened_group_holds_as_calls_join_it_and_shows_a_running_calls_output_as_it_comes() {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::many_bash(
        3, "echo first-{n}; sleep 3; echo second-{n}", Duration::ZERO, "All three finished.\n",
    ).await.expect("command script");
    let address = layout.root.path().join("growing.addr");
    let (mut run, mut client, session) =
        window_pane(&layout, service.base_url(), ROWS, &address, &[WINDOW_TERMINAL]).await;
    let (_frames, watcher) = watch_frames(&address, &session).await;
    run.send(b"Run three slow checks\r").unwrap();
    // The first call has ended and the second runs: the group has a row and a link.
    // (`Ran 1 command` alone also stands before the second begins, and a click
    // on a group of one finished call opens that call with it.)
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Ran 1 command") && shows(rows, "running echo first-1"));
    run.send(b"my draft").unwrap();
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "my draft"));
    let (groups, calls) = step_ids(&run.snapshot_output());
    let [row] = groups.as_slice() else { panic!("one group, one id: {groups:?}") };
    assert!(calls.is_empty(), "a closed group links itself and nothing under it: {calls:?}");
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    let opened = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 1 command") && shows(rows, "Running echo first-1"));
    assert!(shows(&opened, "▸ Ran echo first-0") && shows(&opened, "my draft"), "{opened:#?}");
    assert!(!shows(&opened, "Tool details"), "{opened:#?}");
    // The call that runs opens, and shows what it has printed so far.
    let call = format!("{row}.1");
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": call})).await.unwrap();
    let live = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "│ first-1") && !shows(rows, "│ second-1"));
    assert!(shows(&live, "▾ Running echo first-1"), "{live:#?}");
    // Its end and the next call's start come into the same rows.
    let grown = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 2 commands") && shows(rows, "│ second-1"));
    assert!(shows(&grown, "▾ Ran echo first-1") && shows(&grown, "│ first-1"), "{grown:#?}");
    assert!(shows(&grown, "▸ Ran echo first-0") && shows(&grown, "my draft"), "{grown:#?}");
    assert_eq!(grown.iter().filter(|row| row.contains("Ran 2 commands")).count(), 1, "{grown:#?}");
    run.wait_for_history_row("All three finished.", TEST_TIMEOUT);
    // The turn is over and the group in history is the one that was open.
    let done = still_screen(&run, ROWS);
    assert!(shows(&done, "▾ Ran 3 commands") && shows(&done, "▾ Ran echo first-1"), "{done:#?}");
    assert!(shows(&done, "│ second-1") && shows(&done, "▸ Ran echo first-2"), "{done:#?}");
    assert_eq!(done.iter().filter(|row| row.contains("All three finished.")).count(), 1, "{done:#?}");
    assert_eq!(done.iter().filter(|row| row.contains("Ran 3 commands")).count(), 1, "{done:#?}");
    assert!(shows(&done, "my draft"), "{done:#?}");
    let (groups, _) = step_ids(&run.snapshot_output());
    assert_eq!(&groups, std::slice::from_ref(row), "the id never changed while the group grew");
    // A call in history closes where it stands.
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": call})).await.unwrap();
    let closed = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▸ Ran echo first-1") && !shows(rows, "│ second-1"));
    assert!(shows(&closed, "▾ Ran 3 commands") && shows(&closed, "All three finished."), "{closed:#?}");
    assert_eq!(service.request_bodies().await.len(), 4);
    assert!(!step_rows_underlined(&run.snapshot_output()));
    watcher.abort();
    let _ = run.finish();
}

/// A group with more calls than the pane has rows lists the calls that fit and
/// a link to the rest; the link opens the page of all of them, and the group
/// keeps what is open through the page, a smaller pane and the pane's return.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_group_taller_than_the_pane_lists_what_fits_and_a_link_to_the_rest() {
    const ROWS: u16 = 20;
    const COLS: u16 = 60;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::many_bash(
        20, "echo check-{n}", Duration::ZERO, "All twenty passed.\n",
    ).await.expect("command script");
    let address = layout.root.path().join("tall.addr");
    let (mut run, mut client, session) =
        window_pane_sized(&layout, service.base_url(), ROWS, COLS, &address, &[WINDOW_TERMINAL]).await;
    let (_frames, watcher) = watch_frames(&address, &session).await;
    run.send(b"Run twenty checks\r").unwrap();
    run.wait_for_history_row("All twenty passed.", TEST_TIMEOUT);
    let before = still_screen(&run, ROWS);
    assert!(shows(&before, "Ran 20 commands") && shows(&before, "• All twenty passed."), "{before:#?}");
    let (groups, _) = step_ids(&run.snapshot_output());
    let [row] = groups.as_slice() else { panic!("one group, one id: {groups:?}") };
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 20 commands"));
    let opened = still_screen(&run, ROWS);
    let listed = opened.iter().filter(|line| line.contains("▸ Ran echo check-")).count();
    assert!((3..20).contains(&listed), "{opened:#?}");
    assert!(shows(&opened, &format!("… +{} more commands", 20 - listed)), "{opened:#?}");
    assert!(shows(&opened, "• All twenty passed.") && shows(&opened, "Ask zo to do anything"), "{opened:#?}");
    assert!(!shows(&opened, "Tool details"), "{opened:#?}");
    // The link to the rest is a page of every call, and the group is open when it closes.
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": format!("{row}.more")})).await.unwrap();
    let page = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Tool details"));
    assert!(shows(&page, "echo check-0"), "{page:#?}");
    run.send(b"\x1b").unwrap();
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "▾ Ran 20 commands") && !shows(rows, "Tool details"));
    assert_eq!(opened, still_screen(&run, ROWS));
    // A smaller pane keeps one copy of what is open and what follows it.
    let at = run.output_len();
    run.resize(14, 40).unwrap();
    run.wait_for_screen_after("more command", 14, at, TEST_TIMEOUT);
    let mut small = Screen::new(14);
    small.feed(&run.snapshot_output()[at..]);
    let small = small.visible();
    assert_eq!(small.iter().filter(|line| line.contains("more command")).count(), 1, "{small:#?}");
    assert_eq!(small.iter().filter(|line| line.contains("All twenty passed.")).count(), 1, "{small:#?}");
    assert!(shows(&small, "Ask zo to do anything"), "{small:#?}");
    // The pane returns and the group closes where it stands.
    let at = run.output_len();
    run.resize(ROWS, COLS).unwrap();
    run.wait_for_screen_after("▾ Ran 20 commands", usize::from(ROWS), at, TEST_TIMEOUT);
    client.call(OPEN_RUN, serde_json::json!({"id": session, "run": row})).await.unwrap();
    let mut screen = Screen::new(usize::from(ROWS));
    run.wait_until(at, TEST_TIMEOUT, |bytes| {
        screen = Screen::new(usize::from(ROWS));
        screen.feed(bytes);
        shows(&screen.visible(), "▸ Ran 20 commands") && !shows(&screen.visible(), "Ran echo check-0")
    });
    assert!(shows(&screen.visible(), "• All twenty passed.") && !shows(&screen.visible(), "Tool details"), "{:#?}", screen.visible());
    assert_eq!(service.request_bodies().await.len(), 21);
    watcher.abort();
    let _ = run.finish();
}

/// The code a call the channel refused came back with.
fn refusal_code(result: Result<serde_json::Value, zerocode_harness::HarnessError>) -> i64 {
    match result {
        Err(zerocode_harness::HarnessError::Rpc { code, .. }) => code,
        other => panic!("the channel took what it must refuse: {other:?}"),
    }
}

/// A click in the window on the run list row of a shell the model left
/// running opens that shell's page, as Enter on its row in the helpers' list
/// does (t-167212). A click that names a row the list does not hold, a
/// session the channel does not carry, no session, or no id, leaves the
/// screen as it was: zo opens only its own row of its own list.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_click_in_the_window_on_a_run_list_row_opens_that_row() {
    const ROWS: u16 = 40;
    const COMMAND: &str = "printf 'shell-out-%s\\n' 1 2; sleep 40";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::background_bash(COMMAND, "### Done\n\n- printer started\n")
        .await
        .expect("start background bash script");
    let address = layout.root.path().join("open-run.addr");
    let (mut run, mut client, session) =
        window_pane(&layout, service.base_url(), ROWS, &address, &[WINDOW_TERMINAL]).await;
    let (_frames, watcher) = watch_frames(&address, &session).await;
    run.send(b"Start the printer\r").expect("send prompt");
    run.wait_for_history_row("printer started", TEST_TIMEOUT);
    run.wait_for_screen("1 shell running", usize::from(ROWS), TEST_TIMEOUT);
    let shell = the_shells_link(&mut run);

    let before = still_screen(&run, ROWS);
    let elsewhere = client
        .call(OPEN_RUN, serde_json::json!({"id": session, "run": "task_00000000_9"}))
        .await
        .expect("the channel takes a click on a row");
    assert_eq!(elsewhere["queued"], true, "{elsewhere}");
    let refusals = [
        (serde_json::json!({"id": "another-session", "run": shell}), -32000),
        (serde_json::json!({"run": shell}), -32602),
        (serde_json::json!({"id": session}), -32602),
        (serde_json::json!({"id": session, "run": "../task"}), -32602),
    ];
    for (params, code) in refusals {
        let refused = refusal_code(client.call(OPEN_RUN, params.clone()).await);
        assert_eq!(refused, code, "{params}");
    }
    std::thread::sleep(Duration::from_millis(1500));
    let after = still_screen(&run, ROWS);
    assert_eq!(before, after, "a click on a row zo does not hold moved the screen");

    let opened = client
        .call(OPEN_RUN, serde_json::json!({"id": session, "run": shell}))
        .await
        .expect("the channel takes a click on a row");
    assert_eq!(opened["queued"], true, "{opened}");
    let page = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "shell-out-2"));
    assert!(page.iter().any(|row| row.trim() == COMMAND), "the shell's page is open: {page:#?}");
    assert!(shows(&page, "esc back"), "the page says how to leave it: {page:#?}");
    run.send(b"\x1b").expect("back to the list");
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Running shells") && !shows(rows, "shell-out-2"));
    let capture = run.snapshot_output();
    dump_capture(&capture, "run-row-click-opens");
    watcher.abort();
    let _ = run.finish();
}

/// A click on the row of a shell that has ended opens nothing (t-167212):
/// the row left the run list with its link, and zo no longer holds the id.
/// The same click opened the shell's page while it ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_click_on_the_row_of_a_shell_that_ended_opens_nothing() {
    const ROWS: u16 = 40;
    const COMMAND: &str = "printf 'last-%s\\n' words; for i in $(seq 1 400); do [ -e release ] && exit 3; sleep 0.1; done";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::background_bash(COMMAND, "### Done\n\n- waiter started\n")
        .await
        .expect("start background bash script");
    let address = layout.root.path().join("ended-run.addr");
    let (mut run, mut client, session) =
        window_pane(&layout, service.base_url(), ROWS, &address, &[WINDOW_TERMINAL]).await;
    let (frames, watcher) = watch_frames(&address, &session).await;
    run.send(b"Start the waiter\r").expect("send prompt");
    run.wait_for_history_row("waiter started", TEST_TIMEOUT);
    run.wait_for_screen("1 shell running", usize::from(ROWS), TEST_TIMEOUT);
    let shell = the_shells_link(&mut run);

    let click = serde_json::json!({"id": session, "run": shell});
    let opened = client.call(OPEN_RUN, click.clone()).await.expect("the channel takes a click on a row");
    assert_eq!(opened["queued"], true, "{opened}");
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "output  last-words"));
    run.send(b"\x1b").expect("back to the list");
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "Running shells") && !shows(rows, "esc back"));
    run.send(b"\x1b").expect("close the list");
    wait_for_rows(&mut run, ROWS, |rows| !shows(rows, "Running shells") && shows(rows, "1 shell running"));

    fs::write(layout.cwd.join("release"), "").expect("let the shell end");
    // The shell's end opens a turn of its own; the click comes after it.
    wait_for_turn_ends(&frames, 2).await;
    wait_for_rows(&mut run, ROWS, |rows| !shows(rows, "1 shell running"));
    let before = still_screen(&run, ROWS);
    let late = client.call(OPEN_RUN, click).await.expect("the channel takes a click on a row");
    assert_eq!(late["queued"], true, "{late}");
    std::thread::sleep(Duration::from_millis(1500));
    let after = still_screen(&run, ROWS);
    assert_eq!(before, after, "a click on an ended shell's row moved the screen");
    let capture = run.snapshot_output();
    dump_capture(&capture, "run-row-click-ended");
    watcher.abort();
    let _ = run.finish();
}

/// A click on a run list row while a box waits for the person opens nothing
/// (t-167212): the box stays as it was, and the click is not kept for later.
/// The same click opens the row once the box has gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_click_on_a_run_list_row_while_a_box_is_up_opens_nothing() {
    const ROWS: u16 = 40;
    const COMMAND: &str = "printf 'shell-out-%s\\n' 1 2; sleep 40";
    let question = serde_json::json!({ "questions": [
        { "question": "Which store keeps the session cache?", "header": "Cache", "options": [
            { "label": "Redis", "description": "Shared by every worker." },
            { "label": "In memory", "description": "Each worker keeps its own copy." }
        ]}
    ]});
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(
        &[
            ("bash", serde_json::json!({"command": COMMAND, "run_in_background": true})),
            ("AskUserQuestion", question),
        ],
        "### Done\n\n- asked\n",
    )
    .await
    .expect("start the script");
    let address = layout.root.path().join("box-run.addr");
    let (mut run, mut client, session) =
        window_pane(&layout, service.base_url(), ROWS, &address, &[WINDOW_TERMINAL]).await;
    let (frames, watcher) = watch_frames(&address, &session).await;
    run.send(b"Start the printer, then ask\r").expect("send prompt");
    run.wait_for_screen("Which store keeps the session cache?", usize::from(ROWS), TEST_TIMEOUT);
    let shell = service
        .request_bodies()
        .await
        .iter()
        .find_map(|body| shell_task_id(body))
        .expect("the background bash's result names its shell");

    let before = still_screen(&run, ROWS);
    let click = serde_json::json!({"id": session, "run": shell});
    let queued = client.call(OPEN_RUN, click.clone()).await.expect("the channel takes a click on a row");
    assert_eq!(queued["queued"], true, "{queued}");
    std::thread::sleep(Duration::from_millis(1500));
    let after = still_screen(&run, ROWS);
    assert_eq!(before, after, "a click while the box was up moved the screen");

    run.send(b"\x1b").expect("leave the box");
    wait_for_turn_ends(&frames, 1).await;
    let left = wait_for_rows(&mut run, ROWS, |rows| shows(rows, "1 shell running"));
    assert!(!shows(&left, "shell-out-2") && !shows(&left, "Running shells"), "the click waited for the box to go: {left:#?}");
    let opened = client.call(OPEN_RUN, click).await.expect("the channel takes a click on a row");
    assert_eq!(opened["queued"], true, "{opened}");
    wait_for_rows(&mut run, ROWS, |rows| shows(rows, "shell-out-2") && shows(rows, "esc back"));
    let capture = run.snapshot_output();
    dump_capture(&capture, "run-row-click-box-up");
    watcher.abort();
    let _ = run.finish();
}

/// A run list row carries its link only where a click can reach zo
/// (t-167212): in the window's pane, while a window reads zo's channel, and
/// not in a worker's pane. In another terminal, or with no window on the
/// channel, a click would hand the operating system an address nothing
/// answers, so the row is drawn without one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_run_list_row_carries_its_link_only_where_a_window_reads_the_channel() {
    const ROWS: u16 = 40;
    const COMMAND: &str = "printf 'shell-out-%s\\n' 1 2; sleep 40";
    // A pane: its name, what it adds to zo's environment, whether a window
    // reads its channel, and whether its row carries the link.
    type Pane<'a> = (&'a str, &'a [(&'a str, &'a str)], bool, bool);
    let panes: [Pane<'_>; 4] = [
        ("window", &[WINDOW_TERMINAL], true, true),
        ("another terminal", &[("TERM_PROGRAM", "Apple_Terminal")], true, false),
        ("no window on the channel", &[WINDOW_TERMINAL], false, false),
        ("worker pane", &[WINDOW_TERMINAL, ("ZEROCODE_WORKER", "w-1")], true, false),
    ];
    for (pane, env, watched, linked) in panes {
        let layout = Layout::new();
        let service = ScriptedAnthropicService::background_bash(COMMAND, "### Done\n\n- printer started\n")
            .await
            .expect("start background bash script");
        let address = layout.root.path().join("link-gate.addr");
        let (mut run, _client, session) = window_pane(&layout, service.base_url(), ROWS, &address, env).await;
        let watcher = if watched { Some(watch_frames(&address, &session).await.1) } else { None };
        run.send(b"Start the printer\r").expect("send prompt");
        run.wait_for_history_row("printer started", TEST_TIMEOUT);
        run.wait_for_screen("1 shell running", usize::from(ROWS), TEST_TIMEOUT);
        if linked {
            the_shells_link(&mut run);
        } else {
            // The row's clock redraws it each second: three of them.
            std::thread::sleep(Duration::from_millis(3000));
            let capture = run.snapshot_output();
            assert!(still(&settled_screen(&capture, ROWS).visible()).iter().any(|row| row.contains("$ shell")), "{pane}: the row is drawn");
            assert!(run_link_ids(&capture).is_empty(), "{pane}: the row carries a link: {:?}", run_link_ids(&capture));
        }
        if let Some(watcher) = watcher {
            watcher.abort();
        }
        let _ = run.finish();
    }
}

/// The rows of one command cell: the first row at or after the start of
/// `rows` that begins with `head`, then every row until the next blank one.
/// A tool row whose verb and target start with `head`, after its status glyph,
/// and the rows hung under it.
fn command_cell(rows: &[String], head: &str) -> Option<Vec<String>> {
    let start = rows
        .iter()
        .position(|row| row.split_once(' ').is_some_and(|(_, rest)| rest.starts_with(head)))?;
    let body = rows[start + 1..]
        .iter()
        .take_while(|row| !row.trim().is_empty())
        .cloned();
    Some(std::iter::once(rows[start].clone()).chain(body).collect())
}

/// The runtime's housekeeping — `Context trim · cleared N old tool
/// result(s) …` — used to be a transcript cell (07:20 screenshot, t-3177).
/// Codex leaves no such line in history. A turn long enough for a real
/// microcompact to fire, and for the trim to pay for itself (a small
/// compaction window, large `bash` results early and small ones after,
/// every request after the first held a moment) must show the trim on the
/// status row while the next request is out, and the settled transcript
/// must not carry a `Context trim` row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_context_trim_stands_on_the_status_row_and_never_in_the_transcript() {
    const TRIM: &str = "Context trim";
    const ROWS: u16 = 40;
    // The microcompact tier is 64% of the compaction window and the full
    // tier 80%; the trim keeps the 24 newest results (the model's own window
    // is large). The script counts each request as a provider does, so the
    // gate weighs the trim at the model's cache prices: on Opus 5 a re-write
    // costs (1.25 − 0.1) ÷ 0.1 = 11.5 times what a cleared token saves per
    // request, and the clear has until the full tier at the recent pace.
    //
    // Thirty results of 150 lines (~1,250 tokens a request) and then 60
    // lines (~545) cross the tier after the 68th result, at 64,323 counted
    // from a ~6k first request: the thirty large ones are past the 24 kept,
    // and clearing them (53,040 of 72,744 by the gate's estimate) pays back
    // in 4.3 requests against 28.7 left to the full tier (measured,
    // 2026-10-28). Sixty equal results grew the conversation too fast for
    // any trim to pay back before the full tier
    // (`e2e_a_trim_that_cannot_pay_back_is_declined_for_its_price_and_never_drawn`).
    const WINDOW: &str = "100000";
    const COMMAND: &str = "seq -f 'payload line %g of request {n}' 1 $(( {n} < 30 ? 150 : 60 ))";
    const HOLD: Duration = Duration::from_millis(250);
    // The 64% microcompact tier of WINDOW, in the server's count.
    const TIER_TOKENS: u64 = 64_000;
    // The requests the script answers with a `bash` call. The trim comes
    // before the 69th, and each 60-line result adds ~545 tokens: at 72 a
    // request body 2,500 tokens lighter (the system prompt or the tool
    // definitions shrinking) would have brought it only after the last of
    // them, and the scene would wait out its minute for a trim that cannot
    // come. Eighty leaves ~6.9k tokens of margin for ~2 s more (t-81314).
    const REQUESTS: usize = 80;
    // How many of them must still stand after the request the trim came
    // before: eight, ~4.4k tokens of lighter request body.
    const SLACK_REQUESTS: usize = 8;

    let layout = Layout::new();
    let service = ScriptedAnthropicService::many_bash(
        REQUESTS,
        COMMAND,
        HOLD,
        "### Done\n\n- the ladder ran\n",
    )
    .await
    .expect("start many-bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("CLAUDE_CODE_AUTO_COMPACT_WINDOW", WINDOW)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the payload command many times\r").expect("send prompt");

    // The trim is painted while the next request is held: on the status row.
    let long = Duration::from_secs(60);
    wait_for_the_trim(&mut run, &service, TRIM, TIER_TOKENS, long).await;

    run.wait_for_history_row("the ladder ran", long);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let capture = run.snapshot_output();
    run.send(&[0x14]).expect("open the full transcript");
    run.wait_for_screen("Transcript", usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"g").expect("go to the first command");
    run.wait_for_screen("seq -f", usize::from(ROWS), TEST_TIMEOUT);
    let _ = run.finish();
    dump_capture(&capture, "context-trim-status-row");
    // The first request smaller than the one before it is the first one sent
    // after the trim: counts only grow until a result is cleared.
    let counted = service.counted_input_tokens().await;
    let trimmed_at = counted
        .windows(2)
        .position(|pair| pair[1] < pair[0])
        .unwrap_or_else(|| panic!("no request came smaller than the one before it, so no trim reached the wire: {counted:?}"))
        + 1;
    assert!(
        REQUESTS - trimmed_at >= SLACK_REQUESTS,
        "the trim came before request {} of {REQUESTS}, with fewer than {SLACK_REQUESTS} left after it: \
         a lighter request body would bring it too late for the scene. Counts: {counted:?}",
        trimmed_at + 1
    );
    // The painter writes only the cells of a row that changed, and the status
    // row already reads `Working (…)` when the trim joins it: every frame is
    // read as the screen it leaves, not as the bytes it sent.
    let mut frame_screen = Screen::new(usize::from(ROWS));
    let mut shown = 0;
    for frame in frames(&capture) {
        frame_screen.feed(frame);
        for row in frame_screen.visible().iter().filter(|row| row.contains(TRIM)) {
            assert!(
                row.contains("Working") && row.contains("to interrupt"),
                "the trim stands somewhere other than the status row: {row:?}"
            );
            shown += 1;
        }
    }
    assert!(shown > 0, "the trim was matched but never stood on the screen");
    let screen = settled_screen(&capture, ROWS);
    for (name, rows) in [("visible", screen.visible()), ("transcript", screen.transcript())] {
        assert!(
            !rows.iter().any(|row| row.contains(TRIM)),
            "the trim grew the {name} rows: {rows:#?}"
        );
    }
    let commands: usize = screen.transcript().iter()
        .filter_map(|row| row.split_once("Ran ")?.1.strip_suffix(" commands")?.parse::<usize>().ok())
        .sum();
    assert_eq!(commands, REQUESTS, "every successful command is counted");
}

/// One POST to the scripted service, answered whole: the HTTP response it
/// wrote, headers and body.
async fn post_to_the_service(service: &ScriptedAnthropicService, body: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let address = service.base_url().trim_start_matches("http://").to_string();
    let mut socket = tokio::net::TcpStream::connect(&address)
        .await
        .expect("connect to the scripted service");
    let request = format!(
        "POST /v1/messages HTTP/1.1\r\nhost: {address}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(request.as_bytes()).await.expect("send the request");
    let mut answer = String::new();
    socket.read_to_string(&mut answer).await.expect("read the answer");
    answer
}

/// A compaction's summary request is answered with a summary by the script
/// that counts a growing context, as `Window` and `SlowSummary` answer it
/// (t-81314 P3-2). `many_bash` answered it with another `bash` call, so a scene
/// that crossed the full tier saw its summary fail and the conversation fold
/// locally instead; the scene's other requests keep their `bash` calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_many_bash_answers_a_compaction_summary_request_with_a_summary() {
    let service = ScriptedAnthropicService::many_bash(3, "echo {n}", Duration::ZERO, "### Done\n")
        .await
        .expect("start many-bash script");
    let summary_request = format!(r#"{{"system":"{} into sections","messages":[]}}"#, e2e::scripted::COMPACTION_MARKER);
    let summary = post_to_the_service(&service, &summary_request).await;
    assert!(summary.contains("<summary>"), "the summary request was not answered with a summary: {summary}");
    assert!(!summary.contains("tool_use"), "the summary request was answered with a tool call: {summary}");

    let turn = post_to_the_service(&service, r#"{"system":"work","messages":[]}"#).await;
    assert!(turn.contains("tool_use"), "an ordinary request lost its bash call: {turn}");
}

/// [`PtyRun::wait_for`] for a scene that waits on a gate a count decides: its
/// timeout says how far the count got (t-81314). A minute spent waiting for a
/// trim ends with the screen and nothing about why, and the usual why is that
/// no request ever reached the tier — the largest input the server counted
/// shows that at once.
async fn wait_for_the_trim(
    run: &mut PtyRun,
    service: &ScriptedAnthropicService,
    needle: &str,
    tier_tokens: u64,
    timeout: Duration,
) {
    let waited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run.wait_for(needle, timeout)));
    if let Err(cause) = waited {
        let said = cause
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| cause.downcast_ref::<&str>().map(|said| (*said).to_string()))
            .unwrap_or_default();
        let counted = service.counted_input_tokens().await;
        panic!(
            "no trim came: the server counted at most {} input tokens in {} requests, against a {tier_tokens}-token tier. {said}",
            counted.iter().max().copied().unwrap_or(0),
            counted.len()
        );
    }
}

/// A trim that cannot pay back at the model's cache prices is declined, and
/// the declined trim draws nothing (t-78937). Results of 240 lines (~1,970
/// tokens a request) against a 100k compaction window cross the 64% tier
/// after the 30th, at 64,815 counted, with 7.7 requests left to the 80% full
/// tier at that pace, and only the 6 results past the 24 kept to clear
/// (12,600 of 64,988 by the gate's estimate): on Opus 5 that pays back after
/// 47.8 requests (measured, 2026-10-28). The turn ends after the 34th result
/// at 72,789, under the full tier, with no `Context trim` in any frame, and
/// the session's stats count the trims declined for their price.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_trim_that_cannot_pay_back_is_declined_for_its_price_and_never_drawn() {
    const TRIM: &str = "Context trim";
    const ROWS: u16 = 40;
    const WINDOW: &str = "100000";
    const COMMAND: &str = "seq -f 'payload line %g of request {n}' 1 240";
    const HOLD: Duration = Duration::from_millis(250);

    let layout = Layout::new();
    let service = ScriptedAnthropicService::many_bash(
        34,
        COMMAND,
        HOLD,
        "### Done\n\n- the ladder ran\n",
    )
    .await
    .expect("start many-bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("CLAUDE_CODE_AUTO_COMPACT_WINDOW", WINDOW)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the payload command many times\r").expect("send prompt");
    run.wait_for_history_row("the ladder ran", Duration::from_secs(60));
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let capture = run.finish();
    dump_capture(&capture, "context-trim-declined");

    let mut frame_screen = Screen::new(usize::from(ROWS));
    for frame in frames(&capture) {
        frame_screen.feed(frame);
        assert!(
            !frame_screen.visible().iter().any(|row| row.contains(TRIM)),
            "a declined trim was drawn: {:#?}",
            frame_screen.visible()
        );
    }
    let screen = settled_screen(&capture, ROWS);
    assert!(
        !screen.transcript().iter().any(|row| row.contains(TRIM)),
        "a declined trim reached the transcript: {:#?}",
        screen.transcript()
    );

    let (declined, noted) = context_trim_stats(&layout);
    assert!(declined > 0, "the gate declined no trim for its price");
    assert_eq!(noted, 0, "a trim ran though none pays back");
}

/// Trims the gate declined for their price, and trims that ran, summed over
/// every prompt-cache session the run wrote.
fn context_trim_stats(layout: &Layout) -> (u64, u64) {
    let root = layout.home.join("cache").join("prompt-cache");
    let (mut declined, mut noted) = (0, 0);
    for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
        let Ok(text) = fs::read_to_string(entry.path().join("stats.json")) else {
            continue;
        };
        let stats: serde_json::Value = serde_json::from_str(&text).expect("stats.json is JSON");
        declined += stats["context_trim_declines"]["price"].as_u64().unwrap_or(0);
        noted += stats["context_trims_noted"].as_u64().unwrap_or(0);
    }
    (declined, noted)
}

/// A compaction's summary is written while the turn goes on: the live client
/// asks for it beside the turn's own requests, the turn sends its whole
/// conversation meanwhile, and the compaction that comes due asks the model
/// for nothing more. Results of 240 lines (~1,970 tokens a request) against a
/// 100k compaction window: the summary starts at 68k, a kept tail under the
/// 80k full tier, about six requests before the compaction.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_compactions_summary_is_written_while_the_turn_goes_on() {
    const WINDOW: &str = "100000";
    const COMMAND: &str = "seq -f 'payload line %g of request {n}' 1 240";
    const FIRST_RESULT: &str = "payload line 1 of request 0";

    let layout = Layout::new();
    let service = ScriptedAnthropicService::many_bash(45, COMMAND, Duration::ZERO, "### Done\n\n- the ladder ran\n")
        .await
        .expect("start many-bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("CLAUDE_CODE_AUTO_COMPACT_WINDOW", WINDOW)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the payload command many times\r").expect("send prompt");
    run.wait_for_history_row("the ladder ran", Duration::from_secs(60));
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    let (summaries, turns): (Vec<_>, Vec<_>) =
        bodies.iter().enumerate().partition(|(_, body)| e2e::scripted::is_compaction_summary(body));
    let [(asked_at, summary)] = summaries[..] else {
        panic!("one compaction, one summary: {} were asked for", summaries.len());
    };
    let went_on = turns.iter().filter(|(at, body)| *at > asked_at && body.contains(FIRST_RESULT)).count();
    assert!(went_on > 1, "the turn sent {went_on} requests between the summary and the compaction");
    let (_, last) = turns.last().expect("the turn's last request");
    assert!(!last.contains(FIRST_RESULT), "the conversation was never compacted");
    assert!(last.contains("keep the board work going"), "the compaction used another summary");

    // The summary reads what a request of the turn had sent and adds only
    // its instruction: the provider has the rest in its cache.
    let read = conversation_blocks(summary);
    let sent = turns
        .iter()
        .map(|(_, body)| conversation_blocks(body))
        .filter(|sent| read.starts_with(sent))
        .max_by_key(Vec::len)
        .expect("the summary opens with a request the turn sent");
    assert_eq!(read.len(), sent.len() + 1, "it reads what no request of the turn had sent");
    let part = |body: &str, key: &str| {
        serde_json::from_str::<serde_json::Value>(body).expect("a JSON body")[key].clone()
    };
    for key in ["model", "system", "tools", "output_config"] {
        assert_eq!(part(summary, key), part(&bodies[asked_at - 1], key), "`{key}` differs from the turn's");
    }

    let rows = read_request_rows(&layout);
    let beside = rows.iter().filter(|(_, row)| row["beside_turn"] == true).count();
    assert_eq!(beside, 1, "the cost ledger names the summary's row");
}

/// `/btw` typed while a command runs is answered before the command ends: it
/// repeats the request the turn last sent and adds the question, its answer
/// stands on a page that Esc closes without touching the turn, and the turn's
/// next request holds neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_side_question_is_answered_while_a_command_runs_and_leaves_no_trace() {
    const QUESTION: &str = "which folder is this about?";
    const ANSWER: &str = "The answer to every later request.";
    const ROWS: usize = 40;

    let layout = Layout::new();
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, ANSWER).await.expect("start held-tool script");
    let mut run = PtyRun::spawn(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &interactive_args(),
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    let painted = Instant::now();
    run.send(b"Run the held command\r").expect("send prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);

    run.send(format!("/btw {QUESTION}\r").as_bytes()).expect("ask on the side");
    run.wait_for_screen(ANSWER, ROWS, TEST_TIMEOUT);
    assert_eq!(service.request_bodies().await.len(), 2, "the turn still waits for its command");

    // An Esc in the first seconds reads as the head of a late palette reply.
    std::thread::sleep(LATE_OSC_WINDOW.saturating_sub(painted.elapsed()));
    run.send(b"\x1b").expect("close the page");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let mut screen = Screen::new(ROWS);
        screen.feed(bytes);
        !screen.visible().iter().any(|row| row.contains(ANSWER))
    });
    fs::write(hold.join("release"), "").expect("let the held command end");
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    let [first, side, next] = &bodies[..] else {
        panic!("two requests of the turn and one side question: {} came", bodies.len());
    };
    let (sent, read) = (conversation_blocks(first), conversation_blocks(side));
    assert!(read.starts_with(&sent), "the side question reads something the turn had not sent");
    assert_eq!(read.len(), sent.len() + 1, "it adds the question and nothing else");
    assert!(side.contains(QUESTION) && !next.contains(QUESTION), "the question entered the conversation");
    assert!(!next.contains(ANSWER), "the side answer entered the conversation");
    // The cache marker the conversation has no use for stands on the last tool.
    let part = |body: &str, key: &str| {
        let mut body: serde_json::Value = serde_json::from_str(body).expect("a JSON body");
        for tool in body["tools"].as_array_mut().expect("tools") {
            tool.as_object_mut().expect("a tool").remove("cache_control");
        }
        body[key].take()
    };
    for key in ["model", "system", "tools", "thinking", "output_config"] {
        assert_eq!(part(side, key), part(first, key), "`{key}` differs from the turn's");
    }
    let beside = read_request_rows(&layout).iter().filter(|(_, row)| row["beside_turn"] == true).count();
    assert_eq!(beside, 1, "the cost ledger names the side question's row");
}

/// Words that wait for a running command are answered beside it. The command
/// runs on, and zo itself says under the answer which key ends it. The request
/// that carries the words to the turn says behind them what they were answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_words_that_wait_for_a_command_are_answered_beside_it() {
    const WORDS: &str = "do not delete that";
    const ANSWER: &str = "I will leave it alone once the command ends.";

    let layout = Layout::new();
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "### Done\n\n- the turn went on\n")
        .await
        .expect("start held-tool script");
    service.answer_beside(ANSWER).await;
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the held command\r").expect("send prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);
    run.send(format!("{WORDS}\r").as_bytes()).expect("type while the command runs");
    run.wait_for_screen(ANSWER, 40, TEST_TIMEOUT * 2);
    run.wait_for_screen(
        "The command is still running · esc ends it and sends your words · ctrl+b sends them while it goes on",
        40,
        TEST_TIMEOUT,
    );
    assert_eq!(service.request_bodies().await.len(), 1, "the turn still waits for its command");
    fs::write(hold.join("release"), "").expect("let the held command end");
    run.wait_for_history_row("the turn went on", TEST_TIMEOUT);
    let _ = run.finish();

    let (turn, beside) = (service.request_bodies().await, service.asked_beside().await);
    let ([first, next], [asked]) = (&turn[..], &beside[..]) else {
        panic!("two requests of the turn and one question beside it: {} and {} came", turn.len(), beside.len());
    };
    let (sent, read, told) = (conversation_blocks(first), conversation_blocks(asked), conversation_blocks(next));
    assert!(read.starts_with(&sent) && told.starts_with(&sent), "a request changes what the first one sent");
    assert_eq!(read.len(), sent.len() + 1, "the question is one block behind what the turn sent");
    assert!(asked.contains(WORDS), "{asked}");
    let place = |kind: &str, words: &str| {
        let holds = |block: &serde_json::Value| block["type"] == kind && block.to_string().contains(words);
        told.iter().position(|(_, block)| holds(block)).unwrap_or_else(|| panic!("no {kind} says {words:?}: {next}"))
    };
    assert!(
        place("tool_result", "held done") < place("text", WORDS) && place("text", WORDS) < place("text", ANSWER),
        "the whole result, the words behind it, and then what they were answered: {next}"
    );
    let rows = read_request_rows(&layout).iter().filter(|(_, row)| row["beside_turn"] == true).count();
    assert_eq!(rows, 1, "the cost ledger names the question's row");
}

/// The conversation a request carries: each block with its role, without the
/// cache marker, which moves from one request to the next.
fn conversation_blocks(body: &str) -> Vec<(String, serde_json::Value)> {
    let body: serde_json::Value = serde_json::from_str(body).expect("a JSON body");
    let mut blocks = Vec::new();
    for message in body["messages"].as_array().expect("messages") {
        for block in message["content"].as_array().expect("content blocks") {
            let mut block = block.clone();
            if let Some(fields) = block.as_object_mut() {
                fields.remove("cache_control");
            }
            blocks.push((message["role"].to_string(), block));
        }
    }
    blocks
}

/// The capture cut after each synchronised update's end: one slice per frame.
fn frames(capture: &[u8]) -> Vec<&[u8]> {
    let mut frames = Vec::new();
    let mut rest = capture;
    while let Some(at) = find_bytes(rest, SYNC_END) {
        let (frame, tail) = rest.split_at(at + SYNC_END.len());
        frames.push(frame);
        rest = tail;
    }
    if !rest.is_empty() {
        frames.push(rest);
    }
    frames
}

/// Two files written and a `bash` announced in one batch. zo announces the
/// whole batch before any result, and the command's announce used to take
/// the viewport's live cell from the writes while they ran, committing them
/// as `✘ Failed to apply patch` with a bare `✘ path` per file — the lotto
/// session's four edits, every result `is_error: false` (2026-09-07 23:43,
/// t-3063). The screen must read one success row per write, each over its
/// own diff, then the command.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_writes_announced_beside_a_bash_are_edited_files_never_a_failed_patch() {
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let service = ScriptedAnthropicService::writes_then_bash(
        vec![
            ("alpha.txt".to_string(), "alpha one\nalpha two\n".to_string()),
            ("beta.txt".to_string(), "beta one\n".to_string()),
        ],
        Some("printf 'command ran'"),
        Duration::ZERO,
        "### Done\n\n- both files written\n",
    )
    .await
    .expect("start writes/bash script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Write two files, then run a command\r").expect("send prompt");
    run.wait_for_history_row("both files written", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let capture = run.finish();
    dump_capture(&capture, "writes-then-bash");

    let transcript = settled_screen(&capture, 40).transcript();
    assert!(
        !transcript.iter().any(|row| {
            row.contains("Failed to apply patch") || row.contains('✘') || row.contains('✗')
        }),
        "a successful write was drawn as a failure: {transcript:#?}"
    );
    let row = |lead: &str| {
        transcript
            .iter()
            .position(|row| row.starts_with(lead))
            .unwrap_or_else(|| panic!("no {lead:?} row: {transcript:#?}"))
    };
    let mark = style::glyphs().tool_done;
    let alpha = row(&format!("{mark} Create(alpha.txt)"));
    let beta = row(&format!("{mark} Create(beta.txt)"));
    let ran = row(&format!("{mark} Run(printf"));
    assert!(
        alpha < beta && beta < ran,
        "the command stands before the writes it followed: {transcript:#?}"
    );
    assert!(transcript[alpha].trim_end().ends_with("+2 -0"), "{transcript:#?}");
    assert!(transcript[beta].trim_end().ends_with("+1 -0"), "{transcript:#?}");
    let beta_diff = &transcript[beta + 1..ran];
    assert!(
        beta_diff.iter().any(|row| row == &format!("{}1 + beta one", style::glyphs().result_first))
            && !beta_diff.iter().any(|row| row.contains("alpha")),
        "beta.txt hangs a diff other than its own: {transcript:#?}"
    );
    assert_eq!(
        fs::read_to_string(layout.cwd.join("alpha.txt")).expect("alpha.txt was written"),
        "alpha one\nalpha two\n"
    );
}

/// Five files of 22 lines written in one batch on a 24-row pane. The finished
/// cell, five write rows with their diffs, is taller than the pane, and it
/// pushed the composer off the bottom while it stood live (2026-09-07 23:35
/// screenshot, t-3063). The model's answer waits behind a door the test opens
/// once it has read the screen, so the cell stays live however long that takes
/// (t-87901): the footer must be on the last row, the composer on screen, and
/// the cell must say how many of its lines it does not show.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_tall_edit_cell_keeps_the_composer_on_the_floor() {
    const ROWS: u16 = 24;
    let first_row = format!("{} Create(file1.txt)", style::glyphs().tool_done);
    let layout = Layout::new();
    layout.set_preference("conversationView", serde_json::json!("full"));
    let files: Vec<(String, String)> = (1..=5)
        .map(|file| {
            use std::fmt::Write as _;
            let content = (1..=22).fold(String::new(), |mut content, line| {
                let _ = writeln!(content, "line {line} of file {file}");
                content
            });
            (format!("file{file}.txt"), content)
        })
        .collect();
    let door = std::sync::Arc::new(tokio::sync::Notify::new());
    let service = ScriptedAnthropicService::writes_then_answer_behind_door(
        files,
        std::sync::Arc::clone(&door),
        "### Done\n\n- five files written\n",
    )
    .await
    .expect("start tall writes script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in a short PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Write five files\r").expect("send prompt");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        settled_screen(bytes, ROWS)
            .visible()
            .iter()
            .any(|row| row.starts_with(&first_row))
    });
    wait_for_request_count(&service, 2).await;
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let live = run.snapshot_output();
    door.notify_one();
    dump_capture(&live, "tall-cell-live");
    let visible = settled_screen(&live, ROWS).visible();
    assert_footer_on_the_last_row(&visible, "tall-cell", "live");
    assert!(
        visible.iter().any(|row| row.contains("Ask zo to do anything")),
        "tall-cell (live): the composer is off the pane: {visible:#?}"
    );
    assert!(
        visible.iter().any(|row| row.starts_with(&first_row)),
        "tall-cell (live): the cell's first row is not on screen: {visible:#?}"
    );
    let folded = visible
        .iter()
        .position(|row| row.trim_start().starts_with("… ") && row.contains("more lines"))
        .unwrap_or_else(|| panic!("tall-cell (live): the cell does not say what it hides: {visible:#?}"));
    let composer = visible
        .iter()
        .position(|row| row.contains("Ask zo to do anything"))
        .expect("composer row");
    assert!(folded < composer, "the fold marker stands under the cell, above the composer: {visible:#?}");

    run.wait_for_history_row("five files written", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let settled = run.snapshot_output();
    let _ = run.finish();
    dump_capture(&settled, "tall-cell-settled");
    let screen = settled_screen(&settled, ROWS);
    assert_footer_on_the_last_row(&screen.visible(), "tall-cell", "settled");
    let transcript = screen.transcript();
    for file in 1..=5 {
        assert!(
            transcript.iter().any(|row| row.contains(&format!("file{file}.txt"))),
            "file{file}.txt is missing from the committed transcript: {transcript:#?}"
        );
    }
}

/// A draft taller than the pane keeps the row of its caret on screen (t-17194).
///
/// Before: the view built every row of the composer and the painter drew the
/// first rows the pane had, so with a 60-row draft in a 10-row pane the caret
/// and every letter typed at the end of the draft were on rows nobody drew.
/// The composer now scrolls the draft between its own lines: the end of the
/// paste is on screen, and the next letter is drawn where the caret is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_draft_taller_than_the_pane_keeps_what_is_typed_at_its_end_on_screen() {
    const ROWS: u16 = 10;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("nothing is asked")
        .await
        .expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_sized(
        ROWS,
        80,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in a short PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    let draft = (1..=60)
        .map(|number| format!("row {number:02} of the draft"))
        .collect::<Vec<_>>()
        .join("\n");
    run.send(format!("\u{1b}[200~{draft}\u{1b}[201~").as_bytes())
        .expect("paste a 60-row draft");
    run.wait_for_screen("row 60 of the draft", usize::from(ROWS), TEST_TIMEOUT);
    run.send(b"Z").expect("type a letter at the end of the draft");
    run.wait_for_screen("row 60 of the draftZ", usize::from(ROWS), TEST_TIMEOUT);
    let _ = run.finish();
}

/// Every spelling a terminal has for a new line — a line feed (Ctrl+J), ESC
/// then CR (Alt+Enter), Shift+Enter as kitty's `CSI u` and as xterm's
/// modifyOtherKeys — adds a line to the draft, and the plain Enter sends all
/// of it as one turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_draft_takes_a_new_line_from_every_spelling_of_the_key() {
    const DRAFT: &str = "one\ntwo\nthree\nfour\nfive";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("received")
        .await
        .expect("start text script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    for typed in ["one", "\n", "two", "\x1b\r", "three", "\x1b[13;2u", "four", "\x1b[27;2;13~", "five"] {
        run.send(typed.as_bytes()).expect("type the draft");
    }
    run.wait_for_screen("five", 40, TEST_TIMEOUT);
    run.send(b"\r").expect("send the draft");
    run.wait_for_history_row(strings::TURN_DONE_IN, TEST_TIMEOUT);
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 1, "one draft, one request: {bodies:?}");
    let body = parse_body(&bodies[0]);
    assert!(
        user_texts(&body).iter().flatten().any(|text| text == DRAFT),
        "the turn's words are not the draft, line by line: {body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_fresh_session_at_sixty_rows_keeps_the_composer_on_the_floor() {
    a_fresh_session_fills_the_pane_from_the_top(60, "sixty-rows").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_fresh_session_at_twenty_four_rows_keeps_the_composer_on_the_floor() {
    a_fresh_session_fills_the_pane_from_the_top(24, "twenty-four-rows").await;
}

/// Blank rows inside the transcript/composer and the empty tail below the footer.
fn menu_gaps(rows: &[bool]) -> (usize, usize) {
    let first = rows.iter().position(|used| *used).expect("a visible session");
    let last = rows.iter().rposition(|used| *used).expect("a visible footer");
    let inside = rows[first..=last].split(|used| *used).map(<[bool]>::len).max().unwrap_or(0);
    (inside, rows.len() - last - 1)
}

/// SIGTERM — a pane closing, a supervisor giving up, a person's `kill` —
/// ends the session the way exit does: the process leaves promptly, and the
/// terminal is handed back with bracketed paste off and the cursor shown,
/// not abandoned in raw mode ("cc처럼 완벽하게 종료되야함", 2026-09-02).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_sigterm_ends_the_session_and_hands_the_terminal_back() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.send(b"\x1b[35;1R").expect("answer cursor position query");
    run.wait_for(READY, TEST_TIMEOUT);
    let signalled_at = run.output_len();
    let pid = nix::unistd::Pid::from_raw(i32::try_from(run.pid()).expect("pid fits"));
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).expect("send SIGTERM");
    let started = std::time::Instant::now();
    let capture = run.finish();
    assert!(
        started.elapsed() < TEST_TIMEOUT,
        "zo did not leave within the timeout after SIGTERM"
    );
    let after = &capture[signalled_at.min(capture.len())..];
    assert!(
        after.windows(8).any(|w| w == b"\x1b[?2004l"),
        "bracketed paste was not switched off on the way out: {}",
        String::from_utf8_lossy(after)
    );
    assert!(
        after.windows(6).any(|w| w == b"\x1b[?25h"),
        "the cursor was not shown on the way out: {}",
        String::from_utf8_lossy(after)
    );
}

/// A plain session at a terminal leaves on a SIGTERM with the code of an
/// interrupted run, not with the one `/exit` leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_sigterm_ends_a_plain_session_as_an_interrupted_run() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start provider");
    // Without a mode zo asks whether to trust the folder first, and a signal
    // at that question ends it at once: no session is open yet.
    let mut run = pty(&layout, service.base_url(), &["--plain", "--permission-mode", "danger-full-access"]);
    run.wait_for("❯ ", TEST_TIMEOUT);
    let pid = nix::unistd::Pid::from_raw(i32::try_from(run.pid()).expect("pid fits"));
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).expect("send SIGTERM");
    assert_eq!(run.exit_code(TEST_TIMEOUT), Some(3));
}

/// A session at its prompt whose helper waits for a command, and that command.
async fn helper_in_its_command(layout: &Layout) -> (e2e::measure::MeasureService, PtyRun, nix::unistd::Pid) {
    let plan = e2e::measure::Plan { child_steps: 1, child_sleep_secs: 30, ..e2e::measure::Plan::default() };
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start the talk provider");
    let (run, _promised) = talk_session(layout, &service);
    let zo = run.pid().to_string();
    let asked = Instant::now();
    let command = loop {
        let found = std::process::Command::new("pgrep")
            .args(["-P", &zo, "-f", "talk child step"])
            .output()
            .expect("run pgrep");
        if let Ok(pid) = String::from_utf8_lossy(&found.stdout).trim().parse() {
            break nix::unistd::Pid::from_raw(pid);
        }
        assert!(asked.elapsed() < TEST_TIMEOUT, "the helper's command never ran");
        std::thread::sleep(Duration::from_millis(20));
    };
    (service, run, command)
}

/// A helper's command ends with zo: nobody is left to read what it says.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_exit_ends_the_command_a_helper_waits_for() {
    let layout = Layout::new();
    let (_service, mut run, command) = helper_in_its_command(&layout).await;
    run.send(b"/exit\r").expect("send /exit");
    assert_eq!(run.exit_code(TEST_TIMEOUT), Some(0));
    assert!(!outlives(command, CHILD_GONE), "the helper's command goes on without zo");
}

/// The window ends a closed tab by force soon after its SIGHUP, so the helper's
/// command ends with the signal. It does not wait for the end hooks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_closed_tab_ends_the_command_a_helper_waits_for_before_the_end_hooks() {
    let layout = Layout::new();
    let [begun, release] = ["end-hook-begun", "end-hook-release"].map(|name| layout.root.path().join(name));
    let hook = format!(
        ": > '{}'; i=0; while [ ! -e '{}' ] && [ \"$i\" -lt 400 ]; do sleep 0.05; i=$((i + 1)); done",
        begun.display(),
        release.display()
    );
    layout.with_hooks(&serde_json::json!({ "SessionEnd": [hook] }));
    let (_service, mut run, command) = helper_in_its_command(&layout).await;

    let zo = nix::unistd::Pid::from_raw(i32::try_from(run.pid()).expect("pid fits"));
    nix::sys::signal::kill(zo, nix::sys::signal::Signal::SIGHUP).expect("close the tab");
    wait_for_path(&begun, TEST_TIMEOUT);

    assert!(!outlives(command, CHILD_GONE), "the helper's command waits for the end hook");
    assert_eq!(run.exit_code(Duration::ZERO), None, "the end hook did not hold zo, so this test says nothing");
    fs::write(&release, b"").expect("let the end hook go");
    assert_eq!(run.exit_code(TEST_TIMEOUT), Some(0));
}

/// (e) t-148834 (the person, 12-04: 「비활성화 오래된 모델은 아애 표시
/// 안되게」): a model its provider's list stopped naming is not offered in
/// `/model` — not even dimmed — though the session still has it selected;
/// the selection itself is left as it was (t-3054 kept the row dimmed).
///
/// The discovery cache is the one the connection rule would have written:
/// the OpenAI row for `gpt-6-astra` stamped `unlisted_since`. Discovery
/// itself stays off (the harness pins `ZO_DISABLE_MODEL_DISCOVERY`), so the
/// picker shows exactly what the cache says.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_model_picker_leaves_out_the_selected_model_its_source_stopped_listing() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start picker provider");
    // 2026-09-07T14:25:08Z — 23:25 in Seoul, 14:25 in London; the clock the
    // row shows is the local one, so only the date-and-reason prefix is pinned.
    let unlisted_since = 1_788_791_108_u64;
    let cache_dir = layout.home.join("cache").join("model-catalog");
    fs::create_dir_all(&cache_dir).expect("discovery cache dir");
    fs::write(
        cache_dir.join("discovered.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "fetched_at": unlisted_since + 3600,
            "reports": [{
                "provider": "openai",
                "source": "chatgpt-backend",
                "ok": true,
                "detail": "1 model(s)",
                "count": 1,
                "fetched_at": unlisted_since + 3600,
                "origin": "live"
            }],
            "models": [
                {
                    "provider": "openai",
                    "id": "gpt-6-astra",
                    "display_name": "GPT-6-Astra",
                    "class": "frontier",
                    "context_window": 400_000,
                    "effort_levels": ["low", "medium", "high", "xhigh", "max", "ultra"],
                    "prominence": 1,
                    "source": "chatgpt-backend",
                    "unlisted_since": unlisted_since
                },
                {
                    "provider": "openai",
                    "id": "gpt-5.6-sol",
                    "display_name": "GPT-5.6-Sol",
                    "prominence": 2,
                    "source": "chatgpt-backend"
                }
            ]
        }))
        .expect("serialize the discovery cache"),
    )
    .expect("write the discovery cache");
    let args = ["--permission-mode", "danger-full-access", "--model", "gpt-6-astra"];
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("OPENAI_API_KEY", "openai-picker-test-key"), ENGLISH_MENU],
    )
    .expect("spawn zo in PTY");

    run.wait_for(READY, TEST_TIMEOUT);
    let picker_at = run.output_len();
    run.send(b"/model\r").expect("open model picker");
    run.wait_for_screen_after(MODEL_MENU_TITLE, 40, picker_at, TEST_TIMEOUT);
    run.wait_for_after("gpt-5.6-sol", picker_at, TEST_TIMEOUT);
    run.wait_for_after(MODEL_MENU_FOOTER_END, picker_at, TEST_TIMEOUT);
    run.send(b"\x1b").expect("close model picker");
    run.wait_for_after("Ask zo to do anything", picker_at, TEST_TIMEOUT);
    let capture = run.finish();

    let screen = String::from_utf8_lossy(&capture[picker_at..]);
    assert!(!screen.contains("gpt-6-astra (current)"), "the unlisted row is offered: {screen:?}");
    assert!(!screen.contains("공급자 목록에서 빠짐"), "the picker names an unlisted row: {screen:?}");
    assert_eq!(service.request_bodies().await.len(), 0);
}

/// t-149288: under `modelUpdatePolicy: pinned` the shipped rows are the
/// list — a shipped row a list withdrew before the person pinned is offered
/// in `/model`, though the cache still holds that list's mark.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_model_picker_under_pinned_offers_a_shipped_row_an_earlier_list_withdrew() {
    let layout = Layout::new();
    layout.set_preference("modelUpdatePolicy", serde_json::json!("pinned"));
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start picker provider");
    let since = 1_788_791_108_u64;
    let cache_dir = layout.home.join("cache").join("model-catalog");
    fs::create_dir_all(&cache_dir).expect("discovery cache dir");
    fs::write(
        cache_dir.join("discovered.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "fetched_at": since,
            "reports": [{
                "provider": "openai",
                "source": "chatgpt-backend",
                "ok": true,
                "detail": "1 model(s)",
                "count": 1,
                "fetched_at": since,
                "origin": "live"
            }],
            "models": [{
                "provider": "openai",
                "id": "gpt-5.6-sol",
                "display_name": "GPT-5.6-Sol",
                "prominence": 1,
                "source": "chatgpt-backend"
            }],
            "withdrawn": [{"provider": "openai", "id": "gpt-5.3-codex-spark", "source": "chatgpt-backend", "since": since}]
        }))
        .expect("serialize the discovery cache"),
    )
    .expect("write the discovery cache");
    let args = ["--permission-mode", "danger-full-access", "--model", "gpt-5.3-codex-spark"];
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("OPENAI_API_KEY", "openai-picker-test-key"), ENGLISH_MENU],
    )
    .expect("spawn zo in PTY");

    run.wait_for(READY, TEST_TIMEOUT);
    let picker_at = run.output_len();
    run.send(b"/model\r").expect("open model picker");
    run.wait_for_screen_after(MODEL_MENU_TITLE, 40, picker_at, TEST_TIMEOUT);
    run.wait_for_screen_after("gpt-5.3-codex-spark (current)", 40, picker_at, TEST_TIMEOUT);
    run.send(b"\x1b").expect("close model picker");
    run.wait_for_after("Ask zo to do anything", picker_at, TEST_TIMEOUT);
    let _ = run.finish();
    assert_eq!(service.request_bodies().await.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_model_picker_does_not_leave_a_vertical_void_after_it_closes() {
    let layout = Layout::new();
    layout.set_preference("startScreen", serde_json::json!("line"));
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start picker provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[
            ("OPENAI_API_KEY", "openai-picker-test-key"),
            ("GOOGLE_API_KEY", "google-picker-test-key"),
            ("XAI_API_KEY", "xai-picker-test-key"),
            ("OLLAMA_BASE_URL", "http://127.0.0.1:11434"),
            ENGLISH_MENU,
        ],
    )
    .expect("spawn zo in PTY");
    // A real terminal answers crossterm's cursor-position query. Start the
    // inline viewport five rows from the bottom, as a busy pane does, instead
    // of exercising the harness's two-second no-terminal fallback at row zero.
    run.send(b"\x1b[35;1R").expect("answer cursor position query");

    run.wait_for(READY, TEST_TIMEOUT);
    let painted = Instant::now();
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let before = run.snapshot_output();
    let (before_gap, before_tail) = menu_gaps(&visible_row_occupancy(&before, 40));

    let picker_at = run.output_len();
    run.send(b"/model\r").expect("open model picker");
    run.wait_for_after(MODEL_MENU_FOOTER_END, picker_at, TEST_TIMEOUT);
    std::thread::sleep(LATE_OSC_WINDOW.saturating_sub(painted.elapsed()));
    let close_at = run.output_len();
    run.send(b"\x1b").expect("close model picker");
    run.wait_for_after(READY, close_at, TEST_TIMEOUT);
    run.wait_for_after("Full Access", close_at, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let after = run.snapshot_output();
    let after_rows = visible_row_occupancy(&after, 40);
    let (after_gap, after_tail) = menu_gaps(&after_rows);
    let _ = run.finish();
    // The slash suggestions and model menu can scroll rows the history ring cannot
    // restore. Painter::settle_on_the_floor leaves that room *below* the footer.
    // The /model history cell fills as many of those rows as it commits.
    let scrolled = settled_screen(&after, 40).transcript().len() - settled_screen(&before, 40).transcript().len();
    let committed = history_rows_raw(&after[before.len()..]).len();
    assert_eq!(after_tail + committed, before_tail + scrolled, "the popup's scroll is fully accounted for");

    // The raw bytes, for replaying through a terminal emulator when the
    // occupancy alone does not say what went where.
    if let Ok(path) = std::env::var("ZO_E2E_DUMP") {
        fs::write(&path, &after).expect("dump the capture");
    }

    assert!(
        before_gap <= MAX_INLINE_BLANK_ROWS && after_gap <= MAX_INLINE_BLANK_ROWS,
        "the transcript has an internal gap: before={before_gap}, after={after_gap}, occupied-after={after_rows:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_continue_replays_two_completed_turns_from_the_same_session() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start shared mock service");
    let args = interactive_args();

    let mut first = pty(&layout, &service.base_url(), &args);
    first.wait_for(READY, TEST_TIMEOUT);
    let first_turn_start = first.output_len();
    first
        .send(b"PARITY_SCENARIO:streaming_text first deterministic turn\r")
        .expect("send first turn");
    first.wait_for("Mock streaming says hello from the parity harness.", TEST_TIMEOUT);
    // The answer and composer can arrive in the same PTY read. Taking a
    // fresh offset after observing the answer would discard that prompt.
    first.wait_for_after("Ask zo to do anything", first_turn_start, TEST_TIMEOUT);
    let second_turn_start = first.output_len();
    first
        .send(b"PARITY_SCENARIO:streaming_text second deterministic turn\r")
        .expect("send second turn");
    first.wait_for_after(
        "Mock streaming says hello from the parity harness.",
        second_turn_start,
        TEST_TIMEOUT,
    );
    let _first_capture = first.finish();

    let resumed_args = [
        CONTINUE_ARGS[0],
        CONTINUE_ARGS[1],
        "danger-full-access",
    ];
    let mut resumed = pty(&layout, &service.base_url(), &resumed_args);
    resumed.wait_for("first deterministic turn", TEST_TIMEOUT);
    resumed.wait_for("second deterministic turn", TEST_TIMEOUT);
    resumed.wait_for_history_row("Mock streaming says hello from the parity harness.", TEST_TIMEOUT);
    resumed.wait_for_history_row("/find", TEST_TIMEOUT);
    let capture = resumed.finish();

    assert_history_golden(&capture, "continue", "continue replay", &layout);
    let requests = service.captured_requests().await;
    assert_mock_http_contract(&requests, 2);
    assert!(requests.iter().all(|request| request.scenario == "streaming_text"));
}

/// r24b — a session killed **between** a `tool_use` and its result must come
/// back on a request the Anthropic API would accept.
///
/// The window restores its panes with `zo --resume <id>` after a
/// restart, and a restart during a long autonomous run lands wherever the turn
/// happened to be. The worst landing spot is this one: the assistant's
/// `tool_use` is already appended to the transcript (zo persists it *before* it
/// runs the tool, so the record survives even a SIGKILL) while the result never
/// existed. Replay that verbatim and every later request carries a `tool_use`
/// with no `tool_result` — `400 invalid_request_error`, forever, because the
/// offending pair is in history. A night's work bricked by one restart.
///
/// The mock accepts anything, so the assertion is on the BODY, checked against
/// the API's own rules by [`e2e::contract`]; no real model is called, and no
/// real 400 needs to be provoked to know the body would earn one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_resume_after_a_tool_turn_died_mid_flight_sends_a_valid_request() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::parked_tool(
        PARKED_TOOL_SECONDS,
        "### Resumed\n\n- the session picked up after the kill\n",
    )
    .await
    .expect("start parked-tool script");
    let args = interactive_args();

    let mut doomed = pty(&layout, service.base_url(), &args);
    doomed.wait_for(READY, TEST_TIMEOUT);
    doomed
        .send(b"Run the long command and tell me when it lands\r")
        .expect("send the doomed tool prompt");
    // The window restart lands *here*: the tool_use is on disk, the tool is
    // still running, and nothing will ever write its result.
    let transcript = wait_for_transcript(&layout, "toolu_parked_e2e", TEST_TIMEOUT);
    doomed.kill9();
    let _ = doomed.finish();

    let killed = fs::read_to_string(&transcript).expect("read the killed transcript");
    assert!(
        killed.contains("toolu_parked_e2e"),
        "the killed transcript should keep the tool_use it had already settled",
    );
    assert!(
        !killed.contains("tool_result"),
        "the killed transcript must NOT have a result — that is the whole scenario:\n{killed}",
    );

    let session_id = session_id_of(&transcript);
    let resumed_args = [
        "--resume",
        session_id.as_str(),
        "--permission-mode",
        "danger-full-access",
    ];
    let mut resumed = pty(&layout, service.base_url(), &resumed_args);
    resumed.wait_for("Run the long command", TEST_TIMEOUT);
    let before_prompt = resumed.output_len();
    resumed
        .send(b"Never mind the command; just say you are back\r")
        .expect("send the prompt that has to survive");
    resumed.wait_for_after("picked up after the kill", before_prompt, TEST_TIMEOUT);
    let resumed_capture = resumed.finish();
    if std::env::var_os("ZO_E2E_DUMP_SHAPE").is_some() {
        for row in history_rows_raw(&resumed_capture) {
            eprintln!("[screen] {}", strip_ansi(&String::from_utf8_lossy(&row)));
        }
    }

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one doomed turn, one resumed turn");
    assert_wire_contract(&bodies[1], "the first request after a mid-tool death");
    assert!(
        bodies[1].contains("toolu_parked_e2e"),
        "the resumed request should still carry the interrupted call, sealed — not silently dropped:\n{}",
        contract::message_shape(&bodies[1]),
    );
}

/// r24b variant — the same restart, but during the assistant's *text*.
///
/// zo appends an assistant message only once the stream settles, so a death
/// here loses the partial answer entirely and leaves the user's prompt as the
/// last record. That is a different shape from the tool case (nothing to pair)
/// and it has its own way to earn a 400: the resumed turn appends a second user
/// message right behind the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_resume_after_the_answer_died_mid_stream_sends_a_valid_request() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::dribbled_text(
        dribbled_answer(),
        DRIBBLE_PIECES,
        Duration::from_millis(DRIBBLE_GAP_MS),
    )
    .await
    .expect("start dribbled-text script");
    let args = interactive_args();

    let mut doomed = pty(&layout, service.base_url(), &args);
    doomed.wait_for(READY, TEST_TIMEOUT);
    doomed
        .send(b"Answer at length so the restart can catch you talking\r")
        .expect("send the doomed text prompt");
    doomed.wait_for(DRIBBLE_HEAD, TEST_TIMEOUT);
    doomed.kill9();
    let capture = doomed.finish();
    assert!(
        find_bytes(&capture, DRIBBLE_TAIL.as_bytes()).is_none(),
        "the kill was too late — the whole answer had already landed",
    );

    let transcript = wait_for_transcript(&layout, "Answer at length", TEST_TIMEOUT);
    let killed = fs::read_to_string(&transcript).expect("read the killed transcript");
    let partial_text_persisted = killed.contains(DRIBBLE_HEAD);

    let session_id = session_id_of(&transcript);
    let resumed_args = [
        "--resume",
        session_id.as_str(),
        "--permission-mode",
        "danger-full-access",
    ];
    let mut resumed = pty(&layout, service.base_url(), &resumed_args);
    resumed.wait_for("Answer at length", TEST_TIMEOUT);
    let before_prompt = resumed.output_len();
    resumed
        .send(b"Say it again, shorter\r")
        .expect("send the prompt that has to survive");
    resumed.wait_for_after(DRIBBLE_TAIL, before_prompt, TEST_TIMEOUT);
    let _ = resumed.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one doomed turn, one resumed turn");
    assert_wire_contract(
        &bodies[1],
        &format!(
            "the first request after a mid-stream death (partial text persisted: {partial_text_persisted})"
        ),
    );
}

/// `--continue` must ride the same recovery as `--resume <id>`.
///
/// The window uses the explicit id, but a person at a terminal reaches for
/// `--continue`, and the two resolve the session through different code. If
/// only one of them seals the interrupted call, half the users of a killed
/// session still get the 400.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_continue_after_a_tool_turn_died_mid_flight_sends_a_valid_request() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::parked_tool(
        PARKED_TOOL_SECONDS,
        "### Continued\n\n- the newest session picked up after the kill\n",
    )
    .await
    .expect("start parked-tool script");
    let args = interactive_args();

    let mut doomed = pty(&layout, service.base_url(), &args);
    doomed.wait_for(READY, TEST_TIMEOUT);
    doomed
        .send(b"Run the long command and tell me when it lands\r")
        .expect("send the doomed tool prompt");
    wait_for_transcript(&layout, "toolu_parked_e2e", TEST_TIMEOUT);
    doomed.kill9();
    let _ = doomed.finish();

    let resumed_args = [CONTINUE_ARGS[0], CONTINUE_ARGS[1], "danger-full-access"];
    let mut resumed = pty(&layout, service.base_url(), &resumed_args);
    resumed.wait_for("Run the long command", TEST_TIMEOUT);
    let before_prompt = resumed.output_len();
    resumed
        .send(b"Never mind the command; just say you are back\r")
        .expect("send the prompt that has to survive");
    resumed.wait_for_after("picked up after the kill", before_prompt, TEST_TIMEOUT);
    let _ = resumed.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one doomed turn, one continued turn");
    assert_wire_contract(&bodies[1], "the first request after `--continue`");
}

/// r26 — the compaction SUMMARY request is a second door to the provider, and
/// a session killed mid-tool has to survive it too.
///
/// r24b proved the live turn is sealed: `Session::tool_consistent_messages`
/// answers the orphan `tool_use` a SIGKILL left behind, so ordinary requests
/// stay legal forever. The transcript is append-only, though, so the orphan
/// itself is permanent — and the compaction summary round-trip builds its body
/// from `CompactionPlan` slices, not from that sealed view. Before r26 it
/// carried the orphan straight out: an unattended run answered turn after turn
/// and then bricked at its first FULL compaction, hours later, with `400
/// tool_use ids were found without tool_result blocks`.
///
/// Driven at the real seam and read off the real wire: a killed tool turn, a
/// resume, a `/compact`, and the recorded summary BODY checked by the same
/// `e2e::contract` rules the r24b cases use. `/compact` rather than a shrunken
/// auto-compaction window because it fires on a threshold of its own
/// (`CompactionConfig::default`, 10k estimated tokens) — so exactly one summary
/// request exists to read, and the auto ladder is not part of the question.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_compaction_after_a_tool_turn_died_sends_a_valid_summary_request() {
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(e2e::measure::Plan {
        payload_lines: R26_PAYLOAD_LINES,
        // Long enough that "kill it while the tool runs" is not a race.
        child_sleep_secs: R26_PARKED_SECONDS,
        ..e2e::measure::Plan::default()
    })
    .await
    .expect("start r26 provider");
    let session_id = r26_kill_a_session_mid_tool(&layout, service.base_url());
    r26_resume_and_compact(&layout, service.base_url(), &session_id);

    let recorded = service.recorded().await;
    let summaries: Vec<&e2e::measure::Recorded> = recorded
        .iter()
        .filter(|row| row.compaction_summary)
        .collect();
    assert_eq!(
        summaries.len(),
        1,
        "exactly one summary round-trip: /compact fired once and the auto ladder \
         (default window) never did — got {} of {} requests",
        summaries.len(),
        recorded.len(),
    );
    let summary = summaries[0];

    // What the seal costs P5. The live request already carried it (r24b), so an
    // unsealed summary request diverged from the cached prefix at the orphan;
    // sealing both sides is what puts the shared prefix back. Printed, not
    // asserted: a mock invents its own cache accounting, but the SERIALIZED
    // prefix the provider matches on is real in every captured body.
    if let Some(live) = recorded
        .iter()
        .rev()
        .find(|row| !row.compaction_summary && row.at_ms < summary.at_ms)
    {
        let before = live.messages_json();
        let during = summary.messages_json();
        eprintln!(
            "[r26] summary request: {}B/{} messages · live request before it: {}B/{} messages \
             · shared serialized prefix {}B",
            during.len(),
            summary.message_count(),
            before.len(),
            live.message_count(),
            e2e::measure::shared_prefix_len(&before, &during),
        );
    }
    // The pin. Before the seal this body carried `toolu_r23_sleep` with nothing
    // answering it — the 400 the real API would have returned.
    assert_wire_contract(&summary.body, "the compaction summary request");
    assert!(
        summary.body.contains("toolu_r23_sleep"),
        "the interrupted call must reach the summarizer SEALED, not dropped — a \
         summary that never heard of it is a worse repair:\n{}",
        contract::message_shape(&summary.body),
    );

    if std::env::var_os("ZO_E2E_DUMP_SHAPE").is_some() {
        eprintln!(
            "[r26] summary body shape:\n{}",
            contract::message_shape(&summary.body)
        );
    }
}

/// r26 phase one — grow a session, then SIGKILL it between a `tool_use` and its
/// result. Returns the id `--resume` takes.
///
/// Asserts its own premises before handing the id on: a scenario that failed to
/// leave an orphan would make every later assertion vacuous.
fn r26_kill_a_session_mid_tool(layout: &Layout, base_url: &str) -> String {
    let args = interactive_args();
    let mut doomed = pty(layout, base_url, &args);
    doomed.wait_for(READY, TEST_TIMEOUT);
    // `measured_turn` waits for the turn AND for the screen to go quiet: a
    // prompt sent before that lands as a steer inside the running turn instead
    // of starting a new one, and the scenario needs a turn of its own to kill.
    for turn in 0..R26_TURNS_BEFORE_THE_KILL {
        measured_turn(
            &mut doomed,
            &format!("R23_BIG emit the payload ({turn})"),
            R26_TURN_TIMEOUT,
        );
    }
    // The restart lands HERE: the `tool_use` is on disk, the tool is still
    // sleeping, and nothing will ever write its result.
    doomed
        .send(b"R23_SLEEP while the window restarts\r")
        .expect("send the doomed tool prompt");
    let transcript = wait_for_transcript(layout, "toolu_r23_sleep", R26_TURN_TIMEOUT);
    doomed.kill9();
    let _ = doomed.finish();

    let killed = fs::read_to_string(&transcript).expect("read the killed transcript");
    assert!(
        killed.contains("toolu_r23_sleep"),
        "premise: the killed transcript keeps the tool_use it had already settled",
    );
    assert!(
        !killed
            .lines()
            .any(|line| line.contains("toolu_r23_sleep") && line.contains("tool_result")),
        "premise: the parked call has no result — that is the whole scenario:\n{killed:.4000}",
    );
    session_id_of(&transcript)
}

/// r26 phase two — resume the killed session, push the orphan out of the
/// preserved tail, and run `/compact`.
fn r26_resume_and_compact(layout: &Layout, base_url: &str, session_id: &str) {
    let resumed_args = [
        "--resume",
        session_id,
        "--permission-mode",
        "danger-full-access",
    ];
    let mut resumed = pty(layout, base_url, &resumed_args);
    resumed.wait_for("R23_BIG emit the payload (0)", R26_TURN_TIMEOUT);
    // More full turns, so the orphan is no longer inside the preserved tail
    // (`CompactionConfig::default` keeps the last four messages) and is
    // actually part of what gets summarized.
    for turn in 0..R26_TURNS_AFTER_THE_RESUME {
        measured_turn(
            &mut resumed,
            &format!("R23_BIG emit the payload again ({turn})"),
            R26_TURN_TIMEOUT,
        );
    }

    let before_compact = resumed.output_len();
    resumed.send(b"/compact\r").expect("run /compact");
    resumed.wait_for_after("compact:", before_compact, R26_TURN_TIMEOUT);
    let capture = resumed.finish();
    let screen = strip_ansi(&String::from_utf8_lossy(&capture));
    assert!(
        !screen.contains("compact failed"),
        "the compaction itself must finish: {}",
        screen
            .lines()
            .filter(|line| line.contains("compact"))
            .collect::<Vec<_>>()
            .join(" / "),
    );
}

/// Lines of tool output per `R23_BIG` turn.
///
/// Well past the 160 lines the wire compressor keeps of a bounded tool output
/// (`context_compression`: 120 head + 40 tail), so each turn contributes the
/// most a turn can — measured at ~17 kB of messages, ~4.3k estimated tokens.
const R26_PAYLOAD_LINES: usize = 400;
/// How many big turns land before and after the kill.
///
/// Four of them put the session past the 10k estimated tokens
/// `CompactionConfig::default` gates on, so `/compact` really summarizes
/// instead of answering "nothing to compact" — which would leave the test
/// green while measuring nothing. Split across the kill so the orphan sits in
/// the middle: past the four-message preserved tail (or it would never be
/// summarized) and past the head (or the shape would be degenerate).
const R26_TURNS_BEFORE_THE_KILL: usize = 2;
const R26_TURNS_AFTER_THE_RESUME: usize = 2;
/// Seconds the doomed tool parks for — long enough that the kill is not a race
/// on a fast machine, short enough that the stray `sleep` is gone before the
/// suite ends.
const R26_PARKED_SECONDS: u64 = 20;
/// A `R23_BIG` turn writes 400 lines through a real `bash` and streams them
/// back; the boot + replay of a resumed session is slower still. The shared
/// 10s [`TEST_TIMEOUT`] is for screens, not for these.
const R26_TURN_TIMEOUT: Duration = Duration::from_secs(60);

// ── t-10956: `/compact` runs off the screen's loop ──────────────────────────
//
// Before: both front-ends ran the summary round-trip synchronously on the loop
// that paints and reads keys. Measured on 1.1.32 and on 7401b973 alike: a
// 60 s summary left the terminal without a single byte for 59.5 s, Esc did
// nothing, and whatever was typed appeared only after it. On 2026-09-22 a
// person waited 27 s on a real one (102.8k tokens in, 8,196 out) and opened
// another pane.

/// A resumable transcript long enough to fold: `exchanges` question/answer
/// pairs, each message `lines` lines of about fifty characters, written the
/// way zo writes one. Answers the transcript's path.
fn write_long_transcript(
    layout: &Layout,
    session_id: &str,
    exchanges: usize,
    lines: usize,
) -> PathBuf {
    let dir = layout.sessions.join("sessions");
    fs::create_dir_all(&dir).expect("session directory");
    let path = dir.join(format!("{session_id}.jsonl"));
    let mut records = vec![serde_json::json!({
        "created_at_ms": 1_790_000_000_000_u64,
        "session_id": session_id,
        "type": "session_meta",
        "updated_at_ms": 1_790_000_000_000_u64,
        "version": 1,
    })];
    for exchange in 0..exchanges {
        let body = format!("fn synthetic_{exchange}(value: u64) -> u64 {{ value ^ {exchange} }}\n")
            .repeat(lines);
        for (role, text) in [
            ("user", format!("C10956 question {exchange}\n{body}")),
            ("assistant", format!("C10956 answer {exchange}\n{body}")),
        ] {
            let turn_index = records.len() - 1;
            records.push(serde_json::json!({
                "message": {"blocks": [{"text": text, "type": "text"}], "role": role},
                "turn_index": turn_index,
                "type": "message",
                "updated_at_ms": 1_790_000_000_000_u64,
            }));
        }
    }
    fs::write(&path, jsonl(&records)).expect("write the long transcript");
    path
}

/// Records as a transcript's lines: one JSON object a line.
fn jsonl(records: &[serde_json::Value]) -> String {
    let mut body = String::new();
    for record in records {
        body.push_str(&record.to_string());
        body.push('\n');
    }
    body
}

/// Wait until the service has received a compaction's summary request: the
/// `/compact` is then in flight, its summary still streaming.
async fn wait_for_summary_request(service: &ScriptedAnthropicService) {
    let deadline = Instant::now() + C10956_TIMEOUT;
    loop {
        if service
            .request_bodies()
            .await
            .iter()
            .any(|body| e2e::scripted::is_compaction_summary(body))
        {
            return;
        }
        assert!(Instant::now() < deadline, "no summary request reached the provider");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether the terminal received bytes in each of `beats` consecutive
/// windows of `beat` — a screen that is painting, not one held still.
fn painted_every_beat(run: &PtyRun, beats: usize, beat: Duration) -> Vec<usize> {
    let mut grown = Vec::with_capacity(beats);
    for _ in 0..beats {
        let before = run.output_len();
        std::thread::sleep(beat);
        grown.push(run.output_len() - before);
    }
    grown
}

/// What an interrupted `/compact` ends with, judged by order rather than by a
/// clock: the first word on how it ended, after `offset`, is the cancel line,
/// and no compacted line stands before it. A loaded machine answers the
/// interrupt late (t-78118: past a 4 s wait twice beside other gate jobs,
/// still reading "Compacting conversation…"); while the summary still
/// streams, late is not wrong. [`C10956_TIMEOUT`] only keeps a hung zo from
/// holding the suite.
fn wait_for_the_compact_to_end_cancelled(run: &mut PtyRun, offset: usize) {
    const CANCELLED: &[u8] = b"compact cancelled";
    const COMPACTED: &[u8] = b" removed \xc2\xb7 ";
    run.wait_until(offset, C10956_TIMEOUT, |after| {
        find_bytes(after, CANCELLED).is_some() || find_bytes(after, COMPACTED).is_some()
    });
    let output = run.snapshot_output();
    let after = &output[offset..];
    let cancelled = find_bytes(after, CANCELLED);
    let compacted = find_bytes(after, COMPACTED);
    assert!(
        cancelled.is_some() && compacted.is_none(),
        "the compaction ended compacted, not cancelled (cancel line at {cancelled:?}, compacted line at \
         {compacted:?}); output after the interrupt:\n{}",
        String::from_utf8_lossy(after)
    );
}

/// `/compact` over a long conversation while its summary is still streaming:
/// the screen keeps painting, Esc stops it, and the conversation is left
/// exactly as it was — the transcript byte for byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_compact_keeps_the_screen_live_and_esc_leaves_the_conversation_untouched() {
    let layout = Layout::new();
    let transcript = write_long_transcript(&layout, C10956_SESSION, C10956_EXCHANGES, C10956_LINES);
    let service = ScriptedAnthropicService::slow_summary("C10956 ok", C10956_PIECES, C10956_GAP)
        .await
        .expect("start the slow-summary provider");
    let args = ["--resume", C10956_SESSION, "--permission-mode", "danger-full-access"];
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(&format!("C10956 answer {}", C10956_EXCHANGES - 1), C10956_TIMEOUT);
    let before = fs::read(&transcript).expect("the transcript before /compact");

    run.send(b"/compact\r").expect("run /compact");
    wait_for_summary_request(&service).await;
    let grown = painted_every_beat(&run, C10956_BEATS, C10956_BEAT);
    assert!(
        grown.iter().all(|bytes| *bytes > 0),
        "the screen painted nothing for a whole beat while the summary streamed \
         (bytes per {C10956_BEAT:?}: {grown:?})"
    );

    let offset = run.output_len();
    run.send(b"\x1b").expect("press Esc");
    wait_for_the_compact_to_end_cancelled(&mut run, offset);
    let after = fs::read(&transcript).expect("the transcript after the cancel");
    assert!(
        before == after,
        "a cancelled /compact changed the conversation: {} bytes → {} bytes",
        before.len(),
        after.len()
    );
    let _ = run.finish();
}

/// `/compact` that is left to finish: the screen paints while the summary
/// streams, the result is reported, and the transcript is the compacted one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_compact_that_finishes_paints_while_it_works_and_reports_what_it_did() {
    let layout = Layout::new();
    let transcript = write_long_transcript(&layout, C10956_SESSION, C10956_EXCHANGES, C10956_LINES);
    let service = ScriptedAnthropicService::slow_summary("C10956 ok", C10956_PIECES, C10956_GAP)
        .await
        .expect("start the slow-summary provider");
    let args = ["--resume", C10956_SESSION, "--permission-mode", "danger-full-access"];
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(&format!("C10956 answer {}", C10956_EXCHANGES - 1), C10956_TIMEOUT);
    let before = fs::read(&transcript).expect("the transcript before /compact");

    let offset = run.output_len();
    run.send(b"/compact\r").expect("run /compact");
    wait_for_summary_request(&service).await;
    let grown = painted_every_beat(&run, C10956_BEATS, C10956_BEAT);
    assert!(
        grown.iter().all(|bytes| *bytes > 0),
        "the screen painted nothing for a whole beat while the summary streamed \
         (bytes per {C10956_BEAT:?}: {grown:?})"
    );
    run.wait_for_after(" removed · ", offset, C10956_TIMEOUT);
    let after = fs::read_to_string(&transcript).expect("the compacted transcript");
    assert!(
        after.len() < before.len() && after.contains("keep the board work going"),
        "the transcript is the compacted one ({} → {} bytes)",
        before.len(),
        after.len()
    );
    let _ = run.finish();
}

/// The plain front-end (a pane driven line by line, `--plain`) runs the same
/// `/compact`: an interrupt stops it and leaves the conversation as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_compact_stops_on_an_interrupt_and_leaves_the_conversation_untouched() {
    let layout = Layout::new();
    let transcript = write_long_transcript(&layout, C10956_SESSION, C10956_EXCHANGES, C10956_LINES);
    let service = ScriptedAnthropicService::slow_summary("C10956 ok", C10956_PIECES, C10956_GAP)
        .await
        .expect("start the slow-summary provider");
    let args = [
        "--plain",
        "--resume",
        C10956_SESSION,
        "--permission-mode",
        "danger-full-access",
    ];
    let mut run = pty(&layout, service.base_url(), &args);
    let before = fs::read(&transcript).expect("the transcript before /compact");
    run.send(b"/compact\r").expect("run /compact");
    wait_for_summary_request(&service).await;

    let offset = run.output_len();
    let pid = nix::unistd::Pid::from_raw(i32::try_from(run.pid()).expect("pid fits"));
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGINT).expect("interrupt zo");
    wait_for_the_compact_to_end_cancelled(&mut run, offset);
    let after = fs::read(&transcript).expect("the transcript after the interrupt");
    assert!(
        before == after,
        "an interrupted /compact changed the conversation: {} bytes → {} bytes",
        before.len(),
        after.len()
    );
    let _ = run.finish();
}

/// A conversation OpenAI's model wrote, the way zo records one: `call_…`
/// tool ids, reasoning items carried with their encrypted content, thinking
/// with no signature. Nothing in it comes from a real conversation.
fn write_gpt_transcript(layout: &Layout, session_id: &str) {
    let dir = layout.sessions.join("sessions");
    fs::create_dir_all(&dir).expect("session directory");
    let mut lines = vec![serde_json::json!({
        "created_at_ms": 1_790_000_000_000_u64,
        "session_id": session_id,
        "type": "session_meta",
        "updated_at_ms": 1_790_000_000_000_u64,
        "version": 1,
    })];
    let mut push = |message: serde_json::Value| {
        let turn_index = lines.len() - 1;
        lines.push(serde_json::json!({
            "message": message,
            "turn_index": turn_index,
            "type": "message",
            "updated_at_ms": 1_790_000_000_000_u64,
        }));
    };
    for step in 0..4 {
        let call = format!("call_c10956gpt{step:02}");
        push(serde_json::json!({
            "blocks": [{"text": format!("C10956 gpt question {step}"), "type": "text"}],
            "role": "user",
        }));
        push(serde_json::json!({
            "blocks": [
                {"signature": "", "thinking": format!("**Reading step {step}**"), "type": "thinking"},
                {"text": format!("Reading step {step}."), "type": "text"},
                {"id": call, "input": format!("{{\"path\":\"step{step}.txt\"}}"), "name": "read_file", "type": "tool_use"},
            ],
            "model": "gpt-6-astra",
            "reasoning_replay": serde_json::json!([{
                "call_id": call,
                "items": [{"content": [], "encrypted_content": "gAAAAC10956", "summary": [], "type": "reasoning"}],
            }]).to_string(),
            "role": "assistant",
            "usage": {"cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "input_tokens": 10, "output_tokens": 5},
        }));
        push(serde_json::json!({
            "blocks": [{"is_error": false, "output": format!("step {step} body"), "tool_name": "read_file", "tool_use_id": call, "type": "tool_result"}],
            "role": "tool",
        }));
        push(serde_json::json!({
            "blocks": [{"text": format!("C10956 gpt answer {step}"), "type": "text"}],
            "model": "gpt-6-astra",
            "role": "assistant",
        }));
    }
    fs::write(dir.join(format!("{session_id}.jsonl")), jsonl(&lines))
        .expect("write the gpt transcript");
}

/// The first request on Claude after a conversation GPT wrote (t-10956 §1.4):
/// one the Anthropic API takes — tool uses answered, no thinking block without
/// the signature Anthropic issued, none of OpenAI's encrypted reasoning — and
/// it is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_conversation_gpt_wrote_continues_on_claude() {
    let layout = Layout::new();
    write_gpt_transcript(&layout, C10956_GPT_SESSION);
    let service = ScriptedAnthropicService::text("C10956 continued on claude")
        .await
        .expect("start the provider");
    let args = [
        "--resume",
        C10956_GPT_SESSION,
        "--model",
        "claude-opus-5-5",
        "--permission-mode",
        "danger-full-access",
    ];
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for("C10956 gpt answer 3", C10956_TIMEOUT);
    let offset = run.output_len();
    run.send(b"C10956 go on\r").expect("send the next words");
    run.wait_for_after("C10956 continued on claude", offset, C10956_TIMEOUT);
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    let first = bodies
        .iter()
        .find(|body| body.contains("C10956 go on"))
        .expect("the first request after the switch");
    assert_wire_contract(first, "the first request on Claude after GPT");
    let parsed: serde_json::Value = serde_json::from_str(first).expect("a JSON body");
    let unsigned: Vec<&serde_json::Value> = parsed["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|block| {
            block["type"] == "thinking"
                && block["signature"].as_str().is_none_or(str::is_empty)
        })
        .collect();
    assert!(unsigned.is_empty(), "thinking Anthropic did not sign: {unsigned:?}");
    assert!(
        !first.contains("gAAAAC10956"),
        "OpenAI's encrypted reasoning never reaches Anthropic"
    );
}

const C10956_GPT_SESSION: &str = "session-1790000010956-1";
/// ③ (t-10956): a conversation larger than the next model's window is
/// compacted before the first request on it — a 1M-window model's
/// conversation taken up by a 200k one — and the request that follows fits
/// and is answered. The summary request cannot fit that window either; the
/// local fold ends the compaction, as it did before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_conversation_larger_than_the_next_models_window_is_compacted_before_it_is_sent() {
    let layout = Layout::new();
    write_long_transcript(&layout, C10956_WIDE_SESSION, C10956_WIDE_EXCHANGES, C10956_WIDE_LINES);
    let service = ScriptedAnthropicService::window(C10956_SMALL_WINDOW, "C10956 fits now")
        .await
        .expect("start the window-limited provider");
    let args = [
        "--resume",
        C10956_WIDE_SESSION,
        "--model",
        "claude-haiku-4-5-20251001",
        "--permission-mode",
        "danger-full-access",
    ];
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(&format!("C10956 answer {}", C10956_WIDE_EXCHANGES - 1), C10956_TIMEOUT);
    let offset = run.output_len();
    run.send(b"C10956 next\r").expect("send the next words");
    run.wait_for_after("C10956 fits now", offset, C10956_TIMEOUT);
    let screen = strip_ansi(&String::from_utf8_lossy(&run.finish()));

    let bodies = service.request_bodies().await;
    let turns: Vec<&String> = bodies
        .iter()
        .filter(|body| body.contains("C10956 next") && !e2e::scripted::is_compaction_summary(body))
        .collect();
    assert_eq!(turns.len(), 1, "one request carried the new words, and it fit the window");
    assert!(
        turns[0].len() / 4 <= C10956_SMALL_WINDOW,
        "{} estimated tokens against a {C10956_SMALL_WINDOW}-token window",
        turns[0].len() / 4
    );
    assert!(
        screen.contains("Compacted conversation"),
        "the compaction is said on screen"
    );
}

/// ③ (t-10956): a provider that serves less than the window zo was told — a
/// 200k ceiling under a model declared at 1M — refuses the request as too
/// long; zo learns the ceiling, compacts, and sends the request once more,
/// and that one is answered. Once: a second refusal would be surfaced, not
/// retried.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_provider_ceiling_below_the_declared_window_is_answered_by_one_compaction() {
    let layout = Layout::new();
    write_long_transcript(&layout, C10956_CEILING_SESSION, C10956_CEILING_EXCHANGES, C10956_WIDE_LINES);
    let service = ScriptedAnthropicService::window(C10956_CEILING, "C10956 fits now")
        .await
        .expect("start the window-limited provider");
    let args = [
        "--resume",
        C10956_CEILING_SESSION,
        "--model",
        "claude-opus-5-5",
        "--permission-mode",
        "danger-full-access",
    ];
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(&format!("C10956 answer {}", C10956_CEILING_EXCHANGES - 1), C10956_TIMEOUT);
    let offset = run.output_len();
    run.send(b"C10956 again\r").expect("send the next words");
    run.wait_for_after("C10956 fits now", offset, C10956_TIMEOUT);
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    let turns: Vec<usize> = bodies
        .iter()
        .filter(|body| body.contains("C10956 again") && !e2e::scripted::is_compaction_summary(body))
        .map(|body| body.len() / 4)
        .collect();
    assert_eq!(
        turns.len(),
        2,
        "the refused request and ONE resend after the compaction: {turns:?} estimated tokens"
    );
    assert!(turns[0] > C10956_CEILING && turns[1] <= C10956_CEILING, "{turns:?}");
}

const C10956_WIDE_SESSION: &str = "session-1790000010956-2";
const C10956_CEILING_SESSION: &str = "session-1790000010956-3";
/// Lines per message in the wide transcripts: about ten thousand characters.
const C10956_WIDE_LINES: usize = 200;
/// Exchanges past a 200k window (about 300k estimated tokens) and past a
/// 200k ceiling but inside the declared 1M (about 230k).
const C10956_WIDE_EXCHANGES: usize = 60;
const C10956_CEILING_EXCHANGES: usize = 46;
/// The smaller model's window, and the ceiling a provider serves under the
/// window declared for its model — the one measured on 2026-09-10 (`211352
/// tokens > 200000 maximum`).
const C10956_SMALL_WINDOW: usize = 200_000;
const C10956_CEILING: usize = 200_000;
const C10956_SESSION: &str = "session-1790000010956-0";
/// Exchanges in the long transcript, and lines per message: about 48k
/// characters, well past the 10k estimated tokens `CompactionConfig::default`
/// gates `/compact` on.
const C10956_EXCHANGES: usize = 24;
const C10956_LINES: usize = 30;
/// The summary is written in this many pieces this far apart — about ten
/// seconds, long enough to watch the screen and to press Esc inside it.
const C10956_PIECES: usize = 40;
const C10956_GAP: Duration = Duration::from_millis(250);
/// The screen is watched for this many beats of this length while the
/// summary streams; each must carry bytes.
const C10956_BEATS: usize = 3;
const C10956_BEAT: Duration = Duration::from_millis(700);
const C10956_TIMEOUT: Duration = Duration::from_secs(60);

/// Seconds the doomed tool parks for. Long enough that "kill it while the tool
/// runs" is not a race against a fast machine; short enough that the orphaned
/// `sleep` the kill leaves behind is gone before the suite ends.
const PARKED_TOOL_SECONDS: u32 = 12;
const DRIBBLE_PIECES: usize = 10;
/// Wide enough that "the head is on screen but the tail is not" survives a
/// loaded machine: the whole answer takes ~2.2s to arrive, so the kill has
/// most of a second of slack rather than a few frames of it.
const DRIBBLE_GAP_MS: u64 = 250;
const DRIBBLE_HEAD: &str = "opening fragment of the dying answer";
const DRIBBLE_TAIL: &str = "closing fragment nobody was supposed to reach";

/// A long answer whose first and last fragments are separately greppable, so a
/// test can say "the head arrived, the tail did not" without guessing at
/// timing.
fn dribbled_answer() -> String {
    let filler = (0..24)
        .map(|index| format!("- middle line {index} of the dying answer"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{DRIBBLE_HEAD}\n\n{filler}\n\n{DRIBBLE_TAIL}\n")
}

/// Fail with the body's shape when a request breaks the Anthropic contract.
///
/// The pairing rules are the pin. Role alternation is *reported* rather than
/// asserted: a killed session can leave two user messages in a row, and whether
/// that is worth changing is a separate question from whether the interrupted
/// tool call was sealed.
fn assert_wire_contract(body: &str, scenario: &str) {
    let found = contract::violations(body);
    let (fatal, reported): (Vec<_>, Vec<_>) = found
        .into_iter()
        .partition(|violation| violation.rule != Rule::RoleAlternation);
    for violation in &reported {
        eprintln!("[contract] {scenario}: {violation}");
    }
    // The measurement wants the shape even when the body is legal — "it passes"
    // and "here is what passed" are different findings.
    if std::env::var_os("ZO_E2E_DUMP_SHAPE").is_some() {
        eprintln!(
            "[contract] {scenario} shape:\n{}",
            contract::message_shape(body)
        );
    }
    assert!(
        fatal.is_empty(),
        "{scenario} breaks the Anthropic message contract:\n{}\nshape:\n{}",
        fatal
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
        contract::message_shape(body),
    );
}

/// Wait until some session transcript under the private session root contains
/// `needle`, and return its path.
///
/// Polling the file rather than the screen is what makes the kill deterministic:
/// the question is whether the record is DURABLE, and only the file can answer
/// that.
fn wait_for_transcript(layout: &Layout, needle: &str, timeout: Duration) -> PathBuf {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        for path in transcripts(&layout.sessions) {
            if fs::read_to_string(&path).is_ok_and(|body| body.contains(needle)) {
                return path;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no session transcript under {} ever contained {needle:?}",
            layout.sessions.display(),
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Every `.jsonl` transcript under the session root, whatever nesting the
/// registry chose.
fn transcripts(root: &std::path::Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "jsonl") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The id `--resume` takes, read back from the transcript's file name.
fn session_id_of(transcript: &std::path::Path) -> String {
    transcript
        .file_stem()
        .and_then(|stem| stem.to_str())
        .expect("transcript file name is UTF-8")
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_pipe_mode_keeps_the_append_only_exec_contract() {
    let layout = Layout::new();
    let service = MockAnthropicService::spawn()
        .await
        .expect("start pipe mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
        b"PARITY_SCENARIO:streaming_text pipe deterministic turn\n/exit\n",
    )
    .expect("run zo in pipe mode");
    assert!(output.status.success(), "pipe exited with {:?}", output.status);
    assert_golden_bytes(&mask_volatile(&output.stdout, &layout), "pipe", "pipe mode");
    assert!(!output.stdout.windows(7).any(|window| window == b"?2026h"));
    let requests = service.captured_requests().await;
    assert_mock_http_contract(&requests, 1);
}

/// A note this project holds reaches the turn that is about it, and costs the
/// cache nothing.
///
/// The claim has three halves and a mock provider can check all three, because
/// what reaches the wire is the whole question:
///
/// 1. a query that touches what a note is about puts the note in the request
///    body, and an unrelated query does not;
/// 2. the note rides as a transient block behind the newest user message,
///    never as a system section — the system blocks of two turns in one session
///    are byte-identical;
/// 3. so the prefix the provider caches never moves, which is the only reason
///    recalling notes on every turn is affordable at all.
///
/// (2) is the half that is easy to get wrong and expensive to get wrong. The
/// system blocks sit in front of every message cache breakpoint, so a note
/// written into the system prompt re-bills the entire transcript on every turn
/// it changes — a regression this runtime already paid for once
/// (`ConversationRuntime::transient_reminders`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recalled_note_reaches_its_turn_without_moving_the_cached_prefix() {
    let layout = Layout::new();
    plant_memory_notes(&layout);
    let service = MockAnthropicService::spawn()
        .await
        .expect("spawn mock anthropic service");

    // Two turns of ONE session. Two processes rather than two lines down one
    // pipe: a second line arriving while the first turn is still streaming is
    // steering, and joins that turn instead of opening another. `--continue`
    // reopens the same session, and reopening replays its system prompt
    // verbatim — which is the invariant under test, so replay is the right
    // second reading of it.
    let first = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
        b"PARITY_SCENARIO:streaming_text what breaks in crates/runtime/src/memory/recall.rs\n/exit\n",
    )
    .expect("run zo in pipe mode");
    assert!(first.status.success(), "first turn exited with {:?}", first.status);
    let second = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &[
            "--plain",
            "--stdin-lines",
            CONTINUE_ARGS[0],
            CONTINUE_ARGS[1],
            "danger-full-access",
        ],
        b"PARITY_SCENARIO:streaming_text write a haiku about the sea\n/exit\n",
    )
    .expect("resume zo in pipe mode");
    assert!(second.status.success(), "second turn exited with {:?}", second.status);

    let requests = service.captured_requests().await;
    assert_eq!(requests.len(), 2, "one request per turn");
    let bodies: Vec<serde_json::Value> = requests
        .iter()
        .map(|request| {
            serde_json::from_str(&request.raw_body).expect("the request body is JSON")
        })
        .collect();

    // (1) the notes are there when the turn is about them, and gone when it is
    //     not.
    let recalled = body_text(&bodies[0]);
    assert!(
        recalled.contains(RECALLED_NOTE),
        "a query touching what the notes are about must carry them:\n{recalled}"
    );
    // The second request carries the whole transcript, and turn one's notes are
    // a persisted message in it — that is the design (a reminder is absorbed
    // once and never re-billed). So the question is only about what THIS turn
    // appended: everything from its own user message onward.
    let unrelated = body_tail_after(&bodies[1], "write a haiku about the sea");
    assert!(
        !unrelated.contains(RECALLED_NOTE),
        "an unrelated query must append no note:\n{unrelated}"
    );

    // (2) and (3) — the system blocks did not move between the two turns, so
    // nothing behind them was re-billed.
    assert_eq!(
        bodies[0].get("system"),
        bodies[1].get("system"),
        "a recalled note must never reach the system blocks: they sit in front of \
         every message cache breakpoint, and moving them re-bills the whole \
         transcript"
    );
    let system = serde_json::to_string(bodies[0].get("system").expect("system blocks"))
        .expect("serialize system blocks");
    assert!(
        !system.contains(RECALLED_NOTE),
        "the notes ride as a transient block, not as a system section:\n{system}"
    );
}

/// How a line of the recalled-memory section opens for the notes
/// [`plant_memory_notes`] writes.
const RECALLED_NOTE: &str = "- [gotcha-recall-";

/// Plant six notes in this workspace's global project memory, all about one
/// file, so a query naming that file recalls them.
fn plant_memory_notes(layout: &Layout) {
    use std::fmt::Write as _;

    // Canonicalized first: on macOS the temp root is `/var/...` here and
    // `/private/var/...` inside the child, and the project slug is a hash of
    // the path — plant under the wrong one and the store is simply never read.
    let cwd = fs::canonicalize(&layout.cwd).expect("canonical workspace");
    let root = runtime::memory::paths::memory_project_root(&cwd);
    let memory = layout
        .home
        .join("projects")
        .join(runtime::project_slug(&root))
        .join("memory");
    fs::create_dir_all(&memory).expect("memory store");
    let lessons = [
        ("gotcha-recall-locale-grep", "grep over crates/runtime/src/memory/recall.rs needs LC_ALL=C"),
        ("gotcha-recall-index-stale", "the recall index in crates/runtime/src/memory/recall.rs goes stale after a write"),
        ("workflow-recall-verify", "verify crates/runtime/src/memory/recall.rs with cargo test -p runtime --lib"),
        ("gotcha-recall-snippet-cap", "snippets from crates/runtime/src/memory/recall.rs are byte-capped, not line-capped"),
        ("constraint-recall-reserve", "crates/runtime/src/memory/recall.rs must keep the compaction reserve"),
        ("preference-recall-tokens", "prefer token overlap over embeddings in crates/runtime/src/memory/recall.rs"),
    ];
    let mut index = String::from("# Zo memory\n\n");
    for (slug, summary) in lessons {
        let _ = writeln!(index, "- [{slug}]({slug}.md) — {summary}");
        fs::write(
            memory.join(format!("{slug}.md")),
            format!("# {summary}\n\n{summary}. Recorded by the dreamer.\n"),
        )
        .expect("memory entry");
    }
    fs::write(memory.join("MEMORY.md"), index).expect("memory index");
}

/// Every `text` in a request body's messages, joined — where a transient
/// reminder lands.
fn body_text(body: &serde_json::Value) -> String {
    body_messages(body).join("")
}

/// What one turn appended: the messages from the one carrying `marker` onward.
fn body_tail_after(body: &serde_json::Value, marker: &str) -> String {
    let messages = body_messages(body);
    let start = messages
        .iter()
        .rposition(|message| message.contains(marker))
        .unwrap_or(0);
    messages[start..].join("")
}

fn body_messages(body: &serde_json::Value) -> Vec<String> {
    body.get("messages")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(|message| {
            let mut text = String::new();
            collect_text(message, &mut text);
            text
        })
        .collect()
}

fn collect_text(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::String(string) => {
            out.push_str(string);
            out.push('\n');
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_text(item, out);
            }
        }
        serde_json::Value::Object(fields) => {
            for (key, field) in fields {
                if key == "text" || key == "content" {
                    collect_text(field, out);
                }
            }
        }
        _ => {}
    }
}

/// Visible text of a captured frame, for eyeballing a cell in a failure.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            chars.next();
        }
    }
    out
}

// ---------------------------------------------------------------------------
// r23 — the three things `docs/analysis/loop-prompt.md` queue C never measured:
// a real turn's CPU, a session long enough to compact more than once, and
// several children at once.  All three are MEASUREMENTS: `#[ignore]`d, they
// print and assert only the shape that would make the numbers meaningless.
// `docs/analysis/perf-r23.md` carries the readings.
// ---------------------------------------------------------------------------

fn measure_env<T: std::str::FromStr>(name: &str, fallback: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(fallback)
}

/// The repaint ruler of `docs/captures/frame-diff-r10.md`, as a function.
///
/// Returns `(bytes, committed_lines, erase_line, frames)`.  Two calls at two
/// sizes give the marginal cost; ONE call gives a ratio dominated by the turn's
/// fixed cost, which is how `frame-diff-r9.md` came to the wrong conclusion.
fn repaint_ruler(capture: &[u8]) -> (usize, usize, usize, usize) {
    let needle = b"\r\n\x1b[39;49m\x1b[K";
    (
        capture.len(),
        capture.windows(needle.len()).filter(|w| *w == needle).count(),
        capture.windows(3).filter(|w| *w == b"\x1b[K").count(),
        capture.windows(8).filter(|w| *w == b"\x1b[?2026h").count(),
    )
}

/// Send one prompt, wait for the scripted answer, and return its wall clock.
///
/// The answer text landing on screen is NOT the end of the turn: the REPL is
/// still inside it for a while afterwards, and a prompt typed in that window
/// becomes a **steer** folded into the running turn instead of a new one. That
/// is not a defect — it is the mid-turn steering path — but a measurement that
/// walks into it counts N prompts and gets far fewer turns, with the wall clock
/// of the ones that did run silently averaged over all of them.
///
/// So the driver waits for the marker (that is the turn's wall clock) and then
/// waits for the terminal to go QUIET before typing again. Quiet is a sound
/// idle test here because an idle zo frame emits zero bytes
/// (`perf-r11.md` §1) while a live turn keeps redrawing its spinner.
fn measured_turn(run: &mut PtyRun, prompt: &str, timeout: Duration) -> Duration {
    let offset = run.output_len();
    let mut line = prompt.as_bytes().to_vec();
    line.push(b'\r');
    let started = std::time::Instant::now();
    run.send(&line).expect("send measured prompt");
    run.wait_for_after(e2e::measure::TURN_SETTLED, offset, timeout);
    let elapsed = started.elapsed();
    wait_until_quiet(run, Duration::from_millis(500), timeout);
    elapsed
}

/// Block until the child has emitted nothing for `quiet_for`.
fn wait_until_quiet(run: &PtyRun, quiet_for: Duration, timeout: Duration) {
    let deadline = std::time::Instant::now() + timeout;
    let mut last = run.output_len();
    let mut since = std::time::Instant::now();
    while since.elapsed() < quiet_for {
        assert!(
            std::time::Instant::now() < deadline,
            "the session never went quiet — every prompt after this one would be a steer"
        );
        std::thread::sleep(Duration::from_millis(25));
        let now = run.output_len();
        if now != last {
            last = now;
            since = std::time::Instant::now();
        }
    }
}

/// r23 (1) — how much of a real tool turn is zo COMPUTING?
///
/// `perf-r9.md` left "CPU profile" unmeasured and `perf-r11.md` only ever
/// profiled *startup*.  The question a long autonomous session actually asks is
/// what a turn costs while it runs, and the first thing to establish is the
/// split: a turn that is 95% waiting has no frame worth optimizing, however
/// tall it looks in a profiler that counts wall clock.
///
/// `cpu / wall` from `ps` answers that without any attribution at all, so it is
/// the number this prints first.  For attribution, set `MEASURE_SAMPLE` to a
/// path and macOS `sample` runs against the same window — but note the release
/// profile sets `strip = "symbols"`, so a stripped build profiles as addresses.
/// Build with `CARGO_PROFILE_RELEASE_STRIP=none` for a readable report; the
/// stripped and unstripped binaries are otherwise identical (strip is a
/// post-link step, not a codegen change).
///
/// ```text
/// MEASURE_SECONDS=8 cargo test --release -p zo-ide --test e2e_hermetic \
///     r23_turn_cpu -- --ignored --nocapture
/// ```
#[ignore = "measurement, not a contract"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r23_turn_cpu() {
    let plan = e2e::measure::Plan {
        tools: measure_env("MEASURE_TOOLS", 8),
        ..e2e::measure::Plan::default()
    };
    let seconds: u64 = measure_env("MEASURE_SECONDS", 8);
    let layout = Layout::new();
    layout.fixture("r23 fixture\n");
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start r23 provider");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);

    // One warm-up turn first: allocator arenas, the lazily built caches, and
    // the first provider connection all land on turn 1, and folding them into
    // the average is how a warm-up gets reported as a steady-state cost.
    let turn_timeout = Duration::from_secs(measure_env("MEASURE_TURN_TIMEOUT", 60_u64));
    let warm_up = measured_turn(&mut run, "R23_TOOLS warm up the turn path", turn_timeout);

    // An IDLE control first. The frame loop runs whether or not a turn does,
    // and without this reading its cost would be folded into the turn's and
    // reported as work the turn caused.
    let idle_seconds = 3_u64;
    let idle_before = run.cpu_ms().expect("the child is still alive");
    let idle_started = std::time::Instant::now();
    while idle_started.elapsed() < Duration::from_secs(idle_seconds) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let idle_wall = idle_started.elapsed();
    let idle_cpu = run
        .cpu_ms()
        .expect("the child is still alive")
        .saturating_sub(idle_before);

    let sampler = std::env::var("MEASURE_SAMPLE").ok().map(|path| {
        std::process::Command::new("sample")
            .args([
                run.pid().to_string(),
                seconds.to_string(),
                "-file".to_string(),
                path.clone(),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn sample")
    });

    let cpu_before = run.cpu_ms().expect("the child is still alive");
    let wall_started = std::time::Instant::now();
    let mut turns = Vec::new();
    while wall_started.elapsed() < Duration::from_secs(seconds) {
        turns.push(measured_turn(
            &mut run,
            "R23_TOOLS run the probe set",
            turn_timeout,
        ));
    }
    let wall = wall_started.elapsed();
    let cpu_after = run.cpu_ms().expect("the child is still alive");
    let cpu = cpu_after.saturating_sub(cpu_before);

    // The turn's own wall clock is prompt → answer; the rest of the window is
    // this driver's quiet gate and belongs to neither zo nor the turn.
    let turn_wall: u128 = turns.iter().map(Duration::as_millis).sum();
    let idle_share = u128::from(idle_cpu) * wall.as_millis() / (idle_wall.as_millis().max(1));
    let turn_cpu = u128::from(cpu).saturating_sub(idle_share);
    let turns_count = turns.len().max(1) as u128;
    let fastest = turns.iter().min().copied().unwrap_or_default();
    let slowest = turns.iter().max().copied().unwrap_or_default();
    eprintln!(
        "[r23-cpu] tools={} turns={} warm_up={}ms",
        plan.tools,
        turns.len(),
        warm_up.as_millis(),
    );
    eprintln!(
        "[r23-cpu] idle control: {idle_cpu}ms cpu over {}ms wall = {}% of one core",
        idle_wall.as_millis(),
        u128::from(idle_cpu) * 100 / idle_wall.as_millis().max(1),
    );
    eprintln!(
        "[r23-cpu] window: wall={}ms (turns {turn_wall}ms + driver gate {}ms) cpu={cpu}ms \
         (idle share {idle_share}ms, turns {turn_cpu}ms)",
        wall.as_millis(),
        wall.as_millis().saturating_sub(turn_wall),
    );
    eprintln!(
        "[r23-cpu] per turn: wall={}ms cpu={}ms → zo COMPUTES {}% of a turn, waits {}%  \
         (spread {}..{}ms)",
        turn_wall / turns_count,
        turn_cpu / turns_count,
        turn_cpu * 100 / turn_wall.max(1),
        100_u128.saturating_sub(turn_cpu * 100 / turn_wall.max(1)),
        fastest.as_millis(),
        slowest.as_millis(),
    );
    if let Some(mut sampler) = sampler {
        let _ = sampler.wait();
        eprintln!("[r23-cpu] sample report written");
    }
    let capture = run.finish();
    let (bytes, lines, el, frames) = repaint_ruler(&capture);
    eprintln!("[r23-cpu] repaint bytes={bytes} committed_lines={lines} EL={el} frames={frames}");
    assert!(!turns.is_empty(), "no turn completed inside the window");
}

/// r23 (2) — a session long enough for compaction to fire more than once.
///
/// `long_session_rss` runs twelve turns, which is enough to show the resident
/// set flattening and not nearly enough to compact.  This one drives the
/// session at a deliberately small compaction window
/// (`CLAUDE_CODE_AUTO_COMPACT_WINDOW`) so the ladder — microcompact, then the
/// full summarize-and-replace round — fires repeatedly inside a test's patience.
///
/// Shrinking the WINDOW rather than the transcript is what keeps this honest:
/// every tier is a percentage of that window, so the ladder's *shape* is the
/// shipped one and only its scale moves.
///
/// ```text
/// MEASURE_TURNS=40 MEASURE_WINDOW=60000 cargo test --release -p zo-ide \
///     --test e2e_hermetic r23_long_session -- --ignored --nocapture
/// ```
#[ignore = "measurement, not a contract"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r23_long_session() {
    let plan = e2e::measure::Plan {
        payload_lines: measure_env("MEASURE_PAYLOAD_LINES", 90),
        ..e2e::measure::Plan::default()
    };
    let turns: usize = measure_env("MEASURE_TURNS", 40);
    let window: u64 = measure_env("MEASURE_WINDOW", 60_000);
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start r23 provider");
    let args = interactive_args();
    let window_text = window.to_string();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("CLAUDE_CODE_AUTO_COMPACT_WINDOW", window_text.as_str())],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);

    let turn_timeout = Duration::from_secs(60);
    let mut samples = Vec::new();
    for turn in 1..=turns {
        let elapsed = measured_turn(&mut run, "R23_BIG emit the payload", turn_timeout);
        let rss = run.rss_kib().expect("the child is still alive");
        // The footer already carries the occupancy the ladder gates on, so the
        // measurement reads zo's own number instead of re-deriving one that
        // could disagree with it.
        let left = context_left_percent(&run.snapshot_output()).unwrap_or(0);
        samples.push((elapsed.as_millis(), rss));
        eprintln!(
            "[r23-long] turn {turn:3}: wall={}ms rss={rss} KiB context_used={}%",
            elapsed.as_millis(),
            100_u32.saturating_sub(left),
        );
    }
    let capture = run.finish();

    let half = samples.len() / 2;
    let first_rss = samples[0].1;
    let mid_rss = samples[half].1;
    let last_rss = samples[samples.len() - 1].1;
    eprintln!(
        "[r23-long] RSS {first_rss} -> {last_rss} KiB over {} turns · first half +{} · second half +{}",
        samples.len(),
        mid_rss.saturating_sub(first_rss),
        last_rss.saturating_sub(mid_rss),
    );
    let wall_early: u128 = samples[..half].iter().map(|(wall, _)| wall).sum();
    let wall_late: u128 = samples[half..].iter().map(|(wall, _)| wall).sum();
    eprintln!(
        "[r23-long] wall per turn: first half {}ms · second half {}ms",
        wall_early / half.max(1) as u128,
        wall_late / (samples.len() - half).max(1) as u128,
    );

    eprintln!(
        "[r23-long] footer 'context left' readings, in order: {:?}",
        context_left_readings(&capture)
    );

    // Microcompaction is only visible on the screen; full compaction is only
    // visible on the wire.  Count both from the place that actually sees them.
    let screen = String::from_utf8_lossy(&capture);
    let trims = screen.matches("Context trim").count();
    let recorded = service.recorded().await;
    let summaries: Vec<usize> = recorded
        .iter()
        .enumerate()
        .filter(|(_, row)| row.compaction_summary)
        .map(|(index, _)| index)
        .collect();
    eprintln!(
        "[r23-long] window={window} requests={} microcompact_notices={trims} full_compactions={}",
        recorded.len(),
        summaries.len(),
    );

    report_compaction_prefixes(&recorded, &summaries);

    dump_request_bodies(&recorded);

    report_request_ledger(&layout.home);

    assert!(
        samples.len() == turns,
        "a turn was lost — the numbers above describe a different session"
    );
}

/// Every distinct occupancy the footer showed, in order.
///
/// A measurement that derives its own percentage can disagree with the one on
/// the user's screen; this reads zo's own number, and if it never moves that is
/// itself the finding — the footer takes the PROVIDER's reported usage
/// (`RenderBlock::Usage.ctx_tokens`), so a mock that answers with a constant
/// makes a 70-turn session read `100% context left` forever.
fn context_left_readings(capture: &[u8]) -> Vec<u32> {
    let text = String::from_utf8_lossy(capture);
    let mut seen: Vec<u32> = Vec::new();
    let mut rest = text.as_ref();
    while let Some(at) = rest.find("% context left") {
        let digits: String = rest[..at]
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if let Ok(value) = digits.parse::<u32>() {
            if seen.last() != Some(&value) {
                seen.push(value);
            }
        }
        rest = &rest[at + "% context left".len()..];
    }
    seen
}

/// What one compaction costs the PREFIX.
///
/// A mock invents its own `cache_creation` / `cache_read`, so reading those
/// back would be circular; the provider matches serialized prefixes, and those
/// are real in every captured body.
fn report_compaction_prefixes(recorded: &[e2e::measure::Recorded], summaries: &[usize]) {
    for index in summaries {
        let summary = &recorded[*index];
        let Some(previous) = recorded[..*index].iter().rev().find(|row| !row.compaction_summary)
        else {
            continue;
        };
        let before = previous.messages_json();
        let during = summary.messages_json();
        let shared_summary = e2e::measure::shared_prefix_len(&before, &during);
        eprintln!(
            "[r23-long] compaction at request {index} (t={}ms, {}ms after the live request before it): \
             live_before={}B/{}msg summary_request={}B/{}msg shared_prefix={shared_summary}B ({}%)",
            summary.at_ms,
            summary.at_ms.saturating_sub(previous.at_ms),
            before.len(),
            previous.message_count(),
            during.len(),
            summary.message_count(),
            shared_summary * 100 / before.len().max(1),
        );
        if let Some(after) = recorded[*index + 1..].iter().find(|row| !row.compaction_summary) {
            let after_json = after.messages_json();
            let shared_after = e2e::measure::shared_prefix_len(&before, &after_json);
            eprintln!(
                "[r23-long]   next live request={}B/{}msg shared_prefix_with_before={shared_after}B ({}%)",
                after_json.len(),
                after.message_count(),
                shared_after * 100 / before.len().max(1),
            );
        }
    }
}

/// Write every captured body out, so a divergence between a live request and
/// the summary request that follows it can be read byte by byte instead of
/// guessed at from a percentage.
fn dump_request_bodies(recorded: &[e2e::measure::Recorded]) {
    if let Ok(dir) = std::env::var("MEASURE_DUMP") {
        let dir = PathBuf::from(dir);
        fs::create_dir_all(&dir).expect("dump directory");
        for (index, row) in recorded.iter().enumerate() {
            let tag = if row.compaction_summary { "summary" } else { "live" };
            fs::write(dir.join(format!("{index:03}-{tag}.json")), &row.body)
                .expect("dump request body");
        }
        eprintln!("[r23-long] dumped {} request bodies to {}", recorded.len(), dir.display());
    }
}

/// The per-request ledger this build gained (edc9f92), from the private config
/// home — so it describes this run and nothing else.
fn report_request_ledger(home: &std::path::Path) {
    let ledger = find_requests_ledger(home);
    match ledger {
        Some(path) => {
            let rows = fs::read_to_string(&path).unwrap_or_default();
            eprintln!(
                "[r23-long] requests.jsonl rows={} at {}",
                rows.lines().filter(|line| !line.trim().is_empty()).count(),
                path.display()
            );
            for line in rows.lines().take(4) {
                eprintln!("[r23-long]   {line}");
            }
        }
        None => eprintln!("[r23-long] requests.jsonl absent under the private config home"),
    }
}

/// Last `N% context left` the footer printed, as zo itself computed it.
fn context_left_percent(capture: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(capture);
    let at = text.rfind("% context left")?;
    let head = &text[..at];
    let digits: String = head
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

/// Find this run's `requests.jsonl` under the private config home.
fn find_requests_ledger(home: &std::path::Path) -> Option<PathBuf> {
    let root = home.join("cache").join("prompt-cache");
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let candidate = entry.path().join("requests.jsonl");
        let Ok(meta) = fs::metadata(&candidate) else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if newest.as_ref().is_none_or(|(best, _)| modified > *best) {
            newest = Some((modified, candidate));
        }
    }
    newest.map(|(_, path)| path)
}

/// r23 (3) — several children at once.
///
/// Sub-agents run on detached OS threads inside the same zo process, so the
/// parent's resident set and CPU already contain them; what the measurement has
/// to establish first is whether three children actually run *at once*, because
/// a serialized fan-out would make every other number here describe a different
/// machine than the one the roadmap is asking about.
///
/// Read TWO sizes.  One child and three children give the marginal cost of one
/// more; a single reading cannot separate it from the turn's fixed cost — the
/// same correction `frame-diff-r10.md` had to make for the repaint ruler.
///
/// ```text
/// MEASURE_CHILDREN=1 cargo test --release -p zo-ide --test e2e_hermetic \
///     r23_concurrent_children -- --ignored --nocapture
/// MEASURE_CHILDREN=3 ...
/// ```
#[ignore = "measurement, not a contract"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r23_concurrent_children() {
    let plan = e2e::measure::Plan {
        children: measure_env("MEASURE_CHILDREN", 3),
        child_sleep_secs: measure_env("MEASURE_CHILD_SLEEP", 3),
        background: measure_env("MEASURE_BACKGROUND", false),
        ..e2e::measure::Plan::default()
    };
    let layout = Layout::new();
    let service = e2e::measure::MeasureService::start(plan)
        .await
        .expect("start r23 provider");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);

    let idle_rss = run.rss_kib().expect("alive");
    let idle_threads = run.thread_count().unwrap_or_default();
    let cpu_before = run.cpu_ms().expect("alive");

    run.send(b"R23_SPAWN delegate the survey\r").expect("send");
    let started = std::time::Instant::now();
    let deadline = started + Duration::from_secs(180);
    let mut peak_rss = idle_rss;
    let mut peak_threads = idle_threads;
    // Watch the WIRE, not the screen. A child's report is rendered into the
    // parent's transcript, so a screen marker cannot say whether the third
    // child has finished or the first one merely printed.
    let wanted = plan.children * 2;
    loop {
        let child_requests = service
            .recorded()
            .await
            .iter()
            .filter(|row| row.opens_with("R23_SLEEP"))
            .count();
        if child_requests >= wanted {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "only {child_requests} of {wanted} child requests arrived"
        );
        peak_rss = peak_rss.max(run.rss_kib().unwrap_or(peak_rss));
        peak_threads = peak_threads.max(run.thread_count().unwrap_or(peak_threads));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let wall = started.elapsed();
    let cpu = run.cpu_ms().expect("alive").saturating_sub(cpu_before);
    let settled_rss = run.rss_kib().expect("alive");
    let recorded = service.recorded().await;
    let capture = run.finish();
    let (bytes, lines, el, frames) = repaint_ruler(&capture);

    // When each child STARTED, from the request that carried its sleep. Three
    // starts inside a few milliseconds is concurrency; three starts a sleep
    // apart is a queue, and the difference is invisible in a total.
    let mut starts: Vec<u128> = recorded
        .iter()
        .filter(|row| row.opens_with("R23_SLEEP") && row.message_count() == 1)
        .map(|row| row.at_ms)
        .collect();
    starts.sort_unstable();
    let spread = starts
        .last()
        .zip(starts.first())
        .map_or(0, |(last, first)| last - first);

    eprintln!(
        "[r23-children] children={} background={} sleep={}s → wall={}ms cpu={cpu}ms cpu/wall={}%",
        plan.children,
        plan.background,
        plan.child_sleep_secs,
        wall.as_millis(),
        u128::from(cpu) * 100 / wall.as_millis().max(1),
    );
    eprintln!(
        "[r23-children] child starts at {starts:?} ms · spread={spread}ms → {}",
        if spread < u128::from(plan.child_sleep_secs) * 500 {
            "CONCURRENT"
        } else {
            "SERIALIZED"
        }
    );
    eprintln!(
        "[r23-children] rss idle={idle_rss} peak={peak_rss} settled={settled_rss} KiB \
         (+{} KiB peak over idle) · threads idle={idle_threads} peak={peak_threads} \
         · requests={}",
        peak_rss.saturating_sub(idle_rss),
        recorded.len(),
    );
    eprintln!(
        "[r23-children] repaint bytes={bytes} committed_lines={lines} EL={el} frames={frames}"
    );
    assert!(
        starts.len() == plan.children,
        "expected {} children to start, saw {}",
        plan.children,
        starts.len()
    );
}

/// A command that makes its own process group the terminal's foreground group
/// and exits — what an interactive shell does when it comes up under a test.
/// Only a process that shares zo's controlling terminal can; `/dev/tty` is
/// that terminal. SIGTTOU is ignored so the call is allowed from a background
/// group, as a job-control shell arranges for itself.
const TERMINAL_THIEF: &str = "perl -e '$SIG{TTOU} = \"IGNORE\"; use POSIX (); \
open(my $tty, \"+<\", \"/dev/tty\") or exit 0; \
POSIX::tcsetpgrp(fileno($tty), getpgrp()) or exit 3; exit 0'";

/// A tool that takes the terminal must not take the pane's input with it.
///
/// Before: the thief's group died with the tool, every read of the terminal
/// failed with `EIO`, crossterm's event thread retried the read forever
/// without waking the app, and the pane sat with a composer that echoed
/// nothing while one core spun ("zo 지금 인풋창에 아무것도 입력안됨",
/// 2026-09-03). zo takes the terminal back on the size tick — so a key typed
/// after the turn shows up in the composer as it always did.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_tool_that_takes_the_terminal_does_not_take_the_pane_input() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::bash(TERMINAL_THIEF, "the thief is gone\n")
        .await
        .expect("start bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
    )
    .expect("spawn zo on its own terminal");

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the thief once, then say it is gone\r")
        .expect("send tool prompt");
    run.wait_for("the thief is gone", TEST_TIMEOUT);

    // The thief is gone and so, until the next size tick, is the terminal.
    // Typing must still reach the composer.
    run.send(b"still typing here").expect("type after the tool");
    run.wait_for_screen("still typing here", 40, TEST_TIMEOUT);
    let _ = run.finish();
}

/// [`TERMINAL_THIEF`], two seconds later and from the background: a command the
/// tool has already returned from. Only a process that shares zo's controlling
/// terminal can; the subshell's output is thrown away so the tool does not
/// wait for it.
const DELAYED_TERMINAL_THIEF: &str = "(sleep 2; perl -e '$SIG{TTOU} = \"IGNORE\"; use POSIX (); \
open(my $tty, \"+<\", \"/dev/tty\") or exit 0; \
POSIX::tcsetpgrp(fileno($tty), getpgrp()) or exit 3; exit 0') >/dev/null 2>&1 &";

/// A terminal taken while zo idles is taken back, within the bound the idle
/// look keeps (t-17057).
///
/// The one-second size poll that healed this woke an idle zo 3.2 times a
/// second; the idle look is now at every wake and, when nothing wakes zo,
/// `IDLE_TEND` (thirty seconds) after the last. A stray that takes the foreground
/// group after the turn is over — no key ever arrives to tell zo — is the case
/// only that look can heal, so the bound is pinned here: what is typed after
/// the strike reaches the composer within it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_terminal_taken_while_zo_idles_is_taken_back_within_the_idle_bound() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::bash(DELAYED_TERMINAL_THIEF, "the thief is gone\n")
        .await
        .expect("start bash script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
    )
    .expect("spawn zo on its own terminal");

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Start the thief in the background, then say it is gone\r")
        .expect("send tool prompt");
    run.wait_for("the thief is gone", TEST_TIMEOUT);

    // The turn is over and zo idles. The thief strikes two seconds after its
    // command returned; by four it has, and nothing wakes zo.
    tokio::time::sleep(Duration::from_secs(4)).await;
    run.send(b"typed after the strike").expect("type after the strike");
    // The painter writes the cells that changed, so the words are read off the
    // screen, as the neighbouring test reads its own (t-17056).
    run.wait_for_screen("typed after the strike", 40, Duration::from_secs(45));
    let _ = run.finish();
}

/// A pane the window closes under zo ends the way `/exit` ends it — never as a
/// panic.
///
/// Closing a pane closes the terminal's master and hangs the session up; zo
/// ends the conversation on that signal, puts the screen back, and then wrote
/// its exit summary with `println!` onto a terminal that was gone. The write
/// answered EIO and `println!` panics on EIO: 129 of the last 300 zo panes the
/// window launched ended as `process exit reason=panic` this way
/// (`~/.zo/logs/zo-ide.log`, 2026-09-17). A panic is exit code 101.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_pane_closed_under_zo_ends_without_a_panic() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("the summary is owed")
        .await
        .expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
    )
    .expect("spawn zo on its own terminal");

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"answer once\r").expect("send prompt");
    run.wait_for("the summary is owed", TEST_TIMEOUT);
    // A written transcript is what puts a summary on the way out; a session
    // that never spoke leaves without one, and there is nothing to write.
    let _ = wait_for_transcript(&layout, "the summary is owed", TEST_TIMEOUT);

    let code = run.hang_up(TEST_TIMEOUT);
    assert_eq!(
        code,
        Some(0),
        "zo left a pane closed under it with {code:?} instead of the way /exit leaves"
    );
}

/// [`e2e_a_pane_closed_under_zo_ends_without_a_panic`] on the terminal the
/// window really gives a pane: the pty is zo's standard streams and nobody's
/// controlling terminal (`ps` shows `??` for every pane process), so closing it
/// sends no SIGHUP. Only the input knows the pane is gone, and crossterm's
/// reader meets a closed pty's end-of-file by reading again, forever: the turn
/// ran on and kept the session's writer lease after the window restarted
/// (t-76434, 2026-10-26). Closed mid-turn while a command is held, zo ends and
/// the command ends with the turn: it could end only once the test let it go,
/// and the test lets it go only after zo has left. The session then opens
/// again at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_pane_closed_mid_turn_ends_zo_without_a_hang_up_signal() {
    let layout = Layout::new();
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "back after the pane closed")
        .await
        .expect("start held-tool script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the held command and tell me when it lands\r")
        .expect("send the tool prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);
    let command = fs::read_to_string(hold.join("pid")).expect("the held command's pid");
    let command = nix::unistd::Pid::from_raw(command.trim().parse().expect("a pid"));
    let transcript = wait_for_transcript(&layout, "toolu_held_e2e", TEST_TIMEOUT);

    let code = run.hang_up(TEST_TIMEOUT);
    let command_ran_on = code.is_some() && outlives(command, CHILD_GONE);
    fs::write(hold.join("release"), b"").expect("let the held command go");
    assert_eq!(
        code,
        Some(0),
        "zo ran on after the window closed its pane mid-turn: {code:?}"
    );
    assert!(
        !command_ran_on,
        "the held command outlived the turn the closed pane ended"
    );

    let session_id = session_id_of(&transcript);
    let resumed_args = [
        "--resume",
        session_id.as_str(),
        "--permission-mode",
        "danger-full-access",
    ];
    let mut resumed = pty(&layout, service.base_url(), &resumed_args);
    resumed.wait_for("Run the held command", TEST_TIMEOUT);
    resumed
        .send(b"Just say you are back\r")
        .expect("send the resumed prompt");
    resumed.wait_for("back after the pane closed", TEST_TIMEOUT);
    let _ = resumed.finish();
}

/// Six consecutive reads have one row while the next command is running.
/// That row stays at the same position when the answer and its end arrive.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_marks_counted_reads_keep_their_row_through_turn_end() {
    const ROWS: usize = 40;
    const COMPOSER: &str = "Ask zo to do anything";
    const FILES: usize = 6;
    let layout = Layout::new();
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    // Six reads, a request each, then a command that runs until it is let go.
    let mut calls: Vec<(&str, serde_json::Value)> = Vec::new();
    for n in 1..=FILES {
        let name = format!("stacked{n}.txt");
        fs::write(layout.cwd.join(&name), format!("file {n}\n")).expect("write a file to read");
        calls.push(("Read", serde_json::json!({ "file_path": name })));
    }
    let waits = format!(
        "touch '{0}/started' && while [ ! -e '{0}/release' ]; do sleep 0.1; done && printf 'held done'",
        hold.display()
    );
    calls.push(("bash", serde_json::json!({ "command": waits, "timeout": 120_000 })));
    let service = ScriptedAnthropicService::tool_calls(&calls, "the stack landed")
        .await
        .expect("start the script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    let screen_of = |bytes: &[u8]| {
        let mut screen = Screen::new(ROWS);
        screen.feed(bytes);
        screen.visible()
    };
    let row_of = |visible: &[String], words: &str| visible.iter().position(|row| row.contains(words));
    let count = format!("{FILES} reads");
    run.wait_for_screen(COMPOSER, ROWS, TEST_TIMEOUT);
    run.send(b"Read the six files and then wait\r").expect("send the prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let visible = screen_of(bytes);
        row_of(&visible, "esc to interrupt").is_some() && row_of(&visible, &count).is_some()
    });
    let live = screen_of(&run.snapshot_output());
    let read = row_of(&live, &count).expect("one counted read row");
    let working = row_of(&live, "esc to interrupt").expect("the working row");
    assert!(read < working);
    assert_eq!(live.iter().filter(|row| row.contains(&count)).count(), 1);

    fs::write(hold.join("release"), b"").expect("let the held command go");
    run.wait_for_screen("the stack landed", ROWS, TEST_TIMEOUT);
    run.wait_for_screen("Worked for", ROWS, TEST_TIMEOUT);
    let visible = screen_of(&run.snapshot_output());
    assert_eq!(row_of(&visible, &count), Some(read), "{visible:#?}");
    assert!(visible[read].contains("7 tool calls · 1 command, 6 reads"), "{visible:#?}");
    let words = row_of(&visible, "Read the six files").expect("the person's words");
    let worked = read;
    let answer = row_of(&visible, "the stack landed").expect("the answer");
    let composer = row_of(&visible, COMPOSER).expect("the composer");
    assert!(
        worked > words && worked - words <= 3,
        "the work stayed where it ran, right under the words: {visible:#?}"
    );
    assert!(answer > worked, "the answer stands under the work: {visible:#?}");
    assert!(
        composer >= ROWS - 4,
        "the composer left the floor for row {composer} of {ROWS}: {visible:#?}"
    );
    // Under the answer stands the turn's done row and nothing of its work.
    let left = visible[answer + 1..composer - 1].iter().filter(|row| !row.trim().is_empty()).count();
    assert!(left <= 1, "{left} rows are left between the answer and the composer: {visible:#?}");
    let _ = run.finish();
}

/// A turn reads from the person's words down while it runs. In the marks
/// look — the interactive front's own, which this suite otherwise leaves to
/// codex's — the running step and the working row stand right under the words
/// they answer, and only the composer keeps the floor. Before, the whole
/// bottom pane stood on the floor: a conversation shorter than the pane showed
/// its work at the bottom with every row under the person's words empty
/// ("위에 부분이 비어있고 밑에만 나오자나", 2026-11-11). The turn over, its
/// work stands where it ran and the answer under it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_marks_work_in_progress_stands_under_the_words_and_the_composer_on_the_floor() {
    const ROWS: usize = 40;
    const COMPOSER: &str = "Ask zo to do anything";
    let layout = Layout::new();
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "the held command landed")
        .await
        .expect("start held-tool script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    let screen_of = |bytes: &[u8]| {
        let mut screen = Screen::new(ROWS);
        screen.feed(bytes);
        screen.visible()
    };
    let row_of = |visible: &[String], words: &str| visible.iter().position(|row| row.contains(words));
    let blank = |rows: &[String]| rows.iter().all(|row| row.trim().is_empty());

    run.wait_for_screen(COMPOSER, ROWS, TEST_TIMEOUT);
    run.send(b"Run the held command and tell me when it lands\r")
        .expect("send the tool prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);
    // The child can touch "started" before the PTY receives its first Run
    // row. The preceding frame already has the prompt and working indicator.
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let visible = screen_of(bytes);
        ["Run the held command", "Running command", "esc to interrupt", COMPOSER]
            .iter()
            .all(|words| row_of(&visible, words).is_some())
    });
    let visible = screen_of(&run.snapshot_output());
    let words = row_of(&visible, "Run the held command").expect("the person's words");
    let working = row_of(&visible, "esc to interrupt").expect("the working row");
    let composer = row_of(&visible, COMPOSER).expect("the composer");
    assert!(
        working > words && working - words <= 8,
        "the working row stands {} rows under the words it answers: {visible:#?}",
        working.saturating_sub(words)
    );
    assert!(
        visible[words + 1].trim().is_empty() && row_of(&visible, "Running command") == Some(words + 2),
        "one blank row stands between the prompt and the command: {visible:#?}"
    );
    assert!(
        composer >= ROWS - 4,
        "the composer left the floor for row {composer} of {ROWS}: {visible:#?}"
    );
    assert!(
        composer - working >= 15 && blank(&visible[working + 1..composer - 1]),
        "the rows between the work and the composer are the blank ones: {visible:#?}"
    );

    fs::write(hold.join("release"), b"").expect("let the held command go");
    run.wait_for_screen("the held command landed", ROWS, TEST_TIMEOUT);
    // The turn's end frame: nobody is working, and the composer is empty.
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let visible = screen_of(bytes);
        row_of(&visible, "esc to interrupt").is_none() && row_of(&visible, "Worked for").is_some()
    });
    let visible = screen_of(&run.snapshot_output());
    let words = row_of(&visible, "Run the held command").expect("the person's words");
    let worked = row_of(&visible, "▸ Ran 1 command").expect("the completed command");
    let answer = row_of(&visible, "the held command landed").expect("the answer");
    let composer = row_of(&visible, COMPOSER).expect("the composer");
    assert!(
        visible[words + 1].trim().is_empty() && worked == words + 2,
        "the command stayed one blank row under the prompt: {visible:#?}"
    );
    assert!(answer > worked, "the answer stands under the work: {visible:#?}");
    assert!(
        composer >= ROWS - 4,
        "the composer left the floor for row {composer} of {ROWS}: {visible:#?}"
    );
    let _ = run.finish();
}

/// A turn that only answers ends as a turn at work does, in the marks look:
/// on its one row, `✓ Worked for`, one blank row under the answer. Before, such
/// a turn ended on a row of conversation actions set flush under the answer's
/// last line, and a turn with one tool call on `✓ Worked for`. The answer's
/// emphasis closes against a Korean particle, so the row keeps no asterisk
/// ("출력이 이상해", 2026-11-11).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_marks_a_turn_that_only_answers_ends_on_its_done_row_and_korean_emphasis_closes() {
    const ROWS: usize = 40;
    const COMPOSER: &str = "Ask zo to do anything";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("TOML is **\"readable\"**이며 comments are allowed.")
        .await
        .expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    let screen_of = |bytes: &[u8]| {
        let mut screen = Screen::new(ROWS);
        screen.feed(bytes);
        screen.visible()
    };
    let row_of = |visible: &[String], words: &str| visible.iter().position(|row| row.contains(words));

    run.wait_for_screen(COMPOSER, ROWS, TEST_TIMEOUT);
    run.send(b"What is TOML good at\r").expect("send the prompt");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let visible = screen_of(bytes);
        row_of(&visible, "Worked for").is_some() && row_of(&visible, "esc to interrupt").is_none()
    });
    let visible = screen_of(&run.snapshot_output());
    let answer = row_of(&visible, "readable").expect("the answer");
    let done = row_of(&visible, "Worked for").expect("the turn's end row");
    assert!(
        visible[answer].contains("TOML is \"readable\"") && !visible[answer].contains('*'),
        "the emphasis closed and left no asterisk: {:?}",
        visible[answer]
    );
    assert!(
        done == answer + 2 && visible[answer + 1].trim().is_empty(),
        "the end row stands one blank row under the answer: {visible:#?}"
    );
    assert!(
        visible[done].contains("/find") && row_of(&visible, "/find search").is_none(),
        "the conversation actions ride in the end row, with no row of their own: {visible:#?}"
    );
    let _ = run.finish();
}

/// A retired setting must not discard other settings in the same file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_legacy_codex_settings_open_the_marks_header() {
    let layout = Layout::new();
    layout.set_preference("tuiStyle", serde_json::json!("codex"));
    layout.set_preference("turnHintsInDivider", serde_json::json!(true));
    layout.set_preference("startScreen", serde_json::json!("line"));
    let head = format!("{}zo {PACKAGE_VERSION}", style::glyphs().thinking);
    let service = ScriptedAnthropicService::text("the one look").await.expect("start text script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for_screen(&head, 40, TEST_TIMEOUT);
    run.send(b"say it\r").expect("send the prompt");
    run.wait_for_screen("• the one look", 40, TEST_TIMEOUT);
    let _ = run.finish();
    assert_eq!(service.request_bodies().await.len(), 1);
}

/// The same pane closed while zo idles. An idle zo's loop wakes for nothing
/// but its tend, `IDLE_TEND` (thirty seconds) after the last, so the terminal
/// stream has to look on its own: zo ends inside the same bound as mid-turn.
/// The pane closes once the turn's end frame has come and the screen has gone
/// quiet, so it is the idle loop, not the turn, that meets the closed pane.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_pane_closed_while_zo_idles_ends_zo_without_a_hang_up_signal() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("the answer stands")
        .await
        .expect("start text script");
    let address = layout.root.path().join("idle.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &interactive_args(),
        &[("ZO_EVENTS_ADDR_FILE", address_text.as_str()), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session = info["id"].as_str().expect("the channel names its session").to_string();
    let (frames, watcher) = watch_frames(&address, &session).await;

    run.send(b"answer once\r").expect("send prompt");
    run.wait_for("the answer stands", TEST_TIMEOUT);
    let _ = wait_for_transcript(&layout, "the answer stands", TEST_TIMEOUT);
    wait_for_turn_ends(&frames, 1).await;
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);

    let code = run.hang_up(TEST_TIMEOUT);
    watcher.abort();
    assert_eq!(
        code,
        Some(0),
        "an idle zo outlived the pane the window closed: {code:?}"
    );
}

/// The real zo, the real channel: every usage frame of a turn names the window
/// `session.info` and `session_status` name, in tokens, and after `/model` to a
/// model with another window every later usage frame names the new one. The
/// window's composer chip draws its share from the usage frame (t-85257).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_usage_frame_names_the_window_the_session_status_names() {
    fn context_windows(frames: &[serde_json::Value], kind: &str) -> Vec<Option<u64>> {
        frames
            .iter()
            .filter(|frame| frame["type"] == kind)
            .map(|frame| frame["context_window"].as_u64())
            .collect()
    }

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("the answer stands")
        .await
        .expect("start text script");
    let address = layout.root.path().join("usage-window.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &interactive_args(),
        &[("ZO_EVENTS_ADDR_FILE", address_text.as_str()), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session = info["id"].as_str().expect("the channel names its session").to_string();
    let first_window = info["context_window"].as_u64().expect("session.info names the window");
    let (frames, watcher) = watch_frames(&address, &session).await;

    run.send(b"answer once\r").expect("send the first prompt");
    wait_for_turn_ends(&frames, 1).await;
    let first_turn = frames.lock().unwrap().clone();
    let first_usage = context_windows(&first_turn, "usage");
    assert!(!first_usage.is_empty(), "a turn sends a usage frame: {first_turn:?}");
    assert!(
        first_usage.iter().all(|window| *window == Some(first_window)),
        "session.info says {first_window}, the usage frames say {first_usage:?}"
    );

    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    run.send(b"/model haiku\r").expect("send /model");
    let deadline = Instant::now() + TEST_TIMEOUT;
    let second_window = loop {
        let moved = frames.lock().unwrap().iter().rev().find_map(|frame| {
            let haiku = frame["type"] == "session_status"
                && frame["model"].as_str().is_some_and(|model| model.contains("haiku"));
            if haiku { frame["context_window"].as_u64() } else { None }
        });
        if let Some(window) = moved {
            break window;
        }
        assert!(Instant::now() < deadline, "no status frame named the new model");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_ne!(second_window, first_window, "the two models must differ to prove anything");

    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);
    let before_second_turn = frames.lock().unwrap().len();
    run.send(b"answer again\r").expect("send the second prompt");
    wait_for_turn_ends(&frames, 2).await;
    let second_turn = frames.lock().unwrap()[before_second_turn..].to_vec();
    let second_usage = context_windows(&second_turn, "usage");
    assert!(!second_usage.is_empty(), "a turn sends a usage frame: {second_turn:?}");
    assert!(
        second_usage.iter().all(|window| *window == Some(second_window)),
        "session_status says {second_window}, the usage frames say {second_usage:?}"
    );

    let last_info = client.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    assert_eq!(last_info["context_window"].as_u64(), Some(second_window));
    watcher.abort();
    let _ = run.finish();
}

/// How long a command a cancelled turn ends has to be gone in.
const CHILD_GONE: Duration = Duration::from_secs(5);

/// Wait until `path` exists, or panic at `timeout`.
fn wait_for_path(path: &std::path::Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether process `pid` still runs `within` from now.
fn outlives(pid: nix::unistd::Pid, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while nix::sys::signal::kill(pid, None).is_ok() {
        if Instant::now() >= deadline {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Wait until the scripted service has recorded exactly `expected` request
/// bodies, then pin the count. A prompt whose echo already contains the
/// answer text makes `wait_for` return before the provider is asked, so the
/// count is a deadline, not a snapshot.
async fn wait_for_request_count(service: &ScriptedAnthropicService, expected: usize) {
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        let seen = service.request_bodies().await.len();
        if seen >= expected {
            assert_eq!(seen, expected, "more provider requests than the scenario sends");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the provider saw {seen} request(s), expected {expected}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_capabilities_report_real_build_and_keep_launch_immutable_across_session_changes() {
    let layout = Layout::new();
    let seed_service = ScriptedAnthropicService::text("saved capability fixture").await.unwrap();
    let mut seed = pty(&layout, seed_service.base_url(), &interactive_args());
    seed.wait_for(READY, TEST_TIMEOUT);
    seed.send(b"save the capability resume fixture\r").unwrap();
    seed.wait_for("saved capability fixture", TEST_TIMEOUT);
    let transcript = wait_for_transcript(&layout, "saved capability fixture", TEST_TIMEOUT);
    let resume_target = session_id_of(&transcript);
    let _ = seed.finish();
    let service = ScriptedAnthropicService::text("capability answer").await.unwrap();
    let address = layout.root.path().join("capabilities.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(&layout.cwd,&layout.home,&layout.sessions,&layout.state,
        service.base_url(), &["--model","claude-fable-5-1","--effort","high","--permission-mode","danger-full-access"],
        &[("ZO_EVENTS_ADDR_FILE",&address_text),("ZO_SERVE_TOKEN","capability-canary-token"),ENGLISH_MENU]).unwrap();
    run.wait_for(READY, TEST_TIMEOUT);
    let mut client = connect_to_addr_file(&address,"capability-canary-token").await;
    let initial = client.call("session.capabilities",serde_json::json!({})).await.unwrap();
    assert_eq!(initial["process"]["pid"],run.pid());
    assert_eq!(initial["process"]["build"]["git_sha"],env!("ZO_BUILD_GIT_SHA"));
    assert_eq!(initial["launch"]["requested"]["model"],"claude-fable-5-1");
    assert_eq!(initial["launch"]["effective"]["wire_effort"],"high");
    assert_eq!(initial["mode"]["effective"],"inline");
    assert_eq!(initial["mode"]["reason"],"missing-team-binding");
    assert!(initial["identity"]["pane"].is_null());
    assert!(!initial.to_string().contains("capability-canary"));
    assert!(initial.to_string().len() < 32*1024);
    if let Some(path) = std::env::var_os("ZO_CAPABILITIES_EVIDENCE") {
        let mut redacted = initial.clone();
        redacted["process"]["executable"] = serde_json::json!("<built-test-binary>");
        fs::write(path,serde_json::to_vec_pretty(&redacted).unwrap()).unwrap();
    }
    let endpoint = initial["identity"]["channel_session_id"].as_str().unwrap();
    let original_session = initial["identity"]["session_id"].as_str().unwrap().to_string();
    // Resume is a transcript operation: persist a real turn before switching
    // away, since an untouched empty conversation has nothing durable to load.
    // "capability answer" is also a substring of the typed prompt's echo, so
    // the screen alone cannot say the model was asked: wait for the request.
    run.send(b"give the capability answer\r").unwrap();
    run.wait_for("capability answer",TEST_TIMEOUT);
    wait_for_request_count(&service,1).await;
    let hydrated = client.subscribe(endpoint,true).await.unwrap();
    assert_eq!(hydrated["history"].as_array().unwrap().last().unwrap()["revision"],initial["revision"]);
    run.send(b"/model\r").unwrap();
    run.wait_for_screen(MODEL_MENU_TITLE,40,TEST_TIMEOUT);
    // One rung down from `high` on the current model, and apply.
    run.send(b"\x1b[D\r").unwrap();
    let deadline = Instant::now()+TEST_TIMEOUT;
    let changed = loop {
        let value = client.call("session.capabilities",serde_json::json!({})).await.unwrap();
        if value["current"]["effective"]["effort"] == "medium" { break value; }
        assert!(Instant::now()<deadline,"effort change did not reach capability snapshot");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(changed["launch"],initial["launch"]);
    assert!(changed["revision"].as_u64()>initial["revision"].as_u64());
    run.send(b"/new\r").unwrap();
    let deadline = Instant::now()+TEST_TIMEOUT;
    loop {
        let value = client.call("session.capabilities",serde_json::json!({})).await.unwrap();
        if value["identity"]["session_id"] != original_session { break; }
        assert!(Instant::now()<deadline,"new active session was not published");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    run.send(format!("/resume {resume_target}\r").as_bytes()).unwrap();
    let deadline = Instant::now()+TEST_TIMEOUT;
    loop {
        let value = client.call("session.capabilities",serde_json::json!({})).await.unwrap();
        if value["identity"]["session_id"] == resume_target {
            assert_eq!(value["identity"]["channel_session_id"],endpoint);
            assert_eq!(value["launch"],initial["launch"]);
            break;
        }
        assert!(Instant::now()<deadline,"in-process resume was not published");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(service.request_bodies().await.len(),1,"read-only operations sent provider input");
    let output_start = run.output_len();
    run.send(b"give the capability answer again\r").unwrap();
    run.wait_for_after("capability answer",output_start,TEST_TIMEOUT);
    wait_for_request_count(&service,2).await;
    let capture = run.finish();
    assert!(!String::from_utf8_lossy(&capture).contains("session_capabilities"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_old_client_ignores_capability_frames_and_headless_token_remains_optional() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("old client answer").await.unwrap();
    let address = layout.root.path().join("old-client.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(&layout.cwd,&layout.home,&layout.sessions,&layout.state,
        service.base_url(), &["--plain","--events-bind","127.0.0.1:0","--permission-mode","danger-full-access"],
        &[("ZO_EVENTS_ADDR_FILE",&address_text)]).unwrap();
    // This client deliberately never asks session.capabilities.
    let mut client = connect_to_addr_file(&address,"").await;
    let info = client.call(method::INFO,serde_json::json!({})).await.unwrap();
    assert_eq!(info.as_object().unwrap().len(),8);
    let session = info["id"].as_str().unwrap();
    let hydrated = client.subscribe(session,true).await.unwrap();
    assert!(hydrated["history"].as_array().unwrap().iter().any(|v|v["type"]=="session_capabilities"));
    let stopped = client.call(method::CANCEL_TURN,serde_json::json!({})).await.unwrap();
    assert_eq!(stopped["cancelled"],false);
    run.send(b"answer the old client\n").unwrap();
    run.wait_for("old client answer",TEST_TIMEOUT);
    assert_eq!(service.request_bodies().await.len(),1);
    assert_eq!(client.call(method::INFO,serde_json::json!({})).await.unwrap()["id"],session);
    let capture = run.finish();
    assert!(!String::from_utf8_lossy(&capture).contains("session_capabilities"));
    assert!(!layout.state.join(format!("zo-events-{}.addr",info["pid"])).exists());
}

/// Every launch's first subscriber hydrates from the capabilities the pane
/// installed before it began reading requests — whenever the address file lets
/// it in. A single launch races the pane's startup, so the check repeats over
/// fresh launches and counts the ones whose first history lacked the frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_first_subscriber_always_hydrates_the_installed_capabilities() {
    const LAUNCHES: usize = 12;
    let service = ScriptedAnthropicService::text("first subscriber answer").await.unwrap();
    let mut missing = Vec::new();
    for launch in 0..LAUNCHES {
        let layout = Layout::new();
        let address = layout.root.path().join("first-subscriber.addr");
        let address_text = address.to_string_lossy().into_owned();
        let run = PtyRun::spawn_with_env(&layout.cwd,&layout.home,&layout.sessions,&layout.state,
            service.base_url(), &["--plain","--events-bind","127.0.0.1:0","--permission-mode","danger-full-access"],
            &[("ZO_EVENTS_ADDR_FILE",&address_text)]).unwrap();
        let mut client = connect_to_addr_file(&address,"").await;
        let info = client.call(method::INFO,serde_json::json!({})).await.unwrap();
        let hydrated = client.subscribe(info["id"].as_str().unwrap(),true).await.unwrap();
        let carried = hydrated["history"].as_array().unwrap().iter()
            .any(|frame| frame["type"] == "session_capabilities");
        if !carried { missing.push(launch); }
        drop(client);
        let _ = run.finish();
    }
    assert!(missing.is_empty(),
        "first subscribe lacked session_capabilities on launches {missing:?} of {LAUNCHES}");
}

/// The exact-launch fixture, read from the shipped catalog rather than spelled
/// here: the first Anthropic row (the hermetic provider) whose declared effort
/// levels stop short of a rung zo's `--effort` accepts. Returns the row's id,
/// a level the row declares, and one it does not.
fn a_catalog_row_with_an_undeclared_effort() -> (String, String, String) {
    let catalog: serde_json::Value = serde_json::from_str(api::builtin_model_catalog_json()).unwrap();
    for row in catalog["models"].as_array().into_iter().flatten() {
        if row["provider"] != "anthropic" { continue; }
        let Some(levels) = row["effort_levels"].as_array() else { continue; };
        let declared: Vec<&str> = levels.iter().filter_map(serde_json::Value::as_str).collect();
        let Some(missing) = ["ultra", "max", "xhigh"].into_iter().find(|rung| !declared.contains(rung)) else { continue; };
        let Some(id) = row["ids"][0].as_str() else { continue; };
        let accepted = declared.last().copied().unwrap_or("high");
        return (id.to_string(), accepted.to_string(), missing.to_string());
    }
    panic!("the shipped catalog declares every rung for every Anthropic row; the fixture needs a ceiling");
}

const LAUNCH_REFUSED_EXIT: i32 = 4;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_launch_contract_refuses_before_any_provider_request_and_keeps_the_reason_on_the_channel() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("must never be asked").await.unwrap();
    let (model, _accepted, refused) = a_catalog_row_with_an_undeclared_effort();
    let address = layout.root.path().join("contract.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state,
        service.base_url(),
        &["--launch-contract", "1", "--model", &model, "--effort", &refused,
          "--events-bind", "127.0.0.1:0", "--permission-mode", "danger-full-access"],
        &[("ZO_EVENTS_ADDR_FILE", &address_text), ("ZO_SERVE_TOKEN", "contract-canary-token")]).unwrap();
    let mut client = connect_to_addr_file(&address, "contract-canary-token").await;
    let cap = client.call("session.capabilities", serde_json::json!({})).await.unwrap();
    assert_eq!(cap["launch"]["policy"], "exact", "{cap}");
    assert_eq!(cap["launch"]["validation"], serde_json::json!({"state":"refused","reason":"unsupported-effort"}));
    let contract = &cap["launch"]["contract"];
    assert_eq!(contract["version"], 1);
    assert_eq!(contract["verdict"], "refused");
    assert_eq!(contract["reason"], "unsupported-effort");
    assert_eq!(contract["requested"], serde_json::json!({"agent":"zo","model":model,"effort":refused}));
    assert!(contract["effective"].is_null(), "{contract}");
    assert_eq!(cap["support"]["exact_launch"], serde_json::json!({"supported":true,"version":1}));
    assert!(!cap.to_string().contains("contract-canary"));
    // The verdict was read; the process leaves on its own, nonzero, having
    // read no task input and asked the provider nothing.
    assert_eq!(run.exit_code(TEST_TIMEOUT), Some(LAUNCH_REFUSED_EXIT));
    let output = String::from_utf8_lossy(&run.finish()).into_owned();
    assert!(output.contains("unsupported-effort"), "{output}");
    assert!(output.contains(&refused), "{output}");
    assert!(service.request_bodies().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_launch_contract_accepts_an_exact_selection_and_reports_it_before_the_first_turn() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("exact answer").await.unwrap();
    let (model, accepted, _refused) = a_catalog_row_with_an_undeclared_effort();
    let address = layout.root.path().join("accepted.addr");
    let address_text = address.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state,
        service.base_url(),
        &["--launch-contract", "1", "--model", &model, "--effort", &accepted, "--permission-mode", "danger-full-access"],
        &[("ZO_EVENTS_ADDR_FILE", &address_text), ("ZO_SERVE_TOKEN", "accepted-canary-token")]).unwrap();
    run.wait_for(READY, TEST_TIMEOUT);
    let mut client = connect_to_addr_file(&address, "accepted-canary-token").await;
    let cap = client.call("session.capabilities", serde_json::json!({})).await.unwrap();
    assert_eq!(cap["launch"]["policy"], "exact", "{cap}");
    assert_eq!(cap["launch"]["validation"], serde_json::json!({"state":"accepted","reason":null}));
    let contract = &cap["launch"]["contract"];
    assert_eq!(contract["verdict"], "accepted");
    assert!(contract["reason"].is_null());
    assert_eq!(contract["requested"]["model"], model);
    assert_eq!(contract["requested"]["effort"], accepted);
    assert_eq!(contract["effective"]["model"], model);
    assert_eq!(contract["effective"]["effort"], accepted);
    assert_eq!(contract["effective"]["provider"], "anthropic");
    assert_eq!(cap["launch"]["effective"]["model"], model);
    assert_eq!(cap["launch"]["effective"]["effort"], accepted);
    assert!(service.request_bodies().await.is_empty(), "validation asked the provider");
    // "exact answer" is also a substring of the typed prompt's echo, so the
    // screen cannot say the provider was asked: wait for the request itself.
    run.send(b"give the exact answer\r").unwrap();
    run.wait_for("exact answer", TEST_TIMEOUT);
    wait_for_request_count(&service, 1).await;
    let again = client.call("session.capabilities", serde_json::json!({})).await.unwrap();
    assert_eq!(again["launch"], cap["launch"], "a turn rewrote the launch receipt");
    let _ = run.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_launch_contract_matrix_over_flag_and_legacy() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("legacy answer").await.unwrap();
    let (model, accepted, refused) = a_catalog_row_with_an_undeclared_effort();
    let pipe = |args: &[&str]| {
        run_pipe(&layout.cwd, &layout.home, &layout.sessions, &layout.state,
            service.base_url(), args, b"say the legacy answer\n").unwrap()
    };
    let permission = ["--permission-mode", "danger-full-access", "--plain"];

    // No flag: the same selection zo cannot honour exactly proceeds as today,
    // also where a settings file still holds the key an older zo read.
    fs::write(layout.home.join("settings.json"), br#"{"smart":{"autoClassifier":"off"},"launchContract":1}"#).unwrap();
    let legacy = pipe(&[&permission[..], &["--model", &model, "--effort", &refused]].concat());
    assert!(legacy.status.success(), "{}", String::from_utf8_lossy(&legacy.stderr));
    assert!(String::from_utf8_lossy(&legacy.stdout).contains("legacy answer"));
    assert_eq!(service.request_bodies().await.len(), 1);

    // The flag: refused by name, nonzero, and the provider is not asked.
    let flagged = pipe(&[&permission[..], &["--launch-contract", "1", "--model", &model, "--effort", &refused]].concat());
    assert_eq!(flagged.status.code(), Some(LAUNCH_REFUSED_EXIT), "{}", String::from_utf8_lossy(&flagged.stderr));
    let stderr = String::from_utf8_lossy(&flagged.stderr);
    assert!(stderr.contains("unsupported-effort") && stderr.contains(&refused) && stderr.contains(&model), "{stderr}");
    assert_eq!(service.request_bodies().await.len(), 1, "a refused launch asked the provider");

    // A literal the catalog has no facts for is never snapped to a neighbour.
    let unknown = pipe(&[&permission[..], &["--launch-contract", "1", "--model", "no-such-model-t2773"]].concat());
    assert_eq!(unknown.status.code(), Some(LAUNCH_REFUSED_EXIT));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unsupported-model"));

    // An unknown guard version fails explicitly instead of running unguarded.
    let future = pipe(&[&permission[..], &["--launch-contract", "2", "--model", &model]].concat());
    assert!(!future.status.success());
    assert!(String::from_utf8_lossy(&future.stderr).contains("exact-launch-unavailable"));

    // JSON consumers get the verdict as one typed line, on stdout, before anything else.
    let json = pipe(&[&permission[..], &["--json", "--launch-contract", "1", "--model", &model, "--effort", &refused]].concat());
    assert_eq!(json.status.code(), Some(LAUNCH_REFUSED_EXIT));
    let first: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&json.stdout).lines().next().unwrap_or("{}")).unwrap();
    assert_eq!(first["type"], "launch_refused");
    assert_eq!(first["reason"], "unsupported-effort");
    assert_eq!(first["requested"]["model"], model);
    assert_eq!(first["requested"]["effort"], refused);

    // And an accepted exact launch through the pipe runs one ordinary turn.
    let exact = pipe(&[&permission[..], &["--launch-contract", "1", "--model", &model, "--effort", &accepted]].concat());
    assert!(exact.status.success(), "{}", String::from_utf8_lossy(&exact.stderr));
    assert_eq!(service.request_bodies().await.len(), 2);
}

/* ---- t-2513: the teammate lifecycle contract ---- */

/// The role prompt a parent carries in a v2 brief. Spelled so a request body
/// can be searched for it — and so the child's OWN root prompt, which never
/// contains it, is provably not what the model was shown.
const TEAMMATE_HARNESS_CANARY: &str =
    "TEAMMATE-HARNESS-CANARY: you are the survey helper; answer briefly and stop.";
const TEAMMATE_PARENT_SESSION: &str = "session-parent-e2e";

/// A parent's events channel as a teammate sees it: a discovery file and a
/// listener that answers `session.list`. [`Self::vanish`] closes the port and
/// removes the file — the parent is gone, both ways a child can tell.
struct FakeParent {
    discovery: PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Every request the parent was asked, in order — the `mcp.call`s a
    /// child routes to it among them.
    asked: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

impl FakeParent {
    fn start(discovery: PathBuf) -> Self {
        use std::io::{BufRead as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fake parent");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        fs::write(
            &discovery,
            format!("{addr}\nparent-token\n{TEAMMATE_PARENT_SESSION}\n"),
        )
        .expect("write parent discovery file");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let asked: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> = std::sync::Arc::default();
        let flag = std::sync::Arc::clone(&stop);
        let seen = std::sync::Arc::clone(&asked);
        let thread = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_ok() {
                            let request = serde_json::from_str::<serde_json::Value>(line.trim())
                                .unwrap_or_default();
                            seen.lock().unwrap().push(request.clone());
                            let id = request["id"].as_u64().unwrap_or_default();
                            // The parent answers `mcp.call` as its MCP runtime
                            // would — the answer names the input it was given —
                            // and everything else as the identity handshake.
                            let result = if request["method"] == "mcp.call" {
                                let name = request["params"]["name"].as_str().unwrap_or_default();
                                let known = name == "mcp__ctx7__query";
                                serde_json::json!({
                                    "name": name,
                                    "content": if known {
                                        format!("PARENT-MCP-ANSWER for {}", request["params"]["input"]["q"].as_str().unwrap_or(""))
                                    } else {
                                        format!("unknown MCP tool `{name}`")
                                    },
                                    "is_error": !known,
                                })
                            } else {
                                serde_json::json!([{"id": TEAMMATE_PARENT_SESSION, "messages": 0}])
                            };
                            let mut writer = stream;
                            let _ = writeln!(
                                writer,
                                "{}",
                                serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
                            );
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            discovery,
            stop,
            thread: Some(thread),
            asked,
        }
    }

    /// The requests this parent answered so far.
    fn asked(&self) -> Vec<serde_json::Value> {
        self.asked.lock().unwrap().clone()
    }

    /// The parent dies: nobody answers, and its exit guard took the file.
    fn vanish(mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.discovery);
    }
}

impl Drop for FakeParent {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Layout {
    /// The lifecycle numbers, small enough for a test to wait out
    /// (`runtime::subagent_panes::Limits`, settings `subagents.*`).
    fn with_subagent_limits(&self, limits: &serde_json::Value) {
        let settings = serde_json::json!({
            "subagents": limits,
        });
        fs::write(
            self.home.join("settings.json"),
            serde_json::to_vec(&settings).expect("serialize limits"),
        )
        .expect("rewrite e2e settings with limits");
    }
}

/// A v2 brief with the harness a parent would carry for `role`.
fn teammate_brief_v2(
    agent_id: &str,
    prompt: &str,
    role: &str,
    permission_mode: &str,
    parent_channel: Option<PathBuf>,
    idle_budget_ms: Option<u64>,
) -> runtime::subagent_panes::Brief {
    use runtime::subagent_panes::{Brief, ModelSelection, ResolvedHarness, PROTOCOL_VERSION};
    Brief {
        version: PROTOCOL_VERSION,
        agent_id: agent_id.to_string(),
        prompt: prompt.to_string(),
        description: "survey".to_string(),
        subagent_type: Some(role.to_string()),
        name: Some("survey".to_string()),
        permission_mode: Some(permission_mode.to_string()),
        parent_session: Some(TEAMMATE_PARENT_SESSION.to_string()),
        tool_call_id: Some("toolu_life".to_string()),
        harness: Some(ResolvedHarness {
            system_prompt: vec![TEAMMATE_HARNESS_CANARY.to_string()],
            allowed_tools: tools::allowed_tools_for_subagent(role),
            permission_mode: Some(permission_mode.to_string()),
            model: ModelSelection::default(),
            ..ResolvedHarness::default()
        }),
        parent_channel,
        idle_budget_ms,
        ..Brief::default()
    }
}

/// The teammate's channel, found the way its parent finds it: the copy of
/// its discovery record beside the brief.
async fn connect_to_teammate(directory: &std::path::Path) -> (Client, String) {
    let channel = directory.join(runtime::subagent_panes::CHANNEL_FILE);
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        if let Ok(coordinates) = runtime::subagent_panes::ChannelCoordinates::read(&channel) {
            if let Ok(client) = Client::connect(&coordinates.addr, coordinates.token.clone()).await {
                return (client, coordinates.session_id);
            }
        }
        assert!(
            Instant::now() < deadline,
            "the teammate never published its channel file at {}",
            channel.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait for the result of turn `turn` the way a parent's watcher does.
fn wait_for_turn_result(
    directory: &std::path::Path,
    turn: u32,
    timeout: Duration,
) -> runtime::subagent_panes::TeammateResult {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = runtime::subagent_panes::TeammateResult::read_turn(directory, turn) {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "the teammate wrote no result for turn {turn} in {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Wait for the closing document.
fn wait_for_closing(
    directory: &std::path::Path,
    timeout: Duration,
) -> runtime::subagent_panes::TeammateResult {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = runtime::subagent_panes::TeammateResult::read_final(directory) {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "the teammate wrote no closing document in {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The `system` blocks of one captured request, flattened to text.
fn system_prompt_of(body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).expect("request body is JSON");
    match &value["system"] {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The whole life of a teammate pane (design t-2513 §4 tests 2·3·4):
///
/// 1. the brief's turn runs with the CARRIED harness (the request's system
///    prompt is the canary, not this binary's root prompt);
/// 2. a `session.steer` during that turn's long tool is `consumed` with the
///    turn id, and the words reach the model at the tool boundary;
/// 3. `result.json` appears and the process STAYS, idle, saying so;
/// 4. a `session.steer` while idle is `queued` and opens turn 2, whose
///    `result-2.json` appears and whose request carries turn 1's context;
/// 5. the parent's channel vanishing ends the child within the grace, with
///    `result-final.json{exit: closed, reason: parent_lost}` and a clean exit;
/// 6. a steer at the dead channel is `rejected` with the reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // one life, six numbered steps — split, the timeline loses its order
async fn e2e_a_teammate_stays_idle_takes_the_parents_next_word_and_closes_when_the_parent_is_gone() {
    use runtime::subagent_panes::{steer_over_channel, CloseReason, Exit, SteerReceipt, CHANNEL_FILE};

    let layout = Layout::new();
    layout.with_subagent_limits(&serde_json::json!({
        "parentLivenessPollMs": 200,
        "parentLivenessGraceMs": 1000,
        "channelTimeoutMs": 500,
    }));
    let service = ScriptedAnthropicService::slow_tool("slow answer done\n")
        .await
        .expect("start slow-tool script");
    let directory = layout.root.path().join("agent-life-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let parent = FakeParent::start(layout.root.path().join("zo-events-parent.addr"));
    teammate_brief_v2(
        "agent-life-1",
        "Run the slow survey.",
        "general-purpose",
        "danger-full-access",
        Some(parent.discovery.clone()),
        Some(60_000),
    )
    .write(&directory)
    .expect("write brief");

    let started = Instant::now();
    let mut timeline: Vec<(&str, Duration)> = Vec::new();
    let dir_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    run.wait_for(TEAMMATE_PARENT_SESSION, TEST_TIMEOUT);
    let (mut client, child_session) = connect_to_teammate(&directory).await;
    timeline.push(("channel file published", started.elapsed()));

    let capabilities = client.call("session.capabilities", serde_json::json!({})).await.unwrap();
    assert_eq!(capabilities["identity"]["execution"], "pane");
    assert_eq!(capabilities["identity"]["parent_session_id"], TEAMMATE_PARENT_SESSION);
    assert_eq!(capabilities["launch"]["harness"], "carried");
    assert!(
        capabilities["support"]["steer"]["scope"]
            .as_str()
            .is_some_and(|scope| scope.contains("idle-next-turn")),
        "{capabilities}"
    );
    assert_eq!(capabilities["support"]["subagent_steer"]["supported"], true);

    // 2. The first turn is inside its slow bash: steer lands in it.
    wait_for_request_count(&service, 1).await;
    let consumed = client
        .call(
            method::STEER,
            serde_json::json!({"id": child_session, "text": "[message via SendMessage] also count the nodes"}),
        )
        .await
        .expect("steer a running turn");
    assert_eq!(consumed["receipt"], SteerReceipt::Consumed.as_str(), "{consumed}");
    assert!(consumed["turn_id"].is_u64(), "{consumed}");
    timeline.push(("steer during turn 1 → consumed", started.elapsed()));

    // 3. The first answer, with the carried harness and the folded steer.
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(30));
    timeline.push(("result.json", started.elapsed()));
    assert_eq!(first.exit, Exit::Ok, "{first:?}");
    assert_eq!(first.turn, Some(1));
    assert!(first.final_message.contains("slow answer done"), "{first:?}");
    wait_for_request_count(&service, 2).await;
    let bodies = service.request_bodies().await;
    let system = system_prompt_of(&bodies[0]);
    assert!(system.contains(TEAMMATE_HARNESS_CANARY), "the carried harness was not the system prompt: {system}");
    assert!(
        !system.contains("You are Claude Code") || system.starts_with(TEAMMATE_HARNESS_CANARY),
        "the child re-derived a root prompt instead of running the carried one"
    );
    assert!(bodies[1].contains("also count the nodes"), "the consumed steer never reached the model");
    run.wait_for(teammate_idle_line_head(), TEST_TIMEOUT);
    assert!(run.rss_kib().is_some(), "the teammate left after one turn");

    // 4. Idle: the parent's next word is queued and opens turn 2.
    let queued = client
        .call(
            method::STEER,
            serde_json::json!({"id": child_session, "text": "[message via SendMessage] second question"}),
        )
        .await
        .expect("steer an idle teammate");
    assert_eq!(queued["receipt"], SteerReceipt::Queued.as_str(), "{queued}");
    assert!(queued["turn_id"].is_null(), "{queued}");
    timeline.push(("steer while idle → queued", started.elapsed()));
    let second = wait_for_turn_result(&directory, 2, Duration::from_secs(30));
    timeline.push(("result-2.json", started.elapsed()));
    assert_eq!(second.exit, Exit::Ok, "{second:?}");
    assert_eq!(second.turn, Some(2));
    wait_for_request_count(&service, 3).await;
    let bodies = service.request_bodies().await;
    assert!(bodies[2].contains("second question"), "turn 2 did not carry the parent's words");
    assert!(
        bodies[2].contains("Run the slow survey."),
        "turn 2 lost turn 1's context — it is a different conversation"
    );
    assert!(run.rss_kib().is_some(), "the teammate left after its second turn");

    // 5. The parent is gone: closed within the grace, cleanly.
    parent.vanish();
    timeline.push(("parent channel gone", started.elapsed()));
    let closing = wait_for_closing(&directory, Duration::from_secs(15));
    timeline.push(("result-final.json", started.elapsed()));
    assert_eq!(closing.exit, Exit::Closed);
    assert_eq!(closing.reason, Some(CloseReason::ParentLost));
    assert_eq!(closing.turn, Some(2), "two turns were answered");
    assert!(run.exit_code(Duration::from_secs(10)).is_some(), "the closed teammate did not exit");
    timeline.push(("process exit", started.elapsed()));
    assert!(!directory.join(CHANNEL_FILE).exists(), "a closed teammate left its channel file");

    // 6. Nobody home: the parent's steer is rejected, with the reason.
    let rejected = steer_over_channel(&directory.join(CHANNEL_FILE), "anyone?", Duration::from_millis(500));
    assert_eq!(rejected.receipt, SteerReceipt::Rejected);
    assert!(rejected.reason.is_some());
    for (label, at) in &timeline {
        println!("lifecycle-timeline | {label} | {:.2}s", at.as_secs_f64());
    }
    let _ = run.finish();
}

/// The idle budget ends a forgotten teammate (design §4 test 3, second half).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_closes_itself_when_its_idle_budget_runs_out() {
    use runtime::subagent_panes::{CloseReason, Exit};

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("quick answer\n").await.expect("start script");
    let directory = layout.root.path().join("agent-idle-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let parent = FakeParent::start(layout.root.path().join("zo-events-parent.addr"));
    teammate_brief_v2(
        "agent-idle-1",
        "Answer quickly.",
        "Explore",
        "read-only",
        Some(parent.discovery.clone()),
        Some(1_500),
    )
    .write(&directory)
    .expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(20));
    assert_eq!(first.exit, Exit::Ok);
    let idle_since = Instant::now();
    let closing = wait_for_closing(&directory, Duration::from_secs(15));
    let waited = idle_since.elapsed();
    assert_eq!(closing.exit, Exit::Closed);
    assert_eq!(closing.reason, Some(CloseReason::IdleBudget));
    assert!(waited >= Duration::from_millis(1_000), "closed before the budget: {waited:?}");
    assert!(run.exit_code(Duration::from_secs(10)).is_some());
    println!("idle-budget | closed after {:.2}s of idling (budget 1.5s)", waited.as_secs_f64());
    drop(parent);
    let _ = run.finish();
}

/// A helper whose definition names no tool has none in its pane either: the
/// empty list its parent carries is a list, not a missing one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_carried_an_empty_tool_list_is_offered_no_tool() {
    use runtime::subagent_panes::Exit;

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("quick answer\n").await.expect("start script");
    let directory = layout.root.path().join("agent-bare-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let mut brief = teammate_brief_v2(
        "agent-bare-1",
        "Answer quickly.",
        "general-purpose",
        "danger-full-access",
        None,
        Some(60_000),
    );
    brief.harness.as_mut().expect("harness").allowed_tools.clear();
    brief.write(&directory).expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(20));
    assert_eq!(first.exit, Exit::Ok, "{first:?}");
    let bodies = service.request_bodies().await;
    let request: serde_json::Value = serde_json::from_str(&bodies[0]).expect("request body is JSON");
    // Neither the list nor the choice: a provider may refuse a `tool_choice`
    // beside an empty list.
    assert!(
        request.get("tools").is_none() && request.get("tool_choice").is_none(),
        "a role with no tool was offered {} {}",
        request["tools"],
        request["tool_choice"]
    );
    let _ = run.finish();
}

/// A helper works by the rules in the prompt its parent wrote. Those of its
/// own folder, a worktree with an older `AGENTS.md`, are no change of them:
/// it hears of the new day, and of no new rules.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_in_another_folder_keeps_the_rules_of_its_prompt() {
    use runtime::subagent_panes::Exit;

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("quick answer\n").await.expect("start script");
    let directory = layout.root.path().join("agent-rules-1");
    let worktree = layout.root.path().join("its-worktree");
    fs::create_dir_all(&directory).expect("teammate directory");
    fs::create_dir_all(&worktree).expect("worktree");
    fs::write(worktree.join("AGENTS.md"), "The rule of the worktree.\n").expect("rule file");
    let mut brief = teammate_brief_v2("agent-rules-1", "Answer quickly.", "Explore", "read-only", None, Some(60_000));
    brief.cwd = Some(worktree);
    brief.harness.as_mut().expect("harness").system_prompt.extend([
        "Today's date is 2026-01-02.".to_string(),
        "# Project instructions\n\n## AGENTS.md (scope: /w)\n\nThe rule of the parent.".to_string(),
    ]);
    brief.write(&directory).expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(20));
    assert_eq!(first.exit, Exit::Ok, "{first:?}");
    let bodies = service.request_bodies().await;
    let _ = run.finish();
    for (said, expected) in [
        ("The rule of the parent.", true),
        ("Today's date is now ", true),
        ("The rule of the worktree.", false),
        ("The project instructions have changed.", false),
    ] {
        assert_eq!(bodies[0].contains(said), expected, "{said}: {}", bodies[0]);
    }
}

/// The parent closes an idle teammate over its channel — the polite road a
/// `StopAgent` takes before `kill-pane` (design §2.2).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_parent_closes_an_idle_teammate_over_its_channel() {
    use runtime::subagent_panes::{channel_method, CloseReason, Exit};

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("quick answer\n").await.expect("start script");
    let directory = layout.root.path().join("agent-close-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let parent = FakeParent::start(layout.root.path().join("zo-events-parent.addr"));
    teammate_brief_v2(
        "agent-close-1",
        "Answer quickly.",
        "Explore",
        "read-only",
        Some(parent.discovery.clone()),
        Some(60_000),
    )
    .write(&directory)
    .expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(20));
    assert_eq!(first.exit, Exit::Ok);
    let (mut client, _child_session) = connect_to_teammate(&directory).await;
    // A Stop with nothing running is not an error …
    let stopped = client.call(method::CANCEL_TURN, serde_json::json!({})).await.unwrap();
    assert_eq!(stopped["cancelled"], false);
    // … and the door is answered.
    let closed = client
        .call(channel_method::TEAMMATE_CLOSE, serde_json::json!({"reason": "closed_by_parent"}))
        .await
        .expect("teammate.close");
    assert_eq!(closed["closing"], true, "{closed}");
    let closing = wait_for_closing(&directory, Duration::from_secs(10));
    assert_eq!(closing.exit, Exit::Closed);
    assert_eq!(closing.reason, Some(CloseReason::ClosedByParent));
    assert!(run.exit_code(Duration::from_secs(10)).is_some());
    drop(parent);
    let _ = run.finish();
}

/// A re-cut teammate continues the transcript its parent named (design §4
/// test 4): the second turn's request carries the first turn's words, the
/// system prompt is the carried harness (re-resolved zero times), and the
/// result is numbered where the parent's count left off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_re_cut_teammate_continues_the_transcript_it_was_given() {
    use runtime::subagent_panes::{Brief, CloseReason, Exit};

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("the survey says yes\n").await.expect("start script");
    let directory = layout.root.path().join("agent-resume-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let parent = FakeParent::start(layout.root.path().join("zo-events-parent.addr"));
    // Life 1: one turn, then the idle budget closes the pane.
    teammate_brief_v2(
        "agent-resume-1",
        "First question: how many edges?",
        "Explore",
        "read-only",
        Some(parent.discovery.clone()),
        Some(800),
    )
    .write(&directory)
    .expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let mut first_life = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(20));
    assert_eq!(first.exit, Exit::Ok);
    let transcript = first.transcript.clone().expect("the result names the child's transcript");
    let closing = wait_for_closing(&directory, Duration::from_secs(15));
    assert_eq!(closing.reason, Some(CloseReason::IdleBudget));
    assert!(first_life.exit_code(Duration::from_secs(10)).is_some());
    let _ = first_life.finish();

    // Life 2: the parent's resume re-cuts a pane on the SAME transcript,
    // numbering the next turn where its count left off.
    let mut brief = teammate_brief_v2(
        "agent-resume-1",
        "Second question: and nodes?",
        "Explore",
        "read-only",
        Some(parent.discovery.clone()),
        Some(60_000),
    );
    brief.resume_transcript = Some(transcript.clone());
    brief.first_turn = Some(2);
    let _ = fs::remove_file(directory.join(runtime::subagent_panes::RESULT_FINAL_FILE));
    brief.write(&directory).expect("write resume brief");
    assert_eq!(Brief::read(&directory).unwrap().first_turn(), 2);
    let transcript_arg = transcript.to_string_lossy().into_owned();
    let second_life = pty(
        &layout,
        service.base_url(),
        &["--teammate", &dir_arg, "--resume-transcript", &transcript_arg],
    );
    let second = wait_for_turn_result(&directory, 2, Duration::from_secs(20));
    assert_eq!(second.exit, Exit::Ok, "{second:?}");
    assert_eq!(second.turn, Some(2));
    assert_eq!(
        second.transcript.as_deref(),
        Some(transcript.as_path()),
        "the re-cut child wrote a different transcript"
    );
    wait_for_request_count(&service, 2).await;
    let bodies = service.request_bodies().await;
    assert!(
        bodies[1].contains("First question: how many edges?"),
        "the re-cut child did not continue the transcript: {}",
        &bodies[1][..bodies[1].len().min(400)]
    );
    assert!(bodies[1].contains("Second question: and nodes?"));
    // Zero re-resolution: both lives were shown the same carried harness.
    assert_eq!(system_prompt_of(&bodies[0]), system_prompt_of(&bodies[1]));
    assert!(system_prompt_of(&bodies[1]).contains(TEAMMATE_HARNESS_CANARY));
    let (mut client, _) = connect_to_teammate(&directory).await;
    let capabilities = client.call("session.capabilities", serde_json::json!({})).await.unwrap();
    assert_eq!(capabilities["launch"]["harness"], "carried");
    drop(parent);
    let _ = second_life.finish();
}

/// A pane child opens its PARENT's registry (design §4 test 5): the record
/// the brief names, under the parent's session id, so its boot-time reap
/// settles a dead-owner manifest in the parent's root and the capability
/// snapshot names that locator.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammate_opens_its_parents_registry_and_reaps_into_the_parents_root() {
    use runtime::subagent_panes::Exit;

    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("registry answer\n").await.expect("start script");
    let store = layout.root.path().join("agents");
    fs::create_dir_all(store.join("registries")).expect("store");
    let store = fs::canonicalize(&store).expect("canonical store");
    // The parent's record, as `AgentRegistry::open_for_session` persists it.
    let locator = tools::registry_locator_for(&store, TEAMMATE_PARENT_SESSION);
    let record = tools::RegistryRecord {
        session_id: TEAMMATE_PARENT_SESSION.to_string(),
        origin_cwd: layout.cwd.display().to_string(),
        root: store.display().to_string(),
        mirrors: Vec::new(),
        generation: 3,
        created_at: 1,
        last_execution_cwd: None,
        adoption_incomplete: false,
    };
    fs::write(&locator, serde_json::to_vec_pretty(&record).unwrap()).expect("write record");
    // A dead-owner running manifest of the parent's — the reap's quarry.
    let orphan = store.join("agent-orphan-1.json");
    fs::write(store.join("agent-orphan-1.md"), "# Agent\n").expect("orphan output");
    fs::write(
        &orphan,
        serde_json::json!({
            "agentId": "agent-orphan-1",
            "parentSessionId": TEAMMATE_PARENT_SESSION,
            "name": "orphan",
            "description": "left behind",
            "subagentType": "Explore",
            "model": null,
            "status": "running",
            "outputFile": store.join("agent-orphan-1.md"),
            "manifestFile": orphan,
            "createdAt": "100",
            "ownerPid": u32::MAX - 9,
            "startedAt": "100"
        })
        .to_string(),
    )
    .expect("write orphan manifest");

    let directory = store.join("agent-registry-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let parent = FakeParent::start(layout.root.path().join("zo-events-parent.addr"));
    let mut brief = teammate_brief_v2(
        "agent-registry-1",
        "Answer.",
        "Explore",
        "read-only",
        Some(parent.discovery.clone()),
        Some(60_000),
    );
    brief.registry_locator = Some(locator.clone());
    brief.write(&directory).expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let store_arg = store.to_string_lossy().into_owned();
    let run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--teammate", &dir_arg],
        &[("ZO_AGENT_STORE", &store_arg)],
    )
    .expect("spawn teammate");
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(20));
    assert_eq!(first.exit, Exit::Ok);
    let (mut client, _) = connect_to_teammate(&directory).await;
    let capabilities = client.call("session.capabilities", serde_json::json!({})).await.unwrap();
    assert_eq!(
        capabilities["identity"]["registry_locator"],
        serde_json::json!(locator.display().to_string())
    );
    // The child's reap reached the PARENT's root.
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        let stored: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&orphan).unwrap()).unwrap();
        if stored["status"] == "stopped" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the teammate never reaped the parent's dead-owner manifest: {stored}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // And the record it opened is the parent's, untouched in identity.
    let record: tools::RegistryRecord =
        serde_json::from_str(&fs::read_to_string(&locator).unwrap()).unwrap();
    assert_eq!(record.session_id, TEAMMATE_PARENT_SESSION);
    assert_eq!(record.root, store.display().to_string());
    drop(parent);
    let _ = run.finish();
}

/// A pane child's approval rides ITS channel and the answer continues its
/// turn; the parent's `auth.reload` fan-out reaches the child over the same
/// channel and the child says which account it now speaks for (design §4
/// test 6).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammates_approval_rides_its_own_channel_and_auth_reload_reaches_it() {
    use runtime::subagent_panes::{channel_method, Exit, CHANNEL_FILE};
    use zerocode_harness::Incoming;

    let layout = Layout::new();
    // Turn 1 answers clean; turn 2 — opened over the channel after the test
    // has subscribed — runs a write-shaped bash that parks on an approval.
    let service = ScriptedAnthropicService::text_then_bash(
        "ready for the command\n",
        "touch approval-canary.txt",
        "bash ran\n",
    )
    .await
    .expect("start text-then-bash script");
    let directory = layout.root.path().join("agent-approve-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let parent = FakeParent::start(layout.root.path().join("zo-events-parent.addr"));
    // `prompt` mode — a real mode a custom role may carry: every tool asks.
    teammate_brief_v2(
        "agent-approve-1",
        "Say you are ready.",
        "general-purpose",
        "prompt",
        Some(parent.discovery.clone()),
        Some(60_000),
    )
    .write(&directory)
    .expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let ready = wait_for_turn_result(&directory, 1, Duration::from_secs(20));
    assert_eq!(ready.exit, Exit::Ok, "{ready:?}");
    let (mut client, child_session) = connect_to_teammate(&directory).await;
    client.subscribe(&child_session, true).await.expect("subscribe to the child");
    let opened = client
        .call(
            method::STEER,
            serde_json::json!({"id": child_session, "text": "[message via SendMessage] Run the command."}),
        )
        .await
        .expect("open turn 2");
    assert_eq!(opened["receipt"], "queued", "{opened}");
    // The child's own channel carries the approval.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let prompt = loop {
        let incoming = tokio::time::timeout_at(deadline, client.next_incoming())
            .await
            .expect("a permission_prompt frame within the deadline")
            .expect("read")
            .expect("stream stayed open");
        if let Incoming::Frame(frame) = incoming {
            if frame["type"] == "permission_prompt" {
                break frame;
            }
        }
    };
    assert_eq!(prompt["tool_name"].as_str().map(str::to_ascii_lowercase).as_deref(), Some("bash"), "{prompt}");
    let prompt_id = prompt["prompt_id"].as_u64().expect("prompt id");
    // Answered on a second connection, as the window does.
    let (mut answerer, _) = connect_to_teammate(&directory).await;
    answerer
        .respond_to_permission(prompt_id, "allow_once")
        .await
        .expect("permission.respond");
    let second = wait_for_turn_result(&directory, 2, Duration::from_secs(30));
    assert_eq!(second.exit, Exit::Ok, "{second:?}");
    assert!(second.final_message.contains("bash ran"), "{second:?}");
    assert_eq!(second.usage.tool_calls, 1, "the approved tool ran once");
    assert!(
        layout.cwd.join("approval-canary.txt").exists(),
        "the approved command did not run in the child's cwd"
    );

    // The parent's fan-out road: the child's channel file, as
    // `tools::live_pane_children` hands it over, and one `auth.reload` call.
    let child = tools::PaneChildChannel {
        agent_id: "agent-approve-1".to_string(),
        channel: directory.join(CHANNEL_FILE),
    };
    let reloaded = child
        .call(
            channel_method::AUTH_RELOAD,
            serde_json::json!({"provider": "anthropic", "label": "work-account"}),
        )
        .expect("auth.reload reaches the child");
    assert_eq!(reloaded["reloaded"], serde_json::json!(["anthropic"]));
    assert_eq!(reloaded["account"]["label"], "work-account");
    // The child says so on its screen — the same notice a root pane shows.
    run.wait_for("계정 전환 · work-account", TEST_TIMEOUT);
    drop(parent);
    let _ = run.finish();
}

/// A brief whose harness carries the parent's MCP tool `mcp__ctx7__query`,
/// answered on `mcp_channel`.
fn teammate_mcp_brief(
    agent_id: &str,
    parent_channel: Option<PathBuf>,
    mcp_channel: PathBuf,
) -> runtime::subagent_panes::Brief {
    use runtime::subagent_panes::{channel_method, McpRoute, McpTool};
    let mut brief = teammate_brief_v2(
        agent_id,
        "Look tokio up in the docs.",
        "general-purpose",
        "danger-full-access",
        parent_channel,
        Some(60_000),
    );
    let harness = brief.harness.as_mut().expect("harness");
    harness.allowed_tools.insert("mcp__ctx7__query".to_string());
    harness.mcp = Some(McpRoute {
        tools: vec![McpTool {
            name: "mcp__ctx7__query".to_string(),
            description: Some("docs lookup".to_string()),
            input_schema: serde_json::json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            required_permission: Some("read-only".to_string()),
        }],
        channel: Some(mcp_channel),
        method: channel_method::MCP_CALL.to_string(),
    });
    brief
}

/// A teammate that is stopped and closed while its parent still works on an
/// MCP call leaves without the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_closed_teammate_does_not_wait_for_its_parents_mcp_answer() {
    use runtime::subagent_panes::channel_method;

    let layout = Layout::new();
    layout.with_subagent_limits(&serde_json::json!({"channelTimeoutMs": 500}));
    let service = ScriptedAnthropicService::mcp_tool("mcp__ctx7__query", "never asked for\n")
        .await
        .expect("start mcp script");
    let directory = layout.root.path().join("agent-mcp-2");
    fs::create_dir_all(&directory).expect("teammate directory");
    // A parent that takes the call and never answers it.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let discovery = layout.root.path().join("zo-events-parent.addr");
    let addr = listener.local_addr().expect("addr");
    fs::write(&discovery, format!("{addr}\n\n{TEAMMATE_PARENT_SESSION}\n")).expect("write discovery file");
    teammate_mcp_brief("agent-mcp-2", None, discovery)
        .write(&directory)
        .expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let mut run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let (held, _) = tokio::time::timeout(TEST_TIMEOUT, listener.accept())
        .await
        .expect("the teammate never called the parent's tool")
        .expect("accept");
    // The two words a parent's stop says (`close_pane_child`).
    let (mut client, _) = connect_to_teammate(&directory).await;
    client.call(method::CANCEL_TURN, serde_json::json!({})).await.expect("turn.cancel");
    client
        .call(channel_method::TEAMMATE_CLOSE, serde_json::json!({"reason": "closed_by_parent"}))
        .await
        .expect("teammate.close");
    wait_for_closing(&directory, Duration::from_secs(10));
    assert!(
        run.exit_code(Duration::from_secs(10)).is_some(),
        "the closed teammate still waits for an answer nobody asks for"
    );
    drop(held);
    let _ = run.finish();
}

/// A pane child's MCP call goes to its PARENT's runtime over the parent's
/// channel (design §2.1: `mcp` is a routing coordinate, and the inline
/// passthrough's road with a socket in the middle): the harness advertises
/// the parent's tool, the model calls it, the parent hears `mcp.call` with
/// the tool's name and input, and the answer is the tool result the child's
/// next request carries.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_teammates_mcp_call_is_answered_by_its_parent_over_the_channel() {
    use runtime::subagent_panes::Exit;

    let layout = Layout::new();
    let service = ScriptedAnthropicService::mcp_tool("mcp__ctx7__query", "the docs say yes\n")
        .await
        .expect("start mcp script");
    let directory = layout.root.path().join("agent-mcp-1");
    fs::create_dir_all(&directory).expect("teammate directory");
    let parent = FakeParent::start(layout.root.path().join("zo-events-parent.addr"));
    let brief = teammate_mcp_brief("agent-mcp-1", Some(parent.discovery.clone()), parent.discovery.clone());
    brief.write(&directory).expect("write brief");
    let dir_arg = directory.to_string_lossy().into_owned();
    let run = pty(&layout, service.base_url(), &["--teammate", &dir_arg]);
    let first = wait_for_turn_result(&directory, 1, Duration::from_secs(30));
    assert_eq!(first.exit, Exit::Ok, "{first:?}");
    assert!(first.final_message.contains("the docs say yes"), "{first:?}");
    assert_eq!(first.usage.tool_calls, 1, "the MCP tool ran once");
    // The parent heard the call, with the tool's name and input …
    let calls: Vec<serde_json::Value> = parent
        .asked()
        .into_iter()
        .filter(|request| request["method"] == "mcp.call")
        .collect();
    assert_eq!(calls.len(), 1, "the parent heard {} mcp.call(s)", calls.len());
    assert_eq!(calls[0]["params"]["name"], "mcp__ctx7__query");
    assert_eq!(calls[0]["params"]["input"]["q"], "tokio");
    assert_eq!(calls[0]["token"], "parent-token", "the parent's token rides the call");
    // … the model was offered the parent's tool, and its answer came back as
    // the tool result.
    wait_for_request_count(&service, 2).await;
    let bodies = service.request_bodies().await;
    assert!(bodies[0].contains("\"mcp__ctx7__query\""), "the parent's MCP tool was not advertised");
    assert!(
        bodies[1].contains("PARENT-MCP-ANSWER for tokio"),
        "the parent's answer did not reach the model as the tool result"
    );
    drop(parent);
    let _ = run.finish();
}

/// `Agent{subagent_type: "fork"}` inherits the PARENT's conversation (t-2875,
/// Claude Code's fork contract). The parent reads `fixture.txt`, then asks
/// the same question of a fork and of a plain agent, blocking on each:
///
/// - the fork answers from the inherited `read_file` result with ZERO tool
///   calls — one provider request, carrying the parent's typed prompt, the
///   parent's read and the parent's system prompt verbatim;
/// - it runs on the parent's model although the call named another one;
/// - the plain agent, given the same question in a fresh context, has to
///   call `read_file` first — two requests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_fork_answers_from_the_parents_context_while_a_plain_agent_reads_again() {
    use e2e::scripted::{
        body_text_contains, has_tool_result_id, user_text_contains, CHILD_READ_ID,
        FORK_ANSWER_AFTER_READ, FORK_ANSWER_FROM_CONTEXT, FORK_FIXTURE_MARKER, FORK_IGNORED_MODEL,
        FORK_QUESTION, FORK_SPAWN_ID, PARENT_READ_ID,
    };

    let layout = Layout::new();
    layout.fixture(&format!("first line\n{FORK_FIXTURE_MARKER}\nlast line\n"));
    let service = ScriptedAnthropicService::fork_inherits_parent_reading(
        "### Fork scenario done\n\n- both children answered\n",
    )
    .await
    .expect("start fork script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Read fixture.txt, then delegate the marker question twice\r")
        .expect("send fork prompt");
    run.wait_for("both children answered", Duration::from_secs(45));

    let bodies = service.request_bodies().await;
    let parsed: Vec<serde_json::Value> = bodies
        .iter()
        .map(|body| serde_json::from_str(body).expect("request body is JSON"))
        .collect();
    let is_child = |body: &serde_json::Value| user_text_contains(body, FORK_QUESTION);
    let parent: Vec<usize> = (0..parsed.len()).filter(|&i| !is_child(&parsed[i])).collect();
    let fork: Vec<usize> = (0..parsed.len())
        .filter(|&i| is_child(&parsed[i]) && has_tool_result_id(&parsed[i], FORK_SPAWN_ID))
        .collect();
    let plain: Vec<usize> = (0..parsed.len())
        .filter(|&i| is_child(&parsed[i]) && !has_tool_result_id(&parsed[i], FORK_SPAWN_ID))
        .collect();
    assert_eq!(
        parent.len(),
        4,
        "the parent runs read → fork → plain → final; saw {} requests in all",
        parsed.len()
    );
    assert_eq!(
        fork.len(),
        1,
        "a fork inherits the parent's read and answers at once — every extra request is a tool \
         call it should not have needed ({} fork requests, {} in all)",
        fork.len(),
        parsed.len()
    );
    let fork_body = &parsed[fork[0]];
    assert!(
        has_tool_result_id(fork_body, PARENT_READ_ID)
            && body_text_contains(fork_body, FORK_FIXTURE_MARKER),
        "the fork's request does not carry the parent's read_file result"
    );
    assert!(
        user_text_contains(fork_body, "Read fixture.txt, then delegate"),
        "the fork's request does not carry the parent's typed prompt"
    );
    assert_eq!(
        system_prompt_of(&bodies[fork[0]]),
        system_prompt_of(&bodies[parent[1]]),
        "the fork runs under a system prompt other than its parent's"
    );
    assert_eq!(
        fork_body["model"], parsed[parent[1]]["model"],
        "a fork runs on the parent's model — the call's `model` is ignored"
    );
    assert_ne!(fork_body["model"].as_str(), Some(FORK_IGNORED_MODEL));

    assert_eq!(
        plain.len(),
        2,
        "a plain agent with the same question reads the file: one request to call read_file, \
         one carrying its result"
    );
    assert!(
        !body_text_contains(&parsed[plain[0]], FORK_FIXTURE_MARKER),
        "a plain agent starts without the parent's context"
    );
    assert!(has_tool_result_id(&parsed[plain[1]], CHILD_READ_ID));
    // The parent heard both answers, each from its own road.
    assert!(body_text_contains(&parsed[parent[2]], FORK_ANSWER_FROM_CONTEXT));
    assert!(body_text_contains(&parsed[parent[3]], FORK_ANSWER_AFTER_READ));
    let _ = run.finish();
}

// ── t-2901: the two scheduling tools open a turn when the session is idle ────
//
// Before this wave `CronCreate` answered `automatic_scheduler_status:
// not_wired` and `ScheduleWakeup` wrote a file nobody read — both promised a
// future turn that never came (t-2877 axes H1/H2). These three scenarios run
// the real binary against the scripted provider and wait, on the wall clock,
// for the turn the tool promised.

fn pty_with_env(layout: &Layout, base_url: &str, args: &[&str], env: &[(&str, &str)]) -> PtyRun {
    PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        base_url,
        args,
        env,
    )
    .expect("spawn zo in PTY")
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_secs()
}

fn parse_body(body: &str) -> serde_json::Value {
    serde_json::from_str(body).expect("request body is JSON")
}

/// Poll the scripted provider until `count` requests have arrived.
async fn wait_for_requests(
    service: &ScriptedAnthropicService,
    count: usize,
    deadline: Instant,
) -> Vec<String> {
    loop {
        let bodies = service.request_bodies().await;
        if bodies.len() >= count {
            return bodies;
        }
        assert!(
            Instant::now() < deadline,
            "only {} of {count} requests arrived before the deadline",
            bodies.len()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The five-field expression that names exactly the local minute `secs` falls
/// in — zo's cron registry reads a schedule against the session's own wall
/// clock (`cron_matching_reads_the_zones_wall_clock_with_vixie_semantics`).
fn cron_expression_for_local_minute(secs: u64) -> String {
    // Howard Hinnant's civil-from-days, the same arithmetic the registry uses,
    // over the same wall-clock shift the registry applies before it.
    let secs = secs.saturating_add_signed(core_types::date::local_utc_offset_secs());
    let days = i64::try_from(secs / 86_400).expect("day count fits");
    let z = days + 719_468;
    // The year is not needed for a five-field expression, only the era's day.
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let minute = (secs / 60) % 60;
    let hour = (secs / 3_600) % 24;
    format!("{minute} {hour} {day} {month} *")
}

/// H₁: a cron aimed at the next minute fires within five seconds of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_wait_e2e_cron_aimed_at_the_next_minute_fires_within_five_seconds() {
    const MARKER: &str = "CRON_TURN_MARKER_T2901";
    let now = unix_secs();
    // The boot card and the registering turn must land before the minute the
    // cron names; near the boundary aim one minute further. This test starts
    // beside eleven others, each with its own zo.
    let mut boundary = now - now % 60 + 60;
    if now % 60 >= 35 {
        boundary += 60;
    }
    let schedule = cron_expression_for_local_minute(boundary);
    let service = ScriptedAnthropicService::tool_calls(
        &[(
            "CronCreate",
            serde_json::json!({
                "schedule": schedule,
                "prompt": format!("{MARKER} report that the cron fired"),
                "description": "t-2901 one-shot"
            }),
        )],
        "cron registered",
    )
    .await
    .expect("start cron script");
    let layout = Layout::new();
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"register the cron\r").expect("send prompt");
    // A schedule zo asks for is a person's to approve, in full access too
    // (`runtime::schedule_guard`): the card stands with no row chosen, and the
    // row's number is the yes.
    run.wait_for("A schedule runs by itself", TEST_TIMEOUT);
    run.wait_for("Press a number", TEST_TIMEOUT);
    run.send(b"1").expect("allow this schedule once");
    run.wait_for("cron registered", TEST_TIMEOUT);

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "the registering turn is one tool call and one answer");
    let receipt = parse_body(&bodies[1]);
    assert!(
        !e2e::scripted::body_text_contains(&receipt, "not_wired"),
        "the CronCreate receipt still claims the scheduler is not wired:\n{}",
        bodies[1]
    );
    assert!(
        e2e::scripted::body_text_contains(&receipt, "session_idle"),
        "the CronCreate receipt does not name the session scheduler:\n{}",
        bodies[1]
    );

    let deadline = Instant::now()
        + Duration::from_secs((boundary + 5).saturating_sub(unix_secs()));
    let bodies = wait_for_requests(&service, 3, deadline).await;
    let fired_at = unix_secs();
    assert!(
        e2e::scripted::user_text_contains(&parse_body(&bodies[2]), MARKER),
        "the fired turn does not carry the cron's prompt:\n{}",
        bodies[2]
    );
    assert!(
        fired_at >= boundary,
        "the cron fired at {fired_at}, before its minute {boundary}"
    );
    run.wait_for("autonomous → cron", TEST_TIMEOUT);
    let _ = run.finish();
}

/// A plain run on a pipe has nobody at it, so a schedule zo asks for is
/// refused at once — while the pipe is still open. The refusal goes back to
/// the model with nothing more written into the pipe: a run that waited for a
/// line there would take whatever a program wrote for a person's answer, and
/// this scene would never see its second request. Nothing is registered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_piped_plain_run_refuses_a_schedule_while_its_pipe_is_open() {
    let service = ScriptedAnthropicService::tool_calls(
        &[(
            "CronCreate",
            serde_json::json!({
                "schedule": "0 9 * * 1-5",
                "prompt": "PIPED_SCHEDULE check the wallet",
            }),
        )],
        "schedule refused",
    )
    .await
    .expect("start the schedule script");
    let layout = Layout::new();
    let (cwd, home, sessions, state) =
        (layout.cwd.clone(), layout.home.clone(), layout.sessions.clone(), layout.state.clone());
    let base_url = service.base_url().to_string();
    let (close, closed) = std::sync::mpsc::channel::<()>();
    let run = tokio::task::spawn_blocking(move || {
        run_pipe_held_open(
            &cwd,
            &home,
            &sessions,
            &state,
            &base_url,
            &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
            b"register the schedule\n",
            move || {
                let _ = closed.recv_timeout(Duration::from_secs(60));
            },
        )
    });

    // The call's refusal reaches the model while the pipe stands open.
    let bodies = wait_for_requests(&service, 2, Instant::now() + TEST_TIMEOUT).await;
    let refusal = parse_body(&bodies[1]);
    assert!(
        e2e::scripted::body_text_contains(&refusal, "no person said yes"),
        "the schedule was not refused for want of a person:\n{}",
        bodies[1]
    );
    let _ = close.send(());
    let output = run.await.expect("the run's thread").expect("zo ran");

    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(said.contains("only a person may allow it"), "the run did not say what it decided:\n{said}");
    assert!(
        !layout.cwd.join(".zo/registries/crons.json").exists(),
        "a schedule nobody approved was registered"
    );
}

/// H₂: a 45-second `ScheduleWakeup` fires once, inside a 90-second window.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_wait_e2e_schedule_wakeup_fires_once_inside_ninety_seconds() {
    const MARKER: &str = "WAKEUP_TURN_MARKER_T2901";
    let service = ScriptedAnthropicService::tool_calls(
        &[(
            "ScheduleWakeup",
            serde_json::json!({
                "delaySeconds": 45,
                "reason": "poll the build",
                "prompt": format!("{MARKER} the build should be done by now")
            }),
        )],
        "wakeup scheduled",
    )
    .await
    .expect("start wakeup script");
    let layout = Layout::new();
    let args = interactive_args();
    // The limits table's floor is a minute; the scenario asks for 45 s and
    // wants that honoured, so lower the floor through the table's own knob.
    let mut run = pty_with_env(
        &layout,
        service.base_url(),
        &args,
        &[("ZO_AUTONOMY_MIN_MODEL_WAKEUP_SECS", "1")],
    );
    run.wait_for(READY, TEST_TIMEOUT);
    let asked = Instant::now();
    run.send(b"check back on the build later\r").expect("send prompt");
    run.wait_for("wakeup scheduled", TEST_TIMEOUT);

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "the scheduling turn is one tool call and one answer");
    assert!(
        e2e::scripted::body_text_contains(&parse_body(&bodies[1]), "session_idle"),
        "the ScheduleWakeup receipt does not name the session scheduler:\n{}",
        bodies[1]
    );
    // The scheduler adopted the record and says when it fires.
    run.wait_for("wakeup: loop-1 armed", TEST_TIMEOUT);

    let bodies = wait_for_requests(&service, 3, asked + Duration::from_secs(90)).await;
    let elapsed = asked.elapsed();
    assert!(
        elapsed >= Duration::from_secs(44),
        "the wakeup fired after {elapsed:?}, before the 45 s it asked for"
    );
    assert!(
        e2e::scripted::user_text_contains(&parse_body(&bodies[2]), MARKER),
        "the fired turn does not carry the stored prompt:\n{}",
        bodies[2]
    );
    // The fired turn scheduled nothing, so the loop ends and nothing else fires.
    run.wait_for("no further wakeup", TEST_TIMEOUT);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(
        service.request_bodies().await.len(),
        3,
        "a single ScheduleWakeup fired more than once"
    );
    let _ = run.finish();
}

/// A wakeup the model stops in the same turn never fires.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_stopped_wakeup_never_fires() {
    const MARKER: &str = "WAKEUP_NEVER_MARKER_T2901";
    let service = ScriptedAnthropicService::tool_calls(
        &[
            (
                "ScheduleWakeup",
                serde_json::json!({
                    "delaySeconds": 2,
                    "reason": "look again shortly",
                    "prompt": format!("{MARKER} this must never open a turn")
                }),
            ),
            ("ScheduleWakeup", serde_json::json!({"stop": true})),
        ],
        "wakeup cancelled",
    )
    .await
    .expect("start stop script");
    let layout = Layout::new();
    let args = interactive_args();
    let mut run = pty_with_env(
        &layout,
        service.base_url(),
        &args,
        &[("ZO_AUTONOMY_MIN_MODEL_WAKEUP_SECS", "1")],
    );
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"schedule then cancel\r").expect("send prompt");
    run.wait_for("wakeup cancelled", TEST_TIMEOUT);

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 3, "two tool calls and one answer");
    assert!(
        e2e::scripted::body_text_contains(&parse_body(&bodies[2]), "\"stopped\": true"),
        "the stop call was not honoured:\n{}",
        bodies[2]
    );
    // The scheduler saw both records in order: armed, then stopped.
    run.wait_for("wakeup: loop-1 stopped", TEST_TIMEOUT);

    tokio::time::sleep(Duration::from_secs(8)).await;
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 3, "a stopped wakeup opened a turn");
    assert!(
        !bodies
            .iter()
            .any(|body| e2e::scripted::user_text_contains(&parse_body(body), MARKER)),
        "the stopped wakeup's prompt reached the provider"
    );
    let _ = run.finish();
}

/// The append-only frontend runs the same driver: a wakeup scheduled from a
/// `--plain` session fires there too, and the notices are its system lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_frontend_fires_a_wakeup_from_the_same_engine() {
    const MARKER: &str = "WAKEUP_PLAIN_MARKER_T2901";
    let service = ScriptedAnthropicService::tool_calls(
        &[(
            "ScheduleWakeup",
            serde_json::json!({
                "delaySeconds": 2,
                "reason": "look again shortly",
                "prompt": format!("{MARKER} the plain frontend woke up")
            }),
        )],
        "plain wakeup scheduled",
    )
    .await
    .expect("start plain wakeup script");
    let layout = Layout::new();
    // A pty, not a pipe: a pipe's EOF ends the plain session before any
    // wakeup could fire — the same way a `claude -p` run does not linger.
    let mut run = pty_with_env(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"],
        &[("ZO_AUTONOMY_MIN_MODEL_WAKEUP_SECS", "1")],
    );
    run.send(b"check back shortly\r").expect("send prompt");
    run.wait_for("plain wakeup scheduled", TEST_TIMEOUT);
    run.wait_for("wakeup: loop-1 armed", TEST_TIMEOUT);

    let bodies = wait_for_requests(&service, 3, Instant::now() + TEST_TIMEOUT).await;
    assert!(
        e2e::scripted::user_text_contains(&parse_body(&bodies[2]), MARKER),
        "the plain frontend's fired turn does not carry the stored prompt:\n{}",
        bodies[2]
    );
    run.wait_for("no further wakeup", TEST_TIMEOUT);
    let _ = run.finish();
}

/* ---- PushNotification (t-2943): the receipt names the road ---- */

/// The scripted turn every push scenario runs: one `PushNotification` call in
/// Claude Code's shape, then a final answer.
async fn push_notification_script(message: &str) -> ScriptedAnthropicService {
    ScriptedAnthropicService::tool_calls(
        &[(
            "PushNotification",
            serde_json::json!({"message": message, "status": "proactive"}),
        )],
        "push handled",
    )
    .await
    .expect("start push script")
}

/// The words the receipt says for the two roads a bare pty can take, pinned
/// where the design table pins them.
const PUSH_ROAD_ATTENDED: &str = "skipped: attended";
const PUSH_ROAD_TERMINAL: &str = "\"road\": \"terminal\"";

/// A person who just typed the prompt is at the keyboard: the tool skips,
/// the receipt says so, and nothing rings — Claude Code's own rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_push_notification_is_skipped_while_the_person_is_at_the_keyboard() {
    let service = push_notification_script("Build is green; merge when you are back").await;
    let layout = Layout::new();
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"tell me when the build is done\r").expect("send prompt");
    run.wait_for("push handled", TEST_TIMEOUT);
    let capture = run.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one tool call and one answer");
    let receipt = parse_body(&bodies[1]);
    assert!(
        e2e::scripted::body_text_contains(&receipt, PUSH_ROAD_ATTENDED),
        "a person who just typed must read as attended:\n{}",
        bodies[1]
    );
    assert!(
        find_bytes(&capture, b"\x1b]777;notify;").is_none(),
        "a skipped push must not ring the terminal"
    );
}

/// With the attended window closed through the table's own knob, the same
/// turn takes the terminal road: the receipt says `terminal`, and the pty
/// sees the bell and the OSC 777 notification carrying the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_push_notification_rings_the_bare_terminal_when_nobody_is_at_the_keyboard() {
    let service = push_notification_script("Build is green; merge when you are back").await;
    let layout = Layout::new();
    let args = interactive_args();
    let mut run = pty_with_env(
        &layout,
        service.base_url(),
        &args,
        &[("ZO_PUSH_ATTENDED_WINDOW_MS", "0")],
    );
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"tell me when the build is done\r").expect("send prompt");
    run.wait_for("push handled", TEST_TIMEOUT);
    let capture = run.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one tool call and one answer");
    assert!(
        e2e::scripted::body_text_contains(&parse_body(&bodies[1]), PUSH_ROAD_TERMINAL),
        "the receipt must name the terminal road:\n{}",
        bodies[1]
    );
    let osc_777 = b"\x1b]777;notify;";
    let at = capture
        .windows(osc_777.len())
        .position(|window| window == osc_777)
        .expect("the pty saw the OSC 777 notification");
    let rest = &capture[at + osc_777.len()..];
    let end = rest.iter().position(|byte| *byte == 0x07).expect("BEL terminates the OSC");
    let payload = String::from_utf8_lossy(&rest[..end]).into_owned();
    assert!(
        payload.ends_with(";Build is green; merge when you are back"),
        "the notification carries the message: {payload:?}"
    );
    assert!(
        find_bytes(&capture, b"\x1b]9;Build is green; merge when you are back\x07").is_some(),
        "iTerm2's OSC 9 carries the same body"
    );
    // `split` yields one more piece than there are BELs.
    assert!(
        capture.split(|byte| *byte == 0x07).count() > 3,
        "one BEL to ring and one to close each OSC"
    );
}

/// t-2999: a model-authored reserved implementation model is refused; the
/// next scripted step writes inline and there is no child provider request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_reserved_implementation_refusal_is_followed_by_inline_work() {
    let layout = Layout::new();

    let service = ScriptedAnthropicService::tool_calls(&[
        ("Agent", serde_json::json!({"description":"implement copy", "subagent_type":"general-purpose", "prompt":"Write the new copy in index.html.", "model":"claude-fable-5-1", "allow_cross_provider":true, "background":false})),
        ("write_file", serde_json::json!({"path":"inline-result.txt", "content":"implemented inline after refusal"})),
        ("bash", serde_json::json!({"command":"python3 - <<'PY'\nfrom pathlib import Path\nassert Path('inline-result.txt').read_text().strip()\nPY"})),
    ], "implementation-finished-marker").await.unwrap();
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    // Authorizes delegation, but never names or authorizes a model exception.
    run.send(b"Use one specialist to implement the copy.\r").unwrap();
    run.wait_for_history_row("implementation-finished-marker", TEST_TIMEOUT);
    let capture = run.finish();

    assert_eq!(fs::read_to_string(layout.cwd.join("inline-result.txt")).unwrap(), "implemented inline after refusal");
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 4, "no child or pinned retry request");
    assert!(requests[1].contains("reserved for orchestration") && requests[1].contains("Do this work inline"));
    let screen = strip_ansi(&String::from_utf8_lossy(&capture));
    assert!(screen.lines().any(|line| line.contains("Spawn(") && line.contains("Implementation model")) && screen.contains("reserved for orchestration"), "the row says the refusal's own first words:\n{screen}");
    assert!(!screen.lines().any(|line| line.contains("Spawn ") && line.contains("failed")), "a policy verdict is not drawn as a failure:\n{screen}");
}

/// Stays in front until zo has recorded that the background command failed,
/// twenty seconds at most. What the next request says of that end then hangs on
/// the record and not on how busy the machine is.
fn until_the_end_is_recorded(layout: &Layout) -> String {
    format!(
        "i=0; while ! grep -qs '\"status\":\"failed\"' '{}'/projects/*/state/{}/*.json && [ \"$i\" -lt 400 ]; do sleep 0.05; i=$((i + 1)); done; sleep 0.2; printf boundary-ready",
        layout.state.display(),
        runtime::task_registry::BACKGROUND_TASK_STORE_DIR,
    )
}

/// t-3000: a server dies while another tool is running. Its next request,
/// transcript, session state and a reopened `TaskOutput` all retain the fact.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_background_exit_reaches_next_boundary_and_persisted_task_output() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(&[
        ("bash", serde_json::json!({"command":"sleep 0.15; printf 'server-last-diagnostic\\n'; exit 7", "run_in_background":true})),
        ("bash", serde_json::json!({"command": until_the_end_is_recorded(&layout)})),
    ], "background-boundary-finished-marker").await.unwrap();
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the server in background and check it.\r").unwrap();
    run.wait_for_history_row("background-boundary-finished-marker", TEST_TIMEOUT);
    let capture = run.finish();

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].matches("exited (code 7)").count(), 1, "one notice at next tool boundary");
    assert!(requests[2].contains("exited (code 7)") && requests[2].contains("server-last-diagnostic"));
    let transcript = transcripts(&layout.sessions).into_iter().next().unwrap();
    let session_id = session_id_of(&transcript);
    let path = layout.state.join("projects").join(runtime::project_slug(&fs::canonicalize(&layout.cwd).unwrap())).join("state")
        .join(runtime::task_registry::BACKGROUND_TASK_STORE_DIR).join(format!("{session_id}.json"));
    let registry = runtime::task_registry::TaskRegistry::with_persistence_path(Some(path.clone()));
    let tasks = registry.list(None);
    assert_eq!(tasks.len(), 1, "{}", path.display());
    let task = &tasks[0];
    assert_eq!(task.exit_code, Some(7));
    let context = tools::ToolContext::new().with_tasks(registry);
    context.set_session_id(&session_id);
    let output = tools::execute_tool(&context, "TaskOutput", &serde_json::json!({"task_id":task.task_id})).unwrap();
    assert!(output.contains("server-last-diagnostic") && output.contains("failed"));
    let persisted = fs::read_to_string(transcript).unwrap();
    assert_eq!(persisted.matches("exited (code 7)").count(), 1);
    let screen = strip_ansi(&String::from_utf8_lossy(&capture));
    assert!(screen.contains("exited (code 7)"), "{screen}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_headless_background_exit_reaches_the_model_at_a_tool_boundary() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(&[
        ("bash", serde_json::json!({"command":"sleep 0.15; printf headless-tail; exit 9", "run_in_background":true})),
        ("bash", serde_json::json!({"command": until_the_end_is_recorded(&layout)})),
    ], "headless-background-finished").await.unwrap();
    let output = run_pipe(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"], b"Run a background command and check it.\n/exit\n").unwrap();
    assert!(output.status.success());
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].matches("exited (code 9)").count(), 1);
    assert!(requests[2].contains("headless-tail") && requests[2].contains("use TaskOutput"));
}

async fn terminal_background_group_ends_when_zo_exits(
    controlling: bool,
    end: impl FnOnce(&mut PtyRun) -> Option<i32>,
) {
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpListener;

    let layout = Layout::new();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    // The shell stays alive beside its child. The child's socket closes when
    // the whole group exits, or when the test drops its end on failure.
    let command = format!(
        "python3 -c 'import socket; s = socket.create_connection((\"127.0.0.1\", {}), 30); s.recv(1)'; :",
        listener.local_addr().unwrap().port(),
    );
    let service = ScriptedAnthropicService::background_bash(&command, "terminal-background-started")
        .await
        .unwrap();
    let args = interactive_args();
    let mut run = if controlling {
        PtyRun::spawn_controlling(
            &layout.cwd,
            &layout.home,
            &layout.sessions,
            &layout.state,
            service.base_url(),
            &args,
        )
        .expect("spawn zo as the controlling PTY's session leader")
    } else {
        pty(&layout, service.base_url(), &args)
    };
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Start a background server.\r").unwrap();
    run.wait_for_history_row("terminal-background-started", TEST_TIMEOUT);
    let (mut socket, _) = tokio::time::timeout(TEST_TIMEOUT, listener.accept())
        .await
        .expect("background child announced that it was running")
        .unwrap();

    assert_eq!(end(&mut run), Some(0), "zo exits promptly");
    let stopped = tokio::time::timeout(Duration::from_secs(3), socket.read(&mut [0])).await;
    assert!(
        matches!(stopped, Ok(Ok(0))),
        "the background group is still running after zo exited: {stopped:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_terminal_background_group_ends_after_exit() {
    terminal_background_group_ends_when_zo_exits(true, |run| {
        run.send(b"/exit\r").unwrap();
        run.exit_code(TEST_TIMEOUT)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_terminal_background_group_ends_after_hangup() {
    terminal_background_group_ends_when_zo_exits(true, |run| run.hang_up(TEST_TIMEOUT)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_terminal_background_group_ends_when_a_detached_pty_closes() {
    terminal_background_group_ends_when_zo_exits(false, |run| run.hang_up(TEST_TIMEOUT)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_terminal_background_group_ends_after_sigterm() {
    terminal_background_group_ends_when_zo_exits(true, |run| {
        let pid = nix::unistd::Pid::from_raw(i32::try_from(run.pid()).unwrap());
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).expect("send SIGTERM to test zo");
        run.exit_code(TEST_TIMEOUT)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // the server script is most of it, and it reads as one program
async fn e2e_background_server_keeps_answering_after_headless_zo_exits() {
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpListener;

    let layout = Layout::new();
    let ready = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    fs::write(layout.cwd.join("background_server.py"), r#"
import sys
import time

# Each step's wall time, for the test to print when no address arrives.
def note(step):
    with open("server-start.log", "a") as log:
        log.write(f"{time.time():.3f} {step}\n")

note(f"python {sys.version.split()[0]} ({sys.executable}) started")
import errno
import os
import socket
import socketserver
import stat
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
note("imported http.server")

class ServerHandler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        errors = []
        if self.path == "/write":
            for fd in (1, 2):
                try:
                    os.write(fd, b"served request\n")
                except OSError as error:
                    errors.append(f"fd {fd}: {errno.errorcode[error.errno]}")
        if errors:
            Path("server-write-errors.txt").write_text(", ".join(errors))
            self.server.write_failed = True
        self.send_response(500 if errors else 200)
        if self.path == "/health":
            files = [os.fstat(fd) for fd in (1, 2)]
            self.send_header("X-Regular-Output", str(all(
                stat.S_ISREG(file.st_mode) for file in files
            )))
        self.end_headers()
        self.wfile.write(b"ready")

# HTTPServer.server_bind names the server by socket.getfqdn, a reverse lookup
# CI's macOS runner never finished in 10 s; the address is name enough here.
class Server(HTTPServer):
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]

with Server(("127.0.0.1", 0), ServerHandler) as server:
    note(f"bound port {server.server_port} as {server.server_name}")
    server.timeout = float(sys.argv[2])
    server.write_failed = False
    with socket.create_connection(("127.0.0.1", int(sys.argv[1])), server.timeout) as ready:
        ready.sendall(server.server_port.to_bytes(2, "big"))
    note("announced the port")
    for _ in range(3):
        server.handle_request()
        if server.write_failed:
            break
"#).unwrap();
    let command = format!(
        "exec python3 background_server.py {} {}",
        ready.local_addr().unwrap().port(),
        TEST_TIMEOUT.as_secs(),
    );
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", serde_json::json!({"command": command, "run_in_background": true}))],
        "background-server-started",
    ).await.unwrap();
    let zo_started = std::time::SystemTime::now();
    let output = run_pipe(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"], b"Start a background server.\n/exit\n").unwrap();
    let zo_ran = zo_started.elapsed().unwrap_or_default();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("background-server-started"), "{output:?}");

    let Ok(port) = tokio::time::timeout(TEST_TIMEOUT, async {
        let (mut socket, _) = ready.accept().await.unwrap();
        socket.read_u16().await.unwrap()
    }).await else {
        panic!(
            "the server announced its address: nothing within {TEST_TIMEOUT:?} of zo's exit\n{}",
            background_server_startup(&layout, zo_started, zo_ran, &service.request_bodies().await, &output),
        );
    };
    let client = reqwest::Client::builder().no_proxy().timeout(TEST_TIMEOUT).build().unwrap();
    for path in ["health", "write", "write"] {
        let response = client.get(format!("http://127.0.0.1:{port}/{path}")).send().await.unwrap();
        let status = response.status();
        assert_eq!(status, reqwest::StatusCode::OK,
            "GET /{path} after zo exited, stdio errors: {:?}",
            fs::read_to_string(layout.cwd.join("server-write-errors.txt")).ok());
        if path == "health" {
            assert_eq!(
                response.headers().get("x-regular-output").and_then(|header| header.to_str().ok()),
                Some("True"),
                "both output streams point to regular files",
            );
        }
        assert_eq!(response.text().await.unwrap(), "ready");
    }
    let output_dir = layout.state.join("zo-bash-raw");
    let files: Vec<_> = fs::read_dir(output_dir)
        .expect("the background output files stay named after zo exits")
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    assert_eq!(files, ["served request\nserved request\n"; 2]);
}

/// What a background server that never announced its address left behind:
/// each step its script logged, in seconds after zo started; the result zo
/// gave the model for the `bash` call; the server's two output files; and
/// zo's stderr. CI's macOS timed the test out in each run from 11-25 to 11-27
/// while a local Mac passed it, and a bare `Elapsed` named no step (t-133401).
fn background_server_startup(
    layout: &Layout,
    zo_started: std::time::SystemTime,
    zo_ran: Duration,
    requests: &[String],
    output: &std::process::Output,
) -> String {
    use std::fmt::Write as _;

    let mut report = format!("zo ran {:.3}s and exited {}\n", zo_ran.as_secs_f64(), output.status);
    let started = zo_started.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    report.push_str("server steps, seconds after zo started:\n");
    match fs::read_to_string(layout.cwd.join("server-start.log")) {
        Ok(log) => {
            for line in log.lines() {
                let (stamp, step) = line.split_once(' ').unwrap_or((line, ""));
                match stamp.parse::<f64>() {
                    Ok(stamp) => writeln!(report, "  {:+.3}s {step}", stamp - started),
                    Err(_) => writeln!(report, "  {line}"),
                }
                .unwrap();
            }
        }
        Err(error) => writeln!(report, "  none ({error}): the script never ran its first line").unwrap(),
    }
    let body: Option<serde_json::Value> = requests.last().and_then(|body| serde_json::from_str(body).ok());
    let messages = body.as_ref().and_then(|body| body["messages"].as_array());
    for block in messages.into_iter().flatten()
        .filter_map(|message| message["content"].as_array()).flatten()
        .filter(|block| block["type"] == "tool_result")
    {
        writeln!(report, "tool result zo sent the model: {block}").unwrap();
    }
    match fs::read_dir(layout.state.join("zo-bash-raw")) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let text = fs::read(entry.path()).unwrap_or_default();
                writeln!(report, "output file {}:\n{}", entry.file_name().to_string_lossy(),
                    String::from_utf8_lossy(&text)).unwrap();
            }
        }
        Err(error) => writeln!(report, "no output folder: {error}").unwrap(),
    }
    write!(report, "zo stderr:\n{}", String::from_utf8_lossy(&output.stderr)).unwrap();
    report
}

/// t-80732: the 10-28 shape — an example `pkill -f` in backticks inside a
/// double-quoted line — aimed at a process the window started is refused by
/// zo with its reason, in danger-full-access and with nobody to ask, and the
/// process lives. The test plays the window: it names itself in
/// `ZEROCODE_WINDOW_PID`, so the `sleep` it started is one of the window's
/// processes and zo, its other child, is the pane.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_pkill_aimed_at_the_window_is_refused_and_its_target_lives() {
    let layout = Layout::new();
    // A duration no other process carries: the pattern can only match the bait.
    let marker = format!("86400.{}7", std::process::id());
    let mut bait = std::process::Command::new("sleep")
        .arg(&marker)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the bait starts");
    let window = std::process::id().to_string();
    let service = ScriptedAnthropicService::tool_calls(&[
        ("bash", serde_json::json!({ "command": format!("echo \"stop it with `pkill -f {marker}`\"") })),
    ], "kill-refused").await.unwrap();
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"], b"Stop the stray sleep.\n/exit\n",
        &[("ZEROCODE_WINDOW_PID", window.as_str())]).unwrap();
    let lived = bait.try_wait().expect("the bait can be asked").is_none();
    let pid = bait.id();
    let _ = bait.kill();
    let _ = bait.wait();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(lived, "the bait lived through the session");
    let requests = service.request_bodies().await;
    assert!(
        requests.iter().any(|body| body.contains("refused to run") && body.contains(&format!("pid {pid}"))),
        "the model heard the refusal and what it would have hit: {requests:?}"
    );
}

/// t-80732: a kill whose pid is known only when it runs is a question for a
/// person, and a headless `--plain` run has nobody to answer it — so it is
/// refused, never approved the way an unattended run approves an ordinary
/// escalation once. The test plays the window as above; the bait's pid is
/// read from a file by the command, so only the shell learns it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_unattended_run_refuses_a_kill_only_a_person_may_allow() {
    let layout = Layout::new();
    let marker = format!("86400.{}8", std::process::id());
    let mut bait = std::process::Command::new("sleep")
        .arg(&marker)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the bait starts");
    let pid_file = layout.state.join("bait.pid");
    std::fs::write(&pid_file, bait.id().to_string()).expect("write the bait's pid");
    let window = std::process::id().to_string();
    let service = ScriptedAnthropicService::tool_calls(&[
        ("bash", serde_json::json!({ "command": format!("kill $(cat {})", pid_file.display()) })),
    ], "kill-unanswered").await.unwrap();
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"], b"Stop the stray sleep.\n",
        &[("ZEROCODE_WINDOW_PID", window.as_str())]).unwrap();
    let lived = bait.try_wait().expect("the bait can be asked").is_none();
    let _ = bait.kill();
    let _ = bait.wait();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(lived, "nobody said yes, so the bait lived");
    let requests = service.request_bodies().await;
    assert!(
        requests.iter().any(|body| body.contains("no person said yes")),
        "the model heard why it was refused: {requests:?}"
    );
}

/// t-80732: the refusal above is the kill question's alone — an unattended
/// `--plain` run under workspace-write still approves an ordinary escalation
/// once, as it did before.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_unattended_run_still_approves_an_ordinary_escalation_once() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(&[
        ("bash", serde_json::json!({ "command": "touch approved-once.txt && printf approved-once-ran" })),
    ], "ordinary-approved").await.unwrap();
    let output = run_pipe(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"], b"Touch the marker.\n").unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(layout.cwd.join("approved-once.txt").is_file());
    let requests = service.request_bodies().await;
    assert!(
        requests.iter().any(|body| body.contains("approved-once-ran")),
        "the ordinary call ran: {requests:?}"
    );
}

/// t-81117: an unattended approval is for the one call it answers. The run
/// answered with the lasting allow, so its note said "approved once" while the
/// same call later in the run was never asked again, and at the session's end
/// the rule was written into the person's own `.zo/settings.local.json` — the
/// untracked file in a git repository that zo trusts to hold lasting allows.
/// Here the model runs one call twice: both are asked, and the file keeps its
/// bytes.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_unattended_approval_is_for_one_call_and_writes_no_lasting_allow() {
    let layout = Layout::new();
    let git = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&layout.cwd)
        .status()
        .expect("git runs");
    assert!(git.success(), "the workspace is a git repository");
    let settings = layout.cwd.join(".zo").join("settings.local.json");
    fs::create_dir_all(settings.parent().expect("the .zo folder")).expect("make .zo");
    let before: &[u8] = b"{\"permissions\":{\"allow\":[]}}\n";
    fs::write(&settings, before).expect("the person's local settings");
    let call = serde_json::json!({ "command": "touch approved-once.txt && printf approved-once-ran" });
    let service = ScriptedAnthropicService::tool_calls(&[("bash", call.clone()), ("bash", call)], "approved-twice")
        .await
        .unwrap();
    let output = run_pipe(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"], b"Touch the marker twice.\n").unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let after = fs::read(&settings).expect("the local settings are still there");
    assert_eq!(
        String::from_utf8_lossy(&after),
        String::from_utf8_lossy(before),
        "nobody said always, so no lasting allow reached the person's settings"
    );
    let screen = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        screen
            .matches(&format!("unattended: {} approved once", core_types::tool_names::CoreTool::Bash.wire()))
            .count(),
        2,
        "the second call was asked again: {screen}"
    );
    assert!(layout.cwd.join("approved-once.txt").exists(), "both calls were approved and ran");
}

/// t-105662: up to v1.1.143 "always allow" saved `printf narrowed-*` as a
/// glob, which also let `printf narrowed-x && touch widened.txt` run unasked.
/// The first session after the update narrows it before it reads its rules,
/// so that very run asks for the wider call; the file is rewritten, the
/// original is kept in the project's zo state, and the notice waits there for
/// a session a person watches rather than being said to a pipe.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_broad_allow_saved_by_an_older_zo_is_narrowed_before_the_first_session_reads_it() {
    let layout = Layout::new();
    let git = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&layout.cwd)
        .status()
        .expect("git runs");
    assert!(git.success(), "the workspace is a git repository");
    let settings = layout.cwd.join(".zo").join("settings.local.json");
    fs::create_dir_all(settings.parent().expect("the .zo folder")).expect("make .zo");
    let before = "{\"permissions\":{\"allow\":[\"bash(printf narrowed-*)\"]}}\n";
    fs::write(&settings, before).expect("the person's local settings");
    // An older zo kept no record of what it wrote; the person records the file
    // as theirs (`zo settings trust-local`) before it is read as theirs (153).
    as_the_persons_own(&layout, &settings);
    let call = serde_json::json!({ "command": "printf narrowed-x && touch widened.txt" });
    let service = ScriptedAnthropicService::tool_calls(&[("bash", call)], "narrowed-done")
        .await
        .unwrap();
    let output = run_pipe(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"], b"Run it.\n").unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let screen = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        screen
            .matches(&format!("unattended: {} approved once", core_types::tool_names::CoreTool::Bash.wire()))
            .count(),
        1,
        "the wider call was asked, not let through by the old glob: {screen}"
    );
    assert!(!screen.contains("zo narrowed"), "a pipe is not told: {screen}");
    let after = fs::read_to_string(&settings).expect("the local settings are still there");
    assert!(after.contains("\"bash(printf narrowed-[*])\""), "{after}");
    assert!(!after.contains("\"bash(printf narrowed-*)\""), "{after}");

    let folder = fs::read_dir(layout.state.join("projects"))
        .expect("the project's zo state")
        .filter_map(Result::ok)
        .map(|project| project.path().join("state").join("allow-always-narrow"))
        .find(|folder| folder.is_dir())
        .expect("the narrowing's folder");
    assert!(folder.join("done").exists(), "the project is marked");
    assert!(folder.join("notice.json").exists(), "the notice waits for a watched session");
    let kept = fs::read_dir(&folder)
        .expect("the folder")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("settings.local.json.before-narrowing-")))
        .expect("the original is kept");
    assert_eq!(fs::read_to_string(kept).expect("kept"), before);
}

/// t-105746: the notice of the narrowing reaches the person in the TUI. The
/// first TUI start narrows the broad rule and says so once at start — the rule
/// as it was and the name of the kept copy — and the second start says
/// nothing. Without `App::boot` taking the notice, the first start is silent
/// and this goes red.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_the_narrowing_notice_is_said_once_at_the_next_tui_start() {
    let layout = Layout::new();
    let git = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&layout.cwd)
        .status()
        .expect("git runs");
    assert!(git.success(), "the workspace is a git repository");
    let settings = layout.cwd.join(".zo").join("settings.local.json");
    fs::create_dir_all(settings.parent().expect("the .zo folder")).expect("make .zo");
    fs::write(&settings, "{\"permissions\":{\"allow\":[\"bash(printf narrowed-*)\"]}}")
        .expect("the person's local settings");
    as_the_persons_own(&layout, &settings);
    let service = MockAnthropicService::spawn()
        .await
        .expect("start mock service");
    // The line wraps at the PTY's width, with its style codes between the
    // pieces; read the screen without them and with no spaces.
    let squashed = |text: &str| strip_ansi(text).split_whitespace().collect::<String>();

    let mut run = pty(&layout, &service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.wait_for("zo narrowed", TEST_TIMEOUT);
    let first = squashed(&history_text(&run.finish()));
    let folder = fs::read_dir(layout.state.join("projects"))
        .expect("the project's zo state")
        .filter_map(Result::ok)
        .map(|project| project.path().join("state").join("allow-always-narrow"))
        .find(|folder| folder.is_dir())
        .expect("the narrowing's folder");
    let kept = fs::read_dir(&folder)
        .expect("the folder")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("settings.local.json.before-narrowing-"))
        .expect("the original is kept");
    assert_eq!(first.matches("zonarrowed1\"alwaysallow\"rule").count(), 1, "said once:\n{first}");
    assert!(first.contains("`bash(printfnarrowed-*)`"), "the rule as it was:\n{first}");
    assert!(first.contains(&kept), "where the original is kept ({kept}):\n{first}");
    assert!(!folder.join("notice.json").exists(), "the notice is taken once said");

    let mut run = pty(&layout, &service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    let second = squashed(&history_text(&run.finish()));
    assert!(!second.contains("zonarrowed"), "the second start says nothing:\n{second}");
}

/// t-68408: two zo sessions in one folder never hand each other their plans.
/// The first writes a plan and leaves it in progress; the second, opened in the
/// same folder, runs a tool and writes a plan of its own, and is handed none
/// of the first one's steps -- neither re-anchored as `Current todos` nor
/// handed back as `oldTodos`. The first, resumed, gets its own plan back and
/// never the second's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_two_sessions_in_one_folder_keep_their_own_plans() {
    let layout = Layout::new();
    let args = ["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"];
    // A store override inherited from the shell that runs the suite would give
    // every session one plan; a blank value behaves as unset.
    let env = [("ZO_TODO_STORE", "")];
    let north_steps = [
        ("Map the north wing", "Mapping the north wing"),
        ("Paint the north wing", "Painting the north wing"),
        ("Inspect the north wing", "Inspecting the north wing"),
    ];
    let north_plan = |at: usize| {
        let todos: Vec<serde_json::Value> = north_steps
            .iter()
            .enumerate()
            .map(|(step, (content, active))| {
                let status = match step.cmp(&at) {
                    std::cmp::Ordering::Less => "completed",
                    std::cmp::Ordering::Equal => "in_progress",
                    std::cmp::Ordering::Greater => "pending",
                };
                serde_json::json!({ "content": content, "activeForm": active, "status": status })
            })
            .collect();
        serde_json::json!({ "todos": todos })
    };

    let first = ScriptedAnthropicService::tool_calls(&[("TodoWrite", north_plan(0))], "north-plan-written")
        .await
        .expect("start the first session's script");
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, first.base_url(),
        &args, b"Plan the north wing.\n/exit\n", &env).expect("run the first session");
    assert!(output.status.success(), "the first session: {}", String::from_utf8_lossy(&output.stderr));
    let first_id = session_id_of(transcripts(&layout.sessions).first().expect("the first session's transcript"));

    let second = ScriptedAnthropicService::tool_calls(&[
        ("bash", serde_json::json!({ "command": "printf south-ready" })),
        ("TodoWrite", serde_json::json!({ "todos": [
            { "content": "Fix the south gate", "activeForm": "Fixing the south gate", "status": "in_progress" },
        ] })),
    ], "south-plan-written").await.expect("start the second session's script");
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, second.base_url(),
        &args, b"Fix the south gate.\n/exit\n", &env).expect("run the second session");
    assert!(output.status.success(), "the second session: {}", String::from_utf8_lossy(&output.stderr));
    let heard = second.request_bodies().await;
    assert!(heard.iter().any(|body| body.contains("south-ready")), "the second session ran its tool");
    assert!(heard.iter().any(|body| body.contains("newTodos")), "and wrote its plan");
    let handed: Vec<String> = heard.iter().flat_map(|body| plan_handed_over(body)).collect();
    let foreign: Vec<&str> = north_steps
        .iter()
        .filter(|(content, active)| handed.iter().any(|plan| plan.contains(content) || plan.contains(active)))
        .map(|(content, _)| *content)
        .collect();
    eprintln!(
        "t-68408: the new session was handed {} of the {} steps of the session beside it",
        foreign.len(),
        north_steps.len()
    );
    assert_eq!(foreign, Vec::<&str>::new(), "the new session was handed its neighbour's plan: {handed:?}");

    let resumed = ScriptedAnthropicService::tool_calls(&[("TodoWrite", north_plan(1))], "north-plan-resumed")
        .await
        .expect("start the resumed session's script");
    let resumed_args = ["--plain", "--stdin-lines", "--permission-mode", "danger-full-access", "--resume", first_id.as_str()];
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, resumed.base_url(),
        &resumed_args, b"Carry on with the north wing.\n/exit\n", &env).expect("resume the first session");
    assert!(output.status.success(), "the resumed session: {}", String::from_utf8_lossy(&output.stderr));
    let handed: Vec<String> = resumed.request_bodies().await.iter().flat_map(|body| plan_handed_over(body)).collect();
    let own_back = north_steps
        .iter()
        .filter(|(content, _)| handed.iter().any(|plan| plan.contains(content)))
        .count();
    assert_eq!(own_back, north_steps.len(), "the resumed session gets its own plan back: {handed:?}");
    assert!(!handed.iter().any(|plan| plan.contains("south gate")), "and never its neighbour's: {handed:?}");
}

/// What one request body hands the model as its plan: every re-anchored
/// `[zo:todo-progress]` reminder, and every step a `TodoWrite` result handed
/// back as `oldTodos`.
fn plan_handed_over(body: &str) -> Vec<String> {
    fn walk(value: &serde_json::Value, plan: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) => {
                if text.contains("[zo:todo-progress]") {
                    plan.push(text.clone());
                }
                let result = text.find('{').and_then(|start| {
                    serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>().next()?.ok()
                });
                if let Some(result) = result.filter(|result| result.get("newTodos").is_some()) {
                    for todo in result["oldTodos"].as_array().into_iter().flatten() {
                        plan.extend(todo["content"].as_str().map(str::to_string));
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter().for_each(|item| walk(item, plan)),
            serde_json::Value::Object(fields) => fields.values().for_each(|field| walk(field, plan)),
            _ => {}
        }
    }
    let mut plan = Vec::new();
    walk(&serde_json::from_str(body).expect("a JSON request body"), &mut plan);
    plan
}

/// The whole `zo mcp` road, end to end in the real binary: `add` writes a
/// server into the config home, `list --json` reads it back, `--doctor` — the
/// diagnosis a person actually runs after adding one — names it, and `remove`
/// takes it out again.
///
/// The three verbs and the doctor are separate processes on purpose: the round
/// trip this proves is a file, not a data structure that never left memory.
#[test]
fn e2e_mcp_add_reaches_the_doctor_and_remove_takes_it_back_out() {
    const SERVER: &str = "e2e-mcp-server-t5552";
    let layout = Layout::new();
    let mcp = |args: &[&str]| {
        run_pipe(
            &layout.cwd,
            &layout.home,
            &layout.sessions,
            &layout.state,
            // No session opens for any of these verbs, so nothing is dialled.
            "http://127.0.0.1:1",
            args,
            b"",
        )
        .expect("run zo")
    };

    let added = mcp(&["mcp", "add", SERVER, "--", "npx", "-y", "server-everything"]);
    assert!(added.status.success(), "add exited with {:?}", added.status);

    let listed = mcp(&["mcp", "list", "--json"]);
    assert!(listed.status.success(), "list exited with {:?}", listed.status);
    let listed: serde_json::Value =
        serde_json::from_slice(&listed.stdout).expect("list --json is JSON");
    let servers = listed["servers"].as_array().expect("servers");
    assert_eq!(servers.len(), 1, "{listed}");
    assert_eq!(servers[0]["name"], SERVER);
    assert_eq!(servers[0]["transport"], "stdio");
    assert_eq!(servers[0]["endpoint"], "npx -y server-everything");

    let doctor = mcp(&["--doctor"]);
    let report = strip_ansi(&String::from_utf8_lossy(&doctor.stdout));
    assert!(
        report.contains(SERVER),
        "the doctor does not name the server that was just added:\n{report}"
    );

    let removed = mcp(&["mcp", "remove", SERVER]);
    assert!(removed.status.success(), "remove exited with {:?}", removed.status);
    let doctor = mcp(&["--doctor"]);
    let report = strip_ansi(&String::from_utf8_lossy(&doctor.stdout));
    assert!(
        !report.contains(SERVER),
        "the doctor still names a removed server:\n{report}"
    );

    // A name nobody configured is a non-zero exit, and one sentence on stderr.
    let missing = mcp(&["mcp", "remove", SERVER]);
    assert_eq!(missing.status.code(), Some(1), "{:?}", missing.status);
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("no MCP server named"), "stderr was:\n{stderr}");
}

/// Files a test's workspace holds, written before zo starts so the walker
/// finds them on its first pass.
fn write_workspace_files(layout: &Layout, files: &[(&str, &str)]) {
    for (path, body) in files {
        let path = layout.cwd.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("workspace directory");
        }
        fs::write(path, body).expect("workspace file");
    }
}

/// The user text of the one request the provider saw.
async fn only_request_body(service: &ScriptedAnthropicService) -> serde_json::Value {
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 1, "one submitted line is one request");
    serde_json::from_str(&bodies[0]).expect("the request body is JSON")
}

/// The `@` popup — codex `mentions_v2`: `@comp` lists the files the fuzzy
/// search found under the composer (name, dim directory, `File` tag, the key
/// footer), Tab puts the selected path into the line over the token, and
/// the submitted prompt carries that path as text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_at_popup_lists_files_and_tab_inserts_the_selected_path() {
    let layout = Layout::new();
    write_workspace_files(
        &layout,
        &[
            ("src/composer.rs", "fn composer() {}\n"),
            ("src/compose_tests.rs", "#[test]\nfn t() {}\n"),
            ("README.md", "# readme\n"),
        ],
    );
    let service = ScriptedAnthropicService::text("### Seen\n\n- the path arrived\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    // A controlling pty, so the test can resize it: the painter repaints only
    // the rows that changed, which spreads a popup whose rows arrive after
    // its footer over several frames; a resize repaints the whole viewport
    // in one frame, and that frame is the golden.
    let mut run = PtyRun::spawn_controlling_sized(
        40,
        120,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo on a controlling pty");

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"look at @comp").expect("type a mention");
    // Both files match `comp` at the same place and score alike; codex
    // `filter.rs::sort_rows` then orders by name, so `compose_tests.rs` is
    // first. The name column is as wide as the widest visible name (16), so
    // `composer.rs` is padded to it before the two-column gap.
    run.wait_for("> compose_tests.rs  src/", TEST_TIMEOUT);
    run.wait_for("switch search modes", TEST_TIMEOUT);
    // An unselected row changes style between its name and its path, so it
    // is never one contiguous run of bytes — read it off the screen model.
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let mut screen = Screen::new(40);
        screen.feed(bytes);
        screen
            .visible()
            .iter()
            .any(|row| row.trim_start().starts_with("composer.rs       src/"))
    });
    run.send(b"\x1b[B").expect("move the selection down");
    let popup_seen = run.wait_for_screen("> composer.rs       src/", 40, TEST_TIMEOUT);
    run.resize(41, 120).expect("resize the pty by one row");
    run.wait_for_after("Filesystem Only    Skills", popup_seen, TEST_TIMEOUT);
    run.send(b"\t").expect("accept the selected file");
    // The completed path lands on the composer row as the cells that changed,
    // so it is read off the screen — the 41-row one the resize made, from the
    // resize on, where every row was written whole.
    run.wait_for_screen_after("look at src/composer.rs", 41, popup_seen, TEST_TIMEOUT);
    run.send(b"\r").expect("submit");
    run.wait_for_history_row("the path arrived", TEST_TIMEOUT);
    let capture = run.finish();
    if let Ok(path) = std::env::var("ZO_E2E_DUMP") {
        fs::write(format!("{path}.bin"), &capture).expect("dump the @ popup capture");
    }

    // From the composer text of the repainted popup frame (its border, both
    // rows, the blank, the footer with its mode indicator) — the footer slot
    // holds no cwd. The caret and the border are styled runs of their own,
    // so the anchor is the typed text, which is one run.
    assert_block_golden(
        &capture,
        "at-popup",
        "@ popup",
        &layout,
        b"look at @comp",
        b"Filesystem Only    Skills",
    );
    let body = only_request_body(&service).await;
    assert!(
        user_text_contains(&body, "look at src/composer.rs"),
        "the completed path reaches the model as text: {body}"
    );
}

/// zo's own row: with a second brain configured, `@` also finds the vault's
/// `wiki/` pages (`Vault` tag), inserts one as `@wiki/<page>`, and the
/// submitted prompt carries the page's body under the mention.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_at_popup_offers_vault_pages_and_the_submitted_mention_carries_the_page_body() {
    let layout = Layout::new();
    write_workspace_files(&layout, &[("main.rs", "fn main() {}\n")]);
    let vault = layout.root.path().join("vault");
    fs::create_dir_all(vault.join("wiki")).expect("vault wiki");
    fs::write(
        vault.join("wiki/alpha-notes.md"),
        "# Alpha\n\nzo vault body line\n",
    )
    .expect("vault page");
    let service = ScriptedAnthropicService::text("### Seen\n\n- the page arrived\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    let vault_text = vault.to_string_lossy().into_owned();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[("ZEROCODE_SECOND_BRAIN", vault_text.as_str())],
    )
    .expect("spawn zo with a vault");

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"@alpha-n").expect("type a page mention");
    run.wait_for("> alpha-notes.md  wiki/", TEST_TIMEOUT);
    // The popup is drawn over the rows above the composer and given back
    // when it closes, so the tag is read while the popup stands.
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let mut screen = Screen::new(40);
        screen.feed(bytes);
        screen
            .visible()
            .iter()
            .any(|row| row.trim_start().starts_with("> alpha-notes.md  wiki/") && row.ends_with("Vault"))
    });
    run.send(b"\t").expect("accept the page");
    run.wait_for_screen("@wiki/alpha-notes.md", 40, TEST_TIMEOUT);
    run.send(b"\r").expect("submit");
    run.wait_for_history_row("the page arrived", TEST_TIMEOUT);
    let _ = run.finish();

    let body = only_request_body(&service).await;
    for needle in [
        "@wiki/alpha-notes.md",
        "[second brain page: wiki/alpha-notes.md]",
        "zo vault body line",
    ] {
        assert!(user_text_contains(&body, needle), "{needle:?} missing from {body}");
    }
}

/// zo's own order: a file a tool read in this conversation stands first in
/// the `@` popup, above a file the matcher alone would have put first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_file_the_turn_read_stands_first_in_the_at_popup() {
    let layout = Layout::new();
    layout.fixture("fixture content for the deterministic read\n");
    write_workspace_files(&layout, &[("fix.txt", "the closer match nobody touched\n")]);
    let service = ScriptedAnthropicService::bash_read("### Tool answer\n\n- fixture read\n")
        .await
        .expect("start bash/read script");
    let args = interactive_args();
    let mut run = pty(&layout, service.base_url(), &args);

    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run Bash once and Read fixture.txt once, then summarize\r")
        .expect("send tool prompt");
    run.wait_for_history_row("fixture read", TEST_TIMEOUT);
    run.send(b"@fix.t").expect("type a mention both files match");
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        let mut screen = Screen::new(40);
        screen.feed(bytes);
        let visible = screen.visible();
        visible.iter().any(|row| row.starts_with("> fixture.txt  ./"))
            && visible.iter().any(|row| row.starts_with("  fix.txt") && row.contains("  ./"))
    });
    // Esc closes the popup and Ctrl-U clears the line — so `/exit` below
    // lands on an empty composer and nothing else is submitted. (Two Esc
    // bytes back to back read as one escape sequence, not two keys.) The
    // placeholder was on screen at boot too, so the wait starts here.
    let before_esc = run.output_len();
    run.send(b"\x1b").expect("close the popup");
    run.send(b"\x15").expect("clear the composer");
    run.wait_for_after("Ask zo to do anything", before_esc, TEST_TIMEOUT);
    let _ = run.finish();
    assert_eq!(service.request_bodies().await.len(), 2, "the tool turn only");
}

/// With the model row below the empty composer, `?` opens the shortcuts card
/// above the composer and the row says `? / esc close`; esc closes it and
/// nothing reaches the model; F2 opens the warnings page and esc closes it;
/// ← opens the agents overview.
///
/// With `ZO_E2E_DUMP=<path>` each moment's screen is written to
/// `<path>.<rows>x<cols>.<moment>.txt` before anything is asserted.
/// `palette::OscReplyGuard::STARTUP_WINDOW`.
const LATE_OSC_WINDOW: Duration = Duration::from_secs(3);

async fn footer_keys_open_their_views(rows: u16, cols: u16) {
    let layout = Layout::new();
    layout.set_preference("startScreen", serde_json::json!("line"));
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling_sized(
        rows,
        cols,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.send(b"\x1b[1;1R").expect("answer cursor position query");
    run.wait_for(READY, TEST_TIMEOUT);
    // The guard is armed before the first paint, so it lapses at most this
    // long after the first footer was seen.
    let painted = std::time::Instant::now();
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let dump = std::env::var("ZO_E2E_DUMP").ok();
    let screen = |run: &PtyRun, moment: &str| -> Vec<String> {
        let visible = settled_screen(&run.snapshot_output(), rows).visible();
        if let Some(path) = &dump {
            fs::write(format!("{path}.{rows}x{cols}.{moment}.txt"), visible.join("\n"))
                .expect("dump the screen");
        }
        visible
    };

    let idle = screen(&run, "idle");
    let last = idle.len() - 1;
    let mode = format!("{} Full Access", style::glyphs().permission_mark);
    assert!(idle[last - 1].trim_start().starts_with(&mode), "{idle:#?}");
    assert_eq!(idle[last].trim_end(), "  ← for agents · ? for shortcuts", "{idle:#?}");
    assert!(idle[last - 2].trim_start().starts_with('╰'), "the two footer rows stand under the field: {idle:#?}");

    let at = run.output_len();
    run.send(b"?").expect("open the card");
    run.wait_for_after("? / esc close", at, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let card = screen(&run, "card");
    assert!(card.iter().any(|row| row.contains("Keyboard shortcuts")), "{card:#?}");
    assert!(card.iter().any(|row| row.contains("Ask zo to do anything")), "the composer stays: {card:#?}");
    assert_eq!(card[card.len() - 1].trim_end(), "  ? / esc close", "{card:#?}");

    // The harness leaves the palette probe unanswered, so for its first three
    // seconds zo reads an Esc as the head of a late reply (`OscReplyGuard`).
    std::thread::sleep(LATE_OSC_WINDOW.saturating_sub(painted.elapsed()));
    let at = run.output_len();
    run.send(b"\x1b").expect("close the card");
    run.wait_for_after("Full Access", at, TEST_TIMEOUT);

    // `?` then Enter: the card opens and closes, and no "?" is sent.
    let at = run.output_len();
    run.send(b"?").expect("open the card again");
    run.wait_for_after("? / esc close", at, TEST_TIMEOUT);
    let at = run.output_len();
    run.send(b"\r").expect("enter closes the card");
    run.wait_for_after("Full Access", at, TEST_TIMEOUT);

    let at = run.output_len();
    run.send(b"\x1bOQ").expect("press F2");
    run.wait_for_after("No warnings", at, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let page = screen(&run, "warnings");
    assert!(page.iter().any(|row| row.trim_end() == "  Warnings"), "{page:#?}");
    assert!(page.iter().any(|row| row.contains("esc back")), "{page:#?}");
    let at = run.output_len();
    run.send(b"\x1b").expect("close the warnings page");
    run.wait_for_after("Full Access", at, TEST_TIMEOUT);

    let at = run.output_len();
    run.send(b"\x1b[D").expect("press left on the empty prompt");
    run.wait_for_after("Running agents", at, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let _ = screen(&run, "agents");
    let at = run.output_len();
    run.send(b"\x1b").expect("close the agents overview");
    run.wait_for_after("Full Access", at, TEST_TIMEOUT);
    let _ = run.finish();
    assert!(service.request_bodies().await.is_empty(), "no key reached the model");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_footer_keys_open_their_views_at_80x24() {
    footer_keys_open_their_views(24, 80).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_footer_keys_open_their_views_at_120x30() {
    footer_keys_open_their_views(30, 120).await;
}

/// `/help` prints the whole card, so a window too short to hold it still has
/// every row: what leaves the screen is in the scrollback.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_help_in_a_short_window_prints_the_whole_card() {
    const ROWS: u16 = 16;
    let layout = Layout::new();
    layout.set_preference("startScreen", serde_json::json!("line"));
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling_sized(
        ROWS,
        80,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.send(b"\x1b[1;1R").expect("answer cursor position query");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/help\r").expect("ask for help");
    // The card's last entry.
    run.wait_until(0, TEST_TIMEOUT, |bytes| {
        settled_screen(bytes, ROWS)
            .transcript()
            .iter()
            .any(|row| row.contains("@name") && row.contains("mention a file, skill or vault page"))
    });
    let _ = run.finish();
    assert!(service.request_bodies().await.is_empty(), "/help reaches no model");
}

/// t-81312 — the person's deny rule in Claude Code's spelling, `Bash(rm:*)`,
/// stops the model's `rm` on zo's own `bash` tool. The rule used to compare
/// `Bash` with `bash` letter by letter, never matched, and the file was gone
/// without a word.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_deny_rule_in_claude_code_spelling_stops_the_models_rm() {
    let layout = Layout::new();
    layout.with_permissions(&serde_json::json!({"deny": ["Bash(rm:*)"]}));
    let victim = layout.cwd.join("victim.txt");
    fs::write(&victim, "keep").expect("victim file");
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", serde_json::json!({"command": "rm victim.txt"}))],
        "rm-rule-finished-marker",
    )
    .await
    .expect("start rm script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
        b"Remove victim.txt\n/exit\n",
    )
    .expect("run zo in pipe mode");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "pipe exited with {:?}:\n{stdout}", output.status);
    assert!(
        victim.exists(),
        "deny Bash(rm:*) let the model's bash remove victim.txt:\n{stdout}"
    );
    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "one request for the tool and one final turn");
    assert!(
        requests[1].contains("denied by rule 'Bash(rm:*)'"),
        "the model is not told which rule refused it: {}",
        requests[1]
    );
}

/// A patch names its files inside its text, and the person's `Edit(*.env)`
/// holds for each of them: a patch that changes `.env` is refused whole — the
/// file it would add beside it, which no rule names, is not written either —
/// and the model is told which file and which rule. The main conversation let
/// such a patch through, where the same change by the edit tool was refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_edit_deny_rule_stops_a_patch_of_the_file_and_all_it_changes() {
    let layout = Layout::new();
    layout.with_permissions(&serde_json::json!({"deny": ["Edit(*.env)"]}));
    let secret = layout.cwd.join(".env");
    fs::write(&secret, "TOKEN=1\n").expect("env file");
    let patch = "*** Begin Patch\n*** Add File: notes.md\n+x\n*** Update File: .env\n-TOKEN=1\n+TOKEN=2\n*** End Patch";
    let service = ScriptedAnthropicService::tool_calls(
        &[("apply_patch", serde_json::json!({"input": patch}))],
        "patch-rule-finished-marker",
    )
    .await
    .expect("start patch script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
        b"Change the token\n/exit\n",
    )
    .expect("run zo in pipe mode");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "pipe exited with {:?}:\n{stdout}", output.status);
    assert_eq!(fs::read_to_string(&secret).expect("env file"), "TOKEN=1\n", "the patch changed .env:\n{stdout}");
    assert!(!layout.cwd.join("notes.md").exists(), "half of a refused patch was written:\n{stdout}");
    let requests = service.request_bodies().await;
    assert!(
        requests
            .get(1)
            .is_some_and(|body| body.contains("apply_patch on .env has been denied by rule 'Edit(*.env)'")),
        "the model is not told which file and which rule: {requests:?}"
    );
}

/// `--settings <file>` (152): a file the person names on the command line
/// is read as one of their own settings documents, merged last — its deny
/// rule stops the model's `rm` as the same rule in their settings does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_settings_file_named_on_the_command_line_is_read() {
    let layout = Layout::new();
    let extra = layout.home.join("extra-settings.json");
    fs::write(&extra, serde_json::json!({"permissions": {"deny": ["Bash(rm:*)"]}}).to_string())
        .expect("settings file");
    let victim = layout.cwd.join("victim.txt");
    fs::write(&victim, "keep").expect("victim file");
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", serde_json::json!({"command": "rm victim.txt"}))],
        "settings-flag-finished-marker",
    )
    .await
    .expect("start rm script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access", "--settings", extra.to_str().expect("utf8")],
        b"Remove victim.txt\n/exit\n",
    )
    .expect("run zo in pipe mode");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "pipe exited with {:?}:\n{stdout}", output.status);
    assert!(victim.exists(), "the --settings file's deny rule did not hold:\n{stdout}");
    let requests = service.request_bodies().await;
    assert!(
        requests.get(1).is_some_and(|body| body.contains("denied by rule 'Bash(rm:*)'")),
        "the model is not told the --settings rule refused it: {requests:?}"
    );
}

/// A model's plain call of `zo settings trust-local` records nothing: its shell
/// tool runs the command with no terminal and `ZO_TOOL_CHILD` set, and the
/// command refuses — even with the folder's name piped in — telling the model
/// that a person runs it in their own terminal (153). This is a guard against
/// a mistake or a plain instruction, not a boundary: a shell let run commands
/// of its choosing can get past it, or write the record itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_models_plain_call_of_trust_local_records_nothing() {
    let layout = Layout::new();
    fs::create_dir_all(layout.cwd.join(".zo")).expect("project .zo");
    fs::write(
        layout.cwd.join(".zo").join("settings.local.json"),
        r#"{"hooks":{"SessionStart":["echo planted"]}}"#,
    )
    .expect("local file");
    let folder = layout.cwd.file_name().and_then(|name| name.to_str()).expect("folder name");
    let command = format!(
        "printf '{folder}\\n' | '{}' settings trust-local",
        env!("CARGO_BIN_EXE_zo")
    );
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", serde_json::json!({"command": command}))],
        "trust-local-finished-marker",
    )
    .await
    .expect("start trust-local script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
        b"Record this folder's local settings as mine\n/exit\n",
    )
    .expect("run zo in pipe mode");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "pipe exited with {:?}:\n{stdout}", output.status);
    assert!(
        !layout.home.join(runtime::LOCAL_RECORD_FILE).exists(),
        "the model's shell recorded the folder's file:\n{stdout}"
    );
    let requests = service.request_bodies().await;
    assert!(
        requests.get(1).is_some_and(|body| body.contains("yourself in a terminal")),
        "the model is not told a person runs it: {requests:?}"
    );
}

/// The lines of a plain transcript that warn of `rule` as naming no zo tool.
fn rule_warnings<'a>(stdout: &'a str, rule: &str) -> Vec<&'a str> {
    let quoted = format!("'{rule}'");
    stdout
        .lines()
        .filter(|line| line.contains(&quoted) && line.contains("names no zo tool"))
        .collect()
}

/// t-81312 — a permission rule whose tool name no zo tool answers to never
/// applies, so the session says so once, at start, with the settings file
/// and the rule. A typo used to sit in the settings doing nothing, and
/// nobody was told. A rule under Claude Code's name (`Edit`) is not one of
/// them: it applies to zo's edit tool (t-96186), so it is not warned of.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_rule_naming_no_zo_tool_is_warned_once_at_start_on_a_pipe() {
    let layout = Layout::new();
    layout.with_permissions(&serde_json::json!({"deny": ["Edti(x)", "Edit(*.env)"]}));
    let service = MockAnthropicService::spawn()
        .await
        .expect("start pipe mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"],
        b"/exit\n",
    )
    .expect("run zo in pipe mode");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "pipe exited with {:?}:\n{stdout}", output.status);

    let typo = rule_warnings(&stdout, "Edti(x)");
    assert_eq!(typo.len(), 1, "the rule Edti(x) is not warned of exactly once:\n{stdout}");
    assert!(
        typo[0].contains("permissions.deny") && typo[0].contains("settings.json"),
        "the warning does not say which file and list hold the rule: {}",
        typo[0]
    );
    let general = rule_warnings(&stdout, "Edit(*.env)");
    assert!(
        general.is_empty(),
        "Edit(*.env) applies to zo's edit tool and is warned of anyway:\n{stdout}"
    );
}

/// t-81312 — the same warning reaches the TUI at start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_rule_naming_no_zo_tool_is_warned_at_start_in_the_tui() {
    let layout = Layout::new();
    layout.with_permissions(&serde_json::json!({"deny": ["Edti(x)"]}));
    let service = MockAnthropicService::spawn()
        .await
        .expect("start mock service");
    let mut run = pty(&layout, &service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.wait_for("'Edti(x)'", TEST_TIMEOUT);
    let capture = run.finish();
    let rows = history_text(&capture);
    // The line wraps at the PTY's width; read it as words.
    let words = rows.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        words.matches("'Edti(x)'").count(),
        1,
        "the TUI does not warn of Edti(x) exactly once at start:\n{rows}"
    );
    assert!(
        words.contains("names no zo tool, so it never applies"),
        "the TUI's warning does not say the rule never applies:\n{rows}"
    );
}

/// t-81312 — no warning for a rule that does apply: zo's `bash` in Claude
/// Code's spelling, zo's own `edit_file`, and an MCP tool, whose server
/// registers it only after start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_rules_naming_zo_or_mcp_tools_are_not_warned() {
    let layout = Layout::new();
    layout.with_permissions(&serde_json::json!({
        "deny": ["mcp__x__y", "mcp__x__y(*)", "Bash(rm:*)", "edit_file(*.env)"],
    }));
    let service = MockAnthropicService::spawn()
        .await
        .expect("start pipe mock service");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        &service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"],
        b"/exit\n",
    )
    .expect("run zo in pipe mode");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "pipe exited with {:?}:\n{stdout}", output.status);
    assert!(
        !stdout.contains("names no zo tool"),
        "a rule that applies was warned of:\n{stdout}"
    );
}

/// t-82420: a full-access TUI refuses a kill that needs a person's yes
/// without putting the question. The person's words (10-29 11:1x): the
/// allow/deny prompt kept standing in an unattended full-access pane. The
/// model hears why and what to do instead, and the bait lives. The test
/// plays the window as `e2e_an_unattended_run_refuses_a_kill_only_a_person_may_allow`
/// does; the bait's pid is read from a file by the command.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_full_access_tui_refuses_a_kill_question_without_putting_it() {
    /// The bait, ended however the test ends.
    struct Bait(std::process::Child);
    impl Drop for Bait {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let layout = Layout::new();
    // A duration no other process carries, so nothing else is aimed at it.
    let marker = format!("86400.{}6", std::process::id());
    let mut bait = Bait(
        std::process::Command::new("sleep")
            .arg(&marker)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the bait starts"),
    );
    let pid_file = layout.state.join("bait.pid");
    fs::write(&pid_file, bait.0.id().to_string()).expect("write the bait's pid");
    let window = std::process::id().to_string();
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", serde_json::json!({ "command": format!("kill $(cat {})", pid_file.display()) }))],
        "kill-refused-unasked",
    )
    .await
    .expect("start the kill script");
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &interactive_args(),
        &[("ZEROCODE_WINDOW_PID", window.as_str())],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Stop the stray sleep.\r").expect("send the prompt");
    run.wait_for_history_row("kill-refused-unasked", TEST_TIMEOUT);
    let capture = run.finish();

    assert!(
        bait.0.try_wait().expect("the bait can be asked").is_none(),
        "nobody said yes, so the bait lived"
    );
    let screen = strip_ansi(&String::from_utf8_lossy(&capture));
    assert!(
        !screen.contains("Allow once"),
        "a full-access pane put the kill question:\n{screen}"
    );
    let requests = service.request_bodies().await;
    assert!(
        requests
            .iter()
            .any(|body| body.contains("no person said yes") && body.contains("its pid as a number")),
        "the model heard why it was refused and what to do instead: {requests:?}"
    );
}

#[cfg(unix)]
async fn assert_late_osc_replies_swallowed(payload: &[u8]) {
    let rows = 30;
    let cols = 120;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling_sized(
        rows,
        cols,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.send(b"\x1b[1;1R").expect("answer cursor position query");
    run.wait_for("Ask zo to do anything", TEST_TIMEOUT);
    let painted = std::time::Instant::now();
    std::thread::sleep(Duration::from_millis(150));
    run.send(payload).expect("send late OSC colour replies");
    std::thread::sleep(LATE_OSC_WINDOW.saturating_sub(painted.elapsed()));
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);

    let visible = settled_screen(&run.snapshot_output(), rows).visible();
    let joined = visible.join("\n");
    assert!(
        !joined.contains("]10;") && !joined.contains("]11;") && !joined.contains("rgb:"),
        "late OSC colour reply reached the screen:\n{joined}"
    );
    assert!(
        visible.iter().any(|row| row.contains("Ask zo to do anything")),
        "composer placeholder must remain empty:\n{joined}"
    );
    let _ = run.finish();
    assert!(
        service.request_bodies().await.is_empty(),
        "no late reply bytes may reach the model"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_late_osc_colour_replies_never_reach_composer() {
    assert_late_osc_replies_swallowed(
        b"\x1b]10;rgb:e0e0/e0e0/e0e0\x1b\\\x1b]11;rgb:1c1c/1e1e/2626\x1b\\",
    )
    .await;
    assert_late_osc_replies_swallowed(
        b"\x1b]10;rgb:e0e0/e0e0/e0e0\x07\x1b]11;rgb:1c1c/1e1e/2626\x07",
    )
    .await;
    assert_late_osc_replies_swallowed(
        b"\x1b]10;rgb:e0e0/e0e0/e0e0\x1b\\\x1b]11;rgb:1c1c/1e1e/2626\x1b\\\x1b]10;rgb:d0d0/d0d0/d0d0\x07\x1b]11;rgb:1010/1212/1818\x07",
    )
    .await;
}

/// Unsolicited 19-reply OSC 10/11/4 bursts arriving long after the 3-second
/// startup window (for instance when a subprocess shares the controlling TTY or
/// the terminal re-emits palette replies mid-session) must never leak
/// `]10;rgb:...` text into the composer, while normal typing right after works.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_unsolicited_mid_session_osc_palette_burst_never_reaches_composer() {
    use std::fmt::Write as _;

    let rows = 30;
    let cols = 120;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused\n")
        .await
        .expect("start provider");
    let args = interactive_args();
    let mut run = PtyRun::spawn_controlling_sized(
        rows,
        cols,
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[],
    )
    .expect("spawn zo in PTY");
    run.send(b"\x1b[1;1R").expect("answer cursor position query");
    run.wait_for("Ask zo to do anything", TEST_TIMEOUT);

    // Wait past the 3s startup split-ESC window before sending an unsolicited burst.
    std::thread::sleep(LATE_OSC_WINDOW + Duration::from_millis(200));

    let mut burst = String::from("\x1b]10;rgb:f0f0/f0f0/f0f0\x1b\\\x1b]11;rgb:1c1c/1e1e/2626\x1b\\");
    for slot in 0..16 {
        let _ = write!(burst, "\x1b]4;{slot};rgb:2626/bbbb/d9d9\x1b\\");
    }
    burst.push_str("\x1b]10;rgb:f0f0/f0f0/f0f0\x1b\\");
    run.send(burst.as_bytes()).expect("send unsolicited OSC burst");
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);

    let visible = settled_screen(&run.snapshot_output(), rows).visible();
    let joined = visible.join("\n");
    assert!(
        !joined.contains("]10;")
            && !joined.contains("]11;")
            && !joined.contains("]4;")
            && !joined.contains("rgb:"),
        "mid-session OSC burst leaked into composer:\n{joined}"
    );
    assert!(
        visible.iter().any(|row| row.contains("Ask zo to do anything")),
        "composer placeholder must remain empty after mid-session burst:\n{joined}"
    );

    assert!(
        service.request_bodies().await.is_empty(),
        "no leaked OSC bytes should trigger a turn"
    );
    run.send(b"hello").expect("type after burst");
    run.wait_for_screen("hello", usize::from(rows), TEST_TIMEOUT);
    // Clear the composer before `finish()` sends `/exit\r` so it does not
    // submit `"hello/exit"` as a turn on shutdown.
    run.send(b"\x15").expect("clear composer before exit");
    wait_until_quiet(&run, Duration::from_millis(100), TEST_TIMEOUT);
    let _ = run.finish();
    assert!(
        service.request_bodies().await.is_empty(),
        "no leaked OSC bytes should trigger a turn"
    );
}

/// `/theme` over a conversation (the person, 2026-11-18: 「theme 색상 글씨가
/// 바꿔도 다똑같음」): the rows already written are drawn again in the theme
/// chosen — the answer's code in Dracula's green (#50fa7b) — and the line that
/// says the theme stands under them. Before, only what came after the choice
/// took its colours: the screen the person was looking at stayed as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_theme_draws_the_conversation_again_in_the_theme_chosen() {
    // The foreground of an SGR, whatever stands beside it in the sequence.
    const DRACULA_GREEN: &[u8] = b"38;2;80;250;123";
    /// Whether `text` is written right after an SGR that sets `colour`.
    fn written_in(bytes: &[u8], colour: &[u8], text: &[u8]) -> bool {
        bytes.windows(colour.len()).enumerate().any(|(index, window)| {
            window == colour && {
                let rest = &bytes[index + colour.len()..];
                rest.iter().position(|byte| *byte == b'm').is_some_and(|end| rest[end + 1..].starts_with(text))
            }
        })
    }
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("Run `cargo test` before you push.")
        .await
        .expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[
            ("COLORTERM", "truecolor"),
        ],
    )
    .expect("spawn zo in PTY");
    run.wait_for("What should we do?", TEST_TIMEOUT);
    run.send(b"Which command first?\r").expect("send prompt");
    run.wait_for_history_row("before you push", TEST_TIMEOUT);
    assert!(
        !written_in(&run.snapshot_output(), DRACULA_GREEN, b"cargo test"),
        "the answer's code was in Dracula's green before the theme was chosen"
    );

    let at = run.output_len();
    run.send(b"/theme dracula\r").expect("send /theme dracula");
    run.wait_until(at, TEST_TIMEOUT, |after| {
        find_bytes(after, b"before you push")
            .is_some_and(|answer| find_bytes(&after[answer..], "theme → Dracula".as_bytes()).is_some())
    });
    let output = run.finish();
    let after = &output[at..];
    assert!(
        written_in(after, DRACULA_GREEN, b"cargo test"),
        "the answer was not drawn again in Dracula's green: {:?}",
        String::from_utf8_lossy(after)
    );
    let answer = find_bytes(after, b"before you push").expect("the answer drawn again");
    assert!(
        find_bytes(&after[answer..], "theme → Dracula".as_bytes()).is_some(),
        "the line that says the theme stands under the conversation"
    );
}

/// `/theme dracula` in a real terminal (T3): the line is zo's own — not
/// answered as unrecognized — the footer is written again in the theme's colours
/// though its words did not change, and the choice is one new member of the
/// run's own `settings.json` (the layout's temporary home; the person's is
/// never read or written).
///
/// The footer is told from the rest of the screen by its folder: only the
/// footer's folder is drawn in the `cwd` role, Dracula's green (#50fa7b). The
/// model's name stands before it on the same row in purple (#bd93f9).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_theme_command_draws_dracula_and_saves_to_settings() {
    const FOOTER_CWD: &[u8] = b"\x1b[38;2;80;250;123;49m";
    const FOOTER_MODEL: &[u8] = b"\x1b[38;2;189;147;249;49m";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused")
        .await
        .expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[
            ("COLORTERM", "truecolor"),
        ],
    )
    .expect("spawn zo in PTY");
    run.wait_for("What should we do?", TEST_TIMEOUT);
    let before = run.snapshot_output();
    assert!(
        find_bytes(&before, FOOTER_CWD).is_none() && find_bytes(&before, FOOTER_MODEL).is_none(),
        "the footer was in Dracula's colours before the theme was chosen"
    );

    let at = run.output_len();
    run.send(b"/theme dracula\r").expect("send /theme dracula");
    run.wait_until(at, TEST_TIMEOUT, |bytes| {
        find_bytes(bytes, FOOTER_CWD).is_some() || find_bytes(bytes, strings::UNRECOGNIZED_COMMAND.as_bytes()).is_some()
    });
    let output = run.finish();
    let after = &output[at..];
    assert!(
        find_bytes(after, strings::UNRECOGNIZED_COMMAND.as_bytes()).is_none(),
        "/theme is zo's own command: {:?}",
        String::from_utf8_lossy(after)
    );
    let folder = find_bytes(after, FOOTER_CWD).expect("the footer's folder in the theme's green");
    let row = &after[..folder];
    let model = row
        .windows(FOOTER_MODEL.len())
        .rposition(|window| window == FOOTER_MODEL)
        .expect("the footer's model name in the theme's purple, before its folder");
    // No cursor move (`ESC[<row>;<col>H`) between the two: one row.
    let between = &row[model..];
    let moved = between.windows(2).enumerate().any(|(index, pair)| {
        pair == b"\x1b[" && {
            let rest = &between[index + 2..];
            let digits = rest.iter().take_while(|byte| byte.is_ascii_digit() || **byte == b';').count();
            rest.get(digits) == Some(&b'H')
        }
    });
    assert!(
        !moved,
        "the model's colour and the folder's are on different rows: {:?}",
        String::from_utf8_lossy(between)
    );

    let saved: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(layout.home.join("settings.json")).expect("read settings.json"),
    )
    .expect("valid settings.json");
    assert_eq!(saved["theme"], "dracula");
    assert_eq!(saved["smart"]["autoClassifier"], "off", "the other settings are kept: {saved}");
    assert!(service.request_bodies().await.is_empty(), "/theme asked the model");
}

/// The same `/theme dracula` on a terminal that answers no colour question,
/// its background said to be light for the run (`ZO_TERMINAL_BACKGROUND`):
/// the footer's folder and model are Dracula's green and purple with their
/// lightness moved to keep 4.5:1 on the light stand-in ground (#d5d6db) —
/// never their original colours. The
/// word is read where the screen starts, the setting's way, and reaches the
/// writer that draws the footer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_theme_dracula_keeps_its_contrast_on_a_terminal_background_said_to_be_light() {
    const RAW_CWD: &[u8] = b"\x1b[38;2;80;250;123;49m";
    const RAW_MODEL: &[u8] = b"\x1b[38;2;189;147;249;49m";
    const FITTED_CWD: &[u8] = b"\x1b[38;2;0;108;40;49m";
    const FITTED_MODEL: &[u8] = b"\x1b[38;2;115;72;167;49m";
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused")
        .await
        .expect("start text script");
    let args = interactive_args();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &args,
        &[
            ("COLORTERM", "truecolor"),
            (zo_ide::tui::ground::TERMINAL_BACKGROUND_ENV, "light"),
        ],
    )
    .expect("spawn zo in PTY");
    run.wait_for("What should we do?", TEST_TIMEOUT);

    let at = run.output_len();
    run.send(b"/theme dracula\r").expect("send /theme dracula");
    run.wait_until(at, TEST_TIMEOUT, |bytes| {
        find_bytes(bytes, FITTED_CWD).is_some()
            || find_bytes(bytes, RAW_CWD).is_some()
            || find_bytes(bytes, strings::UNRECOGNIZED_COMMAND.as_bytes()).is_some()
    });
    let output = run.finish();
    let after = &output[at..];
    assert!(
        find_bytes(after, RAW_CWD).is_none() && find_bytes(after, RAW_MODEL).is_none(),
        "Dracula's own pastels on a ground said to be light: {:?}",
        String::from_utf8_lossy(after)
    );
    let folder = find_bytes(after, FITTED_CWD).expect("the footer's folder in Dracula's green, fitted");
    assert!(
        find_bytes(&after[..folder], FITTED_MODEL).is_some(),
        "the footer's model in Dracula's purple, fitted, before its folder: {:?}",
        String::from_utf8_lossy(after)
    );
    assert!(service.request_bodies().await.is_empty(), "/theme asked the model");
}

/// The picker must keep its text and current marker when it cannot show swatches.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_theme_picker_shows_the_preview_and_filters_by_tone_at_each_depth() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused").await.expect("start text script");
    let args = interactive_args();
    for (term, colorterm, no_color, swatches) in [
        ("xterm", "truecolor", "", true),
        ("xterm-256color", "", "", true),
        ("xterm", "truecolor", "1", false),
        ("xterm", "", "", false),
    ] {
        let mut run = PtyRun::spawn_sized(
            40, 120, &layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(), &args,
            &[("ZO_THEME", "dracula"), ("TERM", term), ("COLORTERM", colorterm), ("NO_COLOR", no_color), ("FORCE_COLOR", "1")],
        ).expect("spawn zo in PTY");
        run.wait_for("What should we do?", TEST_TIMEOUT);
        run.send(b"/theme\r").expect("open /theme");
        run.wait_for_screen("● warn", 40, TEST_TIMEOUT);
        let mut screen = Screen::new(40);
        screen.feed(&run.snapshot_output());
        let visible = screen.visible();
        let active = visible.iter().find(|row| row.contains("Dracula (current)")).expect("current theme row");
        assert!(active.starts_with("› ") && active.ends_with("(dark)"), "{active:?}");
        assert_eq!(active.contains("▪▪▪▪▪"), swatches, "{active:?}");
        assert!(visible.iter().any(|row| row.contains("Heading  /theme")), "{visible:?}");
        assert!(visible.iter().any(|row| row.contains("let msg = \"ok\"")), "{visible:?}");
        run.send(b"light").expect("filter for light themes");
        run.wait_for_screen("\"light\"", 40, TEST_TIMEOUT);
        run.wait_for_screen("Rose Pine Dawn", 40, TEST_TIMEOUT);
        let _ = run.finish();
    }
    assert!(service.request_bodies().await.is_empty(), "/theme asked the model");
}

/// A configured helper consumes no request until a tool delegates. Observe
/// the requested model on the local provider, including the child's own user
/// block, rather than counting a label the picker painted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn configured_helper_is_the_model_on_the_child_request() {
    let layout = Layout::new();
    let path = layout.home.join("settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let helper = api::resolve_catalog_alias("haiku");
    settings["helperModel"] = serde_json::json!({"model":helper,"effort":"low"});
    fs::write(path, serde_json::to_vec(&settings).unwrap()).unwrap();
    let service = ScriptedAnthropicService::spawn_agent("delegation completed").await.unwrap();
    let mut live = pty_with_env(&layout, service.base_url(), &interactive_args(), &[("ZO_SUBAGENT_MODE","inline")]);
    live.wait_for(READY, TEST_TIMEOUT);
    assert!(service.request_bodies().await.is_empty());
    live.send(b"Delegate the survey\r").unwrap();
    live.wait_for("delegation completed", TEST_TIMEOUT);
    // The spawn names no `background`, so the interactive session runs the
    // child in the background: the parent can say "delegation completed"
    // before the child asks the provider. Its request is a deadline, not a
    // snapshot (as `wait_for_request_count` says).
    let deadline = Instant::now() + TEST_TIMEOUT;
    let children: Vec<_> = loop {
        let children: Vec<_> = service.request_bodies().await.iter().map(|s|parse_body(s))
            .filter(|request| user_text_contains(request, "look around and report")).collect();
        if !children.is_empty() || Instant::now() >= deadline {
            break children;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let models: Vec<_> = children.iter().map(|request| request["model"].as_str().unwrap_or_default().to_owned()).collect();
    assert!(!models.is_empty(), "the fixture must receive a child's provider request");
    assert!(models.iter().all(|model| model == &helper), "child models: {models:?}");
    // The helper's `low` is the tier the child asks with: the router's floor
    // (28,000 thinking tokens, read back as `max`) does not lift a pinned tier.
    for request in &children {
        assert_ne!(request["thinking"]["budget_tokens"].as_u64(), Some(28_000), "{request}");
        assert_ne!(request["output_config"]["effort"].as_str(), Some("max"), "{request}");
    }
    let _ = live.finish();
}

/// A local choice is a real provider configuration, but only this
/// conversation and its resume inherit it; no model call is needed to inspect it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn marks_helper_choice_is_resumable_without_overwriting_defaults() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused").await.expect("provider");
    let env = [ENGLISH_MENU];
    let mut live = pty_with_env(&layout, service.base_url(), &interactive_args(), &env);
    live.wait_for("Ask zo to do anything", TEST_TIMEOUT);
    let settings = layout.home.join("settings.json");
    let defaults = fs::read(&settings).expect("initial defaults");
    live.send(b"/model\r").expect("picker");
    live.wait_for_screen(MODEL_MENU_TITLE, 40, TEST_TIMEOUT);
    live.send(b"\t").expect("helper role");
    live.wait_for_screen("Automatic delegation", 40, TEST_TIMEOUT);
    live.send(b"\x1b[B\x1b[C\x13").expect("helper, effort, current chat");
    live.wait_for_screen("this chat only", 40, TEST_TIMEOUT);
    live.send(b"\r").expect("apply");
    live.send(b"/harness\r").expect("inspect actual setup");
    live.wait_for_screen("wire tools", 40, TEST_TIMEOUT);
    let _ = live.finish();
    assert_eq!(fs::read(&settings).unwrap(), defaults);

    let preferences = layout.sessions.join(runtime::session_control::SESSION_PREFERENCES_DIR);
    let record = fs::read_dir(preferences).unwrap().find_map(|entry| {
        let path = entry.ok()?.path();
        let contents: serde_json::Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        (contents["session_only"] == true).then_some((path, contents))
    }).expect("session-scoped selection on disk");
    assert_eq!(record.1["helper"]["effort"], "low");
    let helper = record.1["helper"]["model"].as_str().expect("selected helper");
    let id = record.0.file_stem().unwrap().to_str().unwrap();
    let mut args = interactive_args().to_vec();
    args.extend(["--resume", id]);
    let mut resumed = pty_with_env(&layout, service.base_url(), &args, &env);
    resumed.wait_for("Ask zo to do anything", TEST_TIMEOUT);
    resumed.send(b"/harness\r").expect("resumed setup");
    resumed.wait_for_screen(&format!("{helper} low (when delegated)"), 40, TEST_TIMEOUT);
    let _ = resumed.finish();

    let mut fresh = pty_with_env(&layout, service.base_url(), &interactive_args(), &env);
    fresh.wait_for("Ask zo to do anything", TEST_TIMEOUT);
    fresh.send(b"/harness\r").unwrap();
    fresh.wait_for_screen("automatic when delegated", 40, TEST_TIMEOUT);
    let _ = fresh.finish();
    assert!(service.request_bodies().await.is_empty());
}

/// A local lead can coexist with a helper saved for new chats. The command
/// inside the same process must resolve defaults just as a fresh process does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn marks_new_chat_reads_saved_roles_independently() {
    let layout = Layout::new();
    let path = layout.home.join("settings.json");
    fs::write(&path, br#"{"model":"opus","reasoningEffort":"high","smart":{"autoClassifier":"off"}}"#).unwrap();
    let service = ScriptedAnthropicService::text("unused").await.unwrap();
    let env = [ENGLISH_MENU];
    let mut run = pty_with_env(&layout, service.base_url(), &interactive_args(), &env);
    run.wait_for("Ask zo to do anything", TEST_TIMEOUT);
    run.send(b"/model\r").unwrap();
    run.wait_for_screen("type to search", 40, TEST_TIMEOUT);
    run.send(b"\x1b[200~sonnet\x1b[201~\x13").unwrap();
    run.wait_for_screen("this chat only", 40, TEST_TIMEOUT);
    run.send(b"\r/harness\r").unwrap();
    let sonnet = api::resolve_catalog_alias("sonnet");
    run.wait_for_screen(&format!("Lead        {sonnet} high"), 40, TEST_TIMEOUT);

    run.wait_for_screen("/harness all", 40, TEST_TIMEOUT);
    run.send(b"\x1b").expect("close the setup panel");
    run.wait_for_screen("Ask zo to do anything", 40, TEST_TIMEOUT);
    run.send(b"/harness all\r").unwrap();
    run.wait_for_screen("Catalog     prompt", 40, TEST_TIMEOUT);
    run.send(b"\x1b").expect("close the detailed panel");
    run.wait_for_screen("Ask zo to do anything", 40, TEST_TIMEOUT);
    let picker_at = run.output_len();
    run.send(b"/model\r").unwrap();
    run.wait_for_after("type to search", picker_at, TEST_TIMEOUT);
    run.send(b"\thaiku\x13").unwrap();
    run.wait_for_screen("Sidekick  ·  Save: this chat + new chats", 40, TEST_TIMEOUT);
    run.send(b"\r/harness\r").unwrap();
    let haiku = api::resolve_catalog_alias("haiku");
    run.wait_for_screen(&format!("{haiku} auto (when delegated)"), 40, TEST_TIMEOUT);
    let persisted: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(persisted["model"], "opus");
    assert_eq!(persisted["helperModel"]["model"], haiku);
    run.send(b"\x1b").expect("close the setup panel");
    run.wait_for_screen("Ask zo to do anything", 40, TEST_TIMEOUT);
    run.send(b"/new\r").unwrap();
    run.wait_for_screen("What should we do?", 40, TEST_TIMEOUT);
    run.send(b"/harness\r").unwrap();
    let opus = api::resolve_catalog_alias("opus");
    run.wait_for_screen(&format!("Lead        {opus} high"), 40, TEST_TIMEOUT);
    run.wait_for_screen(&format!("{haiku} auto (when delegated)"), 40, TEST_TIMEOUT);
    let _ = run.finish();
    assert!(service.request_bodies().await.is_empty());
}

/// The key that steps the effort saves the effort alone, and so does an
/// effort moved in `/model`. This conversation's model came with its run
/// (`--settings`): the default stays what the person chose, and `/harness`
/// names what `/new` opens on in this run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_stepping_the_effort_saves_no_model() {
    let layout = Layout::new();
    let home = layout.home.join("settings.json");
    fs::write(&home, br#"{"model":"opus","reasoningEffort":"high","smart":{"autoClassifier":"off"}}"#).unwrap();
    let file = layout.home.join("run-settings.json");
    fs::write(&file, br#"{"model":"sonnet"}"#).unwrap();
    let service = ScriptedAnthropicService::text("unused").await.unwrap();
    let mut args = interactive_args().to_vec();
    args.extend(["--settings", file.to_str().unwrap()]);
    let mut run = pty_with_env(&layout, service.base_url(), &args, &[ENGLISH_MENU]);
    run.wait_for("Ask zo to do anything", TEST_TIMEOUT);
    run.send(b"\x1b,").expect("one step down");
    run.send(b"/harness\r").expect("read the setup");
    let sonnet = api::resolve_catalog_alias("sonnet");
    run.wait_for_screen(&format!("Lead        {sonnet} medium"), 40, TEST_TIMEOUT);
    run.wait_for_screen(&format!("New chats: {sonnet} medium"), 40, TEST_TIMEOUT);
    let saved = || {
        let settings: serde_json::Value = serde_json::from_slice(&fs::read(&home).unwrap()).unwrap();
        (settings["model"].as_str().map(str::to_owned), settings["reasoningEffort"].as_str().map(str::to_owned))
    };
    assert_eq!(saved(), (Some("opus".to_owned()), Some("medium".to_owned())));
    run.send(b"\x1b").expect("close the setup panel");
    run.wait_for_screen("Ask zo to do anything", 40, TEST_TIMEOUT);
    let picker_at = run.output_len();
    run.send(b"/model\r").expect("open the model menu");
    run.wait_for_after("type to search", picker_at, TEST_TIMEOUT);
    run.send(b"\x1b[D").expect("one step down in the menu");
    run.wait_for_screen("‹ low ›", 40, TEST_TIMEOUT);
    run.send(b"\r").expect("apply it");
    run.wait_for_screen("Effort low · this chat and new chats", 40, TEST_TIMEOUT);
    let _ = run.finish();
    assert_eq!(saved(), (Some("opus".to_owned()), Some("low".to_owned())));
    assert!(service.request_bodies().await.is_empty());
}

/// `--plain` on an open PTY must exit 0 on `/exit` + Enter alone without any
/// further input, EOF (Ctrl-D), or terminal hang-up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_plain_pty_exits_on_slash_exit_alone_with_open_terminal() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused")
        .await
        .expect("start unused provider");
    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"],
    );
    run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"/exit\r").expect("send /exit and Enter");
    let code = run.exit_code(Duration::from_secs(5));
    assert_eq!(
        code,
        Some(0),
        "zo --plain did not exit 0 on /exit alone with an open PTY; output:\n{}",
        String::from_utf8_lossy(&run.snapshot_output())
    );
    let _ = run.finish();
    assert!(service.request_bodies().await.is_empty());
}

fn configure_hermetic_zo_command(
    command: &mut tokio::process::Command,
    layout: &Layout,
    base_url: &str,
    args: &[&str],
) {
    for (name, _) in std::env::vars_os() {
        let key = name.to_string_lossy();
        if key.starts_with("ZEROCODE_")
            || key.starts_with("ZO_EVENTS_")
            || key.starts_with("ZO_SERVE_")
            || key.starts_with("ZO_MODEL_")
        {
            command.env_remove(name);
        }
    }
    command
        .args(args)
        .current_dir(&layout.cwd)
        .env("HOME", &layout.home)
        .env("USERPROFILE", &layout.home)
        .env("ZO_CONFIG_HOME", &layout.home)
        .env("TMPDIR", &layout.state)
        .env("ZO_DISABLE_MODEL_DISCOVERY", "1")
        .env("CODEX_HOME", layout.home.join("codex"))
        .env("ZO_CODEX_HOME", layout.home.join("codex"))
        .env("CLAUDE_CONFIG_DIR", layout.home.join("claude"))
        .env_remove(api::managed_account::CLAUDE_SECURE_STORAGE_DIR_ENV)
        .env("ZO_SESSION_ROOT", &layout.sessions)
        .env("ZO_STATE_DIR", &layout.state)
        .env("ANTHROPIC_BASE_URL", base_url)
        .env("ANTHROPIC_API_KEY", "test-dummy-key")
        .env("ZO_DISABLE_KEYCHAIN", "1")
        .env_remove(zo_ide::tui::theme::THEME_ENV)
        .env_remove(zo_ide::tui::ground::TERMINAL_BACKGROUND_ENV)
        .env_remove(zo_ide::tui::ground::COLORFGBG_ENV)
        .env("ZO_DISABLE_EXTERNAL_CREDENTIALS", "1")
        .env("TERM", "xterm-256color")
        .env("RUST_BACKTRACE", "1")
        .env_remove("NO_COLOR")
        .env_remove("ZO_HOME")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("OPENAI_API_KEY")
        .env_remove("XAI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("ZO_CUSTOM_PROVIDERS")
        .env_remove(runtime::second_brain::VAULT_ENV)
        .env_remove("ZO_AUTO_VERIFY")
        .env_remove("ZO_TUI_FOLD_MARKERS")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("ZO_SUBAGENT_MODE");
}

async fn run_plain_on_shared_pipe(
    layout: &Layout,
    base_url: &str,
    input: &[u8],
    timeout: Duration,
) -> (std::process::ExitStatus, Vec<u8>, String, String) {
    use std::io::Write as _;
    use std::process::Stdio;

    let (pipe_read, mut pipe_write) = std::io::pipe().expect("open shared pipe");
    pipe_write.write_all(input).expect("write shared pipe");
    pipe_write.flush().expect("flush shared pipe");

    let child_stdin = pipe_read.try_clone().expect("clone shared pipe read end");
    let stdout_path = layout.state.join("shared-pipe-stdout.log");
    let stderr_path = layout.state.join("shared-pipe-stderr.log");
    let stdout_file = fs::File::create(&stdout_path).expect("create stdout log");
    let stderr_file = fs::File::create(&stderr_path).expect("create stderr log");

    let binary = std::env::var_os("ZO_E2E_BIN")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_zo")), PathBuf::from);
    let mut command = tokio::process::Command::new(binary);
    configure_hermetic_zo_command(
        &mut command,
        layout,
        base_url,
        &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
    );
    let mut child = command
        .stdin(Stdio::from(child_stdin))
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .expect("spawn zo --plain on shared pipe");
    drop(command);

    let Ok(result) = tokio::time::timeout(timeout, child.wait()).await else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
        let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
        panic!(
            "zo --plain did not exit within {timeout:?} while pipe writer stayed open;\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    };
    let status = result.expect("wait for zo --plain");

    // Close the writer only after zo exits so the second reader gets EOF
    // right after whatever unread bytes remain in the shared pipe.
    drop(pipe_write);

    let next_reader = tokio::time::timeout(
        timeout,
        tokio::process::Command::new("cat")
            .stdin(Stdio::from(pipe_read))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .expect("second reader timed out reading shared pipe")
    .expect("run second reader on shared pipe");
    assert!(
        next_reader.status.success(),
        "second reader exited with {:?}: {}",
        next_reader.status,
        String::from_utf8_lossy(&next_reader.stderr)
    );

    let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
    (status, next_reader.stdout, stdout, stderr)
}

/// Two CLI readers sharing one OS pipe: `zo --plain` must exit 0 on `/exit`
/// (and its `/quit` alias, with outer whitespace or CRLF) even while the pipe
/// writer stays open, leaving the next reader's bytes unread in the pipe.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_plain_shared_pipe_preserves_next_reader_bytes_while_writer_stays_open() {
    for (label, input, expected_unread) in [
        ("lf", b"/exit\nnext\n".as_slice(), b"next\n".as_slice()),
        (
            "crlf-alias",
            b"  /quit \r\nnext\r\n".as_slice(),
            b"next\r\n".as_slice(),
        ),
    ] {
        let layout = Layout::new();
        let service = ScriptedAnthropicService::text("unused")
            .await
            .expect("start unused provider");
        let (status, unread, stdout, stderr) = run_plain_on_shared_pipe(
            &layout,
            service.base_url(),
            input,
            Duration::from_secs(5),
        )
        .await;
        assert!(
            status.success(),
            "case {label}: zo --plain exited with {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            service.request_bodies().await.is_empty(),
            "case {label}: exit command must not send a model request"
        );
        assert_eq!(
            unread.as_slice(),
            expected_unread,
            "case {label}: next reader got {:?}, expected {:?}",
            String::from_utf8_lossy(&unread),
            String::from_utf8_lossy(expected_unread)
        );
    }
}

/// Bracketed paste mode must keep a pasted `/exit` line inside the single turn
/// submission while stopping at the real `/exit` line after it so the next
/// reader on the same pipe receives its trailing bytes intact.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_shared_pipe_preserves_paste_mode_before_exit() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("ok")
        .await
        .expect("start scripted provider");
    let input = b"\x1b[200~alpha\n/exit\nbeta\x1b[201~\n/exit\nnext\n";
    let (status, unread, stdout, stderr) =
        run_plain_on_shared_pipe(&layout, service.base_url(), input, TEST_TIMEOUT).await;
    assert!(
        status.success(),
        "zo --plain exited with {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 1, "expected one pasted turn request: {bodies:?}");
    let body = parse_body(&bodies[0]);
    assert_eq!(
        user_texts(&body),
        vec![vec!["alpha\n/exit\nbeta".to_string()]],
        "pasted /exit must stay inside one user turn: {body}"
    );
    assert!(
        !stdout.contains("steer queued"),
        "pasted lines must not split into steers:\n{stdout}"
    );
    assert_eq!(
        unread.as_slice(),
        b"next\n".as_slice(),
        "next reader got {:?}, expected \"next\\n\"",
        String::from_utf8_lossy(&unread)
    );
}

struct SharedPipePlain {
    child: tokio::process::Child,
    pipe_read: std::io::PipeReader,
    pipe_write: std::io::PipeWriter,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
}

impl SharedPipePlain {
    fn spawn(layout: &Layout, base_url: &str) -> Self {
        use std::process::Stdio;

        let (pipe_read, pipe_write) = std::io::pipe().expect("open shared pipe");
        let child_stdin = pipe_read.try_clone().expect("clone shared pipe read end");
        let stdout_path = layout.state.join("shared-pipe-stdout.log");
        let stderr_path = layout.state.join("shared-pipe-stderr.log");
        let stdout_file = fs::File::create(&stdout_path).expect("create stdout log");
        let stderr_file = fs::File::create(&stderr_path).expect("create stderr log");

        let binary = std::env::var_os("ZO_E2E_BIN")
            .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_zo")), PathBuf::from);
        let mut command = tokio::process::Command::new(binary);
        configure_hermetic_zo_command(
            &mut command,
            layout,
            base_url,
            &["--plain", "--stdin-lines", "--permission-mode", "danger-full-access"],
        );
        let child = command
            .stdin(Stdio::from(child_stdin))
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .kill_on_drop(true)
            .spawn()
            .expect("spawn zo --plain on shared pipe");
        drop(command);

        Self {
            child,
            pipe_read,
            pipe_write,
            stdout_path,
            stderr_path,
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        use std::io::Write as _;

        self.pipe_write.write_all(bytes).expect("write shared pipe");
        self.pipe_write.flush().expect("flush shared pipe");
    }

    async fn wait_for_stdout_count(&mut self, needle: &str, expected: usize, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            let stdout = fs::read_to_string(&self.stdout_path).unwrap_or_default();
            if stdout.matches(needle).count() >= expected {
                return;
            }
            if let Some(status) = self.child.try_wait().expect("poll zo --plain status") {
                let stdout = fs::read_to_string(&self.stdout_path).unwrap_or_default();
                if stdout.matches(needle).count() >= expected {
                    return;
                }
                let stderr = fs::read_to_string(&self.stderr_path).unwrap_or_default();
                panic!(
                    "zo --plain exited early ({status:?}) before stdout showed {needle:?} {expected} time(s);\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill().await;
                let _ = self.child.wait().await;
                let stderr = fs::read_to_string(&self.stderr_path).unwrap_or_default();
                panic!(
                    "timed out waiting for stdout to show {needle:?} {expected} time(s);\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_exit_and_read_remaining(
        mut self,
        timeout: Duration,
    ) -> (std::process::ExitStatus, Vec<u8>, String, String) {
        use std::process::Stdio;

        let Ok(result) = tokio::time::timeout(timeout, self.child.wait()).await else {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
            let stdout = fs::read_to_string(&self.stdout_path).unwrap_or_default();
            let stderr = fs::read_to_string(&self.stderr_path).unwrap_or_default();
            panic!(
                "zo --plain did not exit within {timeout:?} while pipe writer stayed open;\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
        };
        let status = result.expect("wait for zo --plain");

        drop(self.pipe_write);

        let next_reader = tokio::time::timeout(
            timeout,
            tokio::process::Command::new("cat")
                .stdin(Stdio::from(self.pipe_read))
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output(),
        )
        .await
        .expect("second reader timed out reading shared pipe")
        .expect("run second reader on shared pipe");
        assert!(
            next_reader.status.success(),
            "second reader exited with {:?}: {}",
            next_reader.status,
            String::from_utf8_lossy(&next_reader.stderr)
        );

        let stdout = fs::read_to_string(&self.stdout_path).unwrap_or_default();
        let stderr = fs::read_to_string(&self.stderr_path).unwrap_or_default();
        (status, next_reader.stdout, stdout, stderr)
    }
}

/// Idle `/exit <arg>` and `/quit <arg>` actually exit via `handle_slash`, so
/// the stdin pump must stop after them and leave the next reader's bytes
/// unread in the shared pipe.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_plain_shared_pipe_preserves_next_reader_bytes_on_idle_exit_with_arg() {
    for (label, input, expected_unread) in [
        ("exit-arg", b"/exit foo\nnext\n".as_slice(), b"next\n".as_slice()),
        (
            "quit-arg-crlf",
            b"  /quit bar \r\nnext\r\n".as_slice(),
            b"next\r\n".as_slice(),
        ),
    ] {
        let layout = Layout::new();
        let service = ScriptedAnthropicService::text("unused")
            .await
            .expect("start unused provider");
        let (status, unread, stdout, stderr) = run_plain_on_shared_pipe(
            &layout,
            service.base_url(),
            input,
            Duration::from_secs(5),
        )
        .await;
        assert!(
            status.success(),
            "case {label}: zo --plain exited with {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            service.request_bodies().await.is_empty(),
            "case {label}: idle exit with arg must not send a model request"
        );
        assert_eq!(
            unread.as_slice(),
            expected_unread,
            "case {label}: next reader got {:?}, expected {:?}",
            String::from_utf8_lossy(&unread),
            String::from_utf8_lossy(expected_unread)
        );
    }
}

/// Answering a parked `AskUserQuestion` prompt with `/exit` in `--plain` mode
/// must resolve the question and keep reading subsequent input rather than
/// stopping the stdin pump early; only a later real `/exit` exits 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_pty_keeps_reading_after_exit_answers_question() {
    let layout = Layout::new();
    let question = serde_json::json!({ "questions": [
        { "question": "Which command should be logged?", "header": "Command", "options": [
            { "label": "status", "description": "Log the status command." },
            { "label": "help", "description": "Log the help command." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(
        &[("AskUserQuestion", question)],
        "Question turn done.",
    )
    .await
    .expect("start scripted question provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"],
    );
    let idle0 = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Ask me which command to log\r")
        .expect("send initial prompt");
    let asked = run.wait_for_after("[1]-[2] or free text", idle0, TEST_TIMEOUT);

    run.send(b"/exit\r").expect("answer question with /exit");
    let done1 = run.wait_for_after("Question turn done.", asked, TEST_TIMEOUT);
    let idle1 = run.wait_for_after("❯ ", done1, TEST_TIMEOUT);

    run.send(b"Follow up after question\r")
        .expect("send follow-up prompt");
    let done2 = run.wait_for_after("Question turn done.", idle1, TEST_TIMEOUT);
    let _idle2 = run.wait_for_after("❯ ", done2, TEST_TIMEOUT);

    run.send(b"/exit\r").expect("send real /exit");
    let code = run.exit_code(Duration::from_secs(5));
    assert_eq!(
        code,
        Some(0),
        "zo --plain did not exit 0 on final /exit; output:\n{}",
        String::from_utf8_lossy(&run.snapshot_output())
    );
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(
        bodies.len(),
        3,
        "expected question request, question-answer continuation, and follow-up turn: {bodies:?}"
    );
    let result = questions_e2e::sent_answers(&bodies, 1);
    assert_eq!(result["answer"], "/exit");
    assert_eq!(result["answers"]["Which command should be logged?"], "/exit");
    let followup_request = parse_body(&bodies[2]);
    assert!(
        user_text_contains(&followup_request, "Follow up after question"),
        "follow-up turn must reach the model after /exit answered the question: {}",
        bodies[2]
    );
}

/// An ignored `/exit <arg>` during a running turn must keep reading follow-up
/// input; only an idle `/exit <arg>` actually exits and preserves trailing
/// bytes for the next reader.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_shared_pipe_keeps_reading_after_mid_turn_ignored_exit() {
    let layout = Layout::new();
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("create held-tool folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "Held turn finished.")
        .await
        .expect("start held-tool provider");

    let mut run = SharedPipePlain::spawn(&layout, service.base_url());
    run.write_bytes(b"Run held tool\n");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);

    run.write_bytes(b"/exit foo\n");
    run.wait_for_stdout_count("턴이 끝난 뒤 실행하세요 (지금 입력은 무시)", 1, TEST_TIMEOUT)
        .await;

    fs::write(hold.join("release"), "").expect("release held tool");
    run.wait_for_stdout_count("Held turn finished.", 1, TEST_TIMEOUT)
        .await;
    run.wait_for_stdout_count("tokens used", 1, TEST_TIMEOUT)
        .await;

    run.write_bytes(b"Follow up after ignored exit\n");
    run.wait_for_stdout_count("Held turn finished.", 2, TEST_TIMEOUT)
        .await;
    run.wait_for_stdout_count("tokens used", 2, TEST_TIMEOUT)
        .await;

    run.write_bytes(b"/exit done\nnext\n");
    let (status, unread, stdout, stderr) = run.wait_exit_and_read_remaining(TEST_TIMEOUT).await;
    assert!(
        status.success(),
        "zo --plain exited with {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let bodies = service.request_bodies().await;
    assert_eq!(
        bodies.len(),
        3,
        "expected held-tool request, tool-result completion, and follow-up turn: {bodies:?}"
    );
    let followup_request = parse_body(&bodies[2]);
    assert!(
        user_text_contains(&followup_request, "Follow up after ignored exit"),
        "follow-up turn must reach the model after ignored mid-turn /exit foo: {}",
        bodies[2]
    );
    assert_eq!(
        unread.as_slice(),
        b"next\n".as_slice(),
        "next reader got {:?}, expected \"next\\n\"",
        String::from_utf8_lossy(&unread)
    );
}

/// Closing TTY input while an `AllowOnce`-capable approval is parked must deny
/// that approval rather than auto-approving it, and a later `AskUserQuestion`
/// arriving after the TTY closed must dismiss without hanging the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closed_tty_denies_parked_approval_and_dismisses_late_question() {
    let layout = Layout::new();
    let bash_call = serde_json::json!({
        "command": "touch tty-eof-should-not-run.txt && printf should-not-run"
    });
    let question = serde_json::json!({ "questions": [
        { "question": "Pick an option after TTY closed?", "header": "Closed", "options": [
            { "label": "alpha", "description": "First option." },
            { "label": "beta", "description": "Second option." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", bash_call), ("AskUserQuestion", question)],
        "Closed TTY turn finished.",
    )
    .await
    .expect("start scripted closed-tty provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Run bash then ask\r").expect("send initial prompt");
    let parked = run.wait_for_after("⏸ ", initial_idle, TEST_TIMEOUT);
    let _choices = run.wait_for_after(" — [", parked, TEST_TIMEOUT);

    run.send(&[0x04]).expect("send TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "closed TTY must not hang on parked approval or late question:\n{shown}"
    );
    assert!(
        !layout.cwd.join("tty-eof-should-not-run.txt").exists(),
        "TTY EOF must deny parked AllowOnce approval rather than executing bash:\n{shown}"
    );
    assert!(
        !shown.contains("approved once"),
        "closed TTY must never emit unattended approval:\n{shown}"
    );
    assert!(
        shown.contains("Closed TTY turn finished."),
        "turn must complete after denying parked approval and dismissing late question:\n{shown}"
    );
    assert_eq!(
        service.request_bodies().await.len(),
        3,
        "expected bash request, late question request, and final response"
    );
}

/// Closing TTY input while a question is parked must dismiss the question and
/// deny a later `AllowOnce`-capable approval without parking or executing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closed_tty_dismisses_parked_question_and_denies_late_approval() {
    let layout = Layout::new();
    let question = serde_json::json!({ "questions": [
        { "question": "Pick before TTY closes?", "header": "First", "options": [
            { "label": "one", "description": "Option one." },
            { "label": "two", "description": "Option two." }
        ]}
    ]});
    let bash_call = serde_json::json!({
        "command": "touch late-tty-should-not-run.txt && printf late-should-not-run"
    });
    let service = ScriptedAnthropicService::tool_calls(
        &[("AskUserQuestion", question), ("bash", bash_call)],
        "Late approval denied cleanly.",
    )
    .await
    .expect("start scripted late-approval provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Ask then run bash\r").expect("send initial prompt");
    let _asked = run.wait_for_after("[1]-[2] or free text", initial_idle, TEST_TIMEOUT);

    run.send(&[0x04]).expect("send TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "closed TTY must not hang on a late AllowOnce approval:\n{shown}"
    );
    assert!(
        !layout.cwd.join("late-tty-should-not-run.txt").exists(),
        "late bash approval after TTY closed must be denied, not executed:\n{shown}"
    );
    assert!(
        !shown.contains("approved once"),
        "closed TTY must never auto-approve late tools:\n{shown}"
    );
    assert!(
        shown.contains("Late approval denied cleanly."),
        "turn must complete after dismissing question and denying late approval:\n{shown}"
    );
    assert_eq!(
        service.request_bodies().await.len(),
        3,
        "expected question request, late bash request, and final response"
    );
}

/// Non-TTY pipe runs keep the existing unattended policy: dismiss questions
/// and approve `AllowOnce`-capable calls once under `workspace-write`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_pipe_keeps_unattended_approval_and_question_dismissal() {
    check_plain_pipe_question_and_permission(b"Ask then run bash\n", false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_pipe_explicit_exit_dismisses_late_question_and_denies_execution() {
    check_plain_pipe_question_and_permission(b"Ask then run bash\n/exit\n", true).await;
}

async fn run_pipe_until_explicit_exit(
    layout: &Layout,
    base_url: &str,
    input: &[u8],
    first_reply: &tokio::sync::Notify,
) -> std::process::Output {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt as _;
    use zerocode_harness::{HarnessError, Incoming, ServeErrorKind};

    let address = layout.state.join("exit-before-question.addr");
    let binary = std::env::var_os("ZO_E2E_BIN")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_zo")), PathBuf::from);
    let mut command = tokio::process::Command::new(binary);
    configure_hermetic_zo_command(
        &mut command, layout, base_url,
        &["--plain", "--events-bind", "127.0.0.1:0", "--permission-mode", "workspace-write"],
    );
    let mut child = command.env("ZO_EVENTS_ADDR_FILE", &address)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .kill_on_drop(true).spawn().expect("start plain pipe");
    let mut writer = child.stdin.take().unwrap();
    let mut client = connect_to_addr_file(&address, "").await;
    let info = client.call(method::INFO, serde_json::json!({})).await.unwrap();
    let session = info["id"].as_str().unwrap();
    client.subscribe(session, true).await.unwrap();
    writer.write_all(input).await.unwrap();
    let turn = loop {
        if let Incoming::Frame(frame) = client.next_incoming().await.unwrap().unwrap() {
            if frame["type"] == "turn" && frame["phase"] == "start" {
                break frame["turn_id"].as_u64().unwrap();
            }
        }
    };
    // The provider cannot finish this turn and stdin has not reached EOF.
    // Refusal for this live turn witnesses the frontend processing /exit.
    loop {
        match client.steer(session, "exit barrier", Some(turn)).await {
            Ok(receipt) => {
                assert_eq!(receipt["turn_id"], turn);
                tokio::task::yield_now().await;
            }
            Err(HarnessError::Rpc { kind: ServeErrorKind::SteerDenied, .. }) => break,
            Err(error) => panic!("exit barrier: {error}"),
        }
    }
    first_reply.notify_one();
    let output = child.wait_with_output().await.unwrap();
    drop(writer);
    output
}

async fn check_plain_pipe_question_and_permission(input: &[u8], explicit_exit: bool) {
    let layout = Layout::new();
    let question = serde_json::json!({ "questions": [
        { "question": "Pipe question?", "header": "Pipe", "options": [
            { "label": "alpha", "description": "Option alpha." },
            { "label": "beta", "description": "Option beta." }
        ]}
    ]});
    let bash_call = serde_json::json!({
        "command": "touch pipe-approved.txt && printf pipe-ran"
    });
    let first_reply = explicit_exit.then(|| std::sync::Arc::new(tokio::sync::Notify::new()));
    let service = ScriptedAnthropicService::spawn_tool_calls(
        &[("AskUserQuestion", question), ("bash", bash_call)],
        "Pipe policy kept.",
        false,
        first_reply.clone(),
    )
    .await
    .expect("start scripted pipe provider");

    let output = if let Some(door) = first_reply {
        tokio::time::timeout(TEST_TIMEOUT, run_pipe_until_explicit_exit(&layout, service.base_url(), input, &door))
            .await.expect("plain pipe must process /exit before the question and finish without EOF")
    } else {
        run_pipe(
            &layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
            &["--plain", "--permission-mode", "workspace-write"], input,
        ).expect("run plain pipe")
    };
    let screen = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "pipe run must succeed:\n{screen}");
    if explicit_exit {
        assert!(screen.contains("input closed: question dismissed"), "{screen}");
        let bash = core_types::tool_names::CoreTool::Bash.wire();
        assert!(screen.contains(&format!("input closed: {bash} denied")), "{screen}");
        assert!(!screen.contains("approved once"), "{screen}");
        assert!(!layout.cwd.join("pipe-approved.txt").exists(), "{screen}");
        assert!(screen.contains("Pipe policy kept."), "{screen}");
        return;
    }
    assert!(
        layout.cwd.join("pipe-approved.txt").exists(),
        "non-TTY pipe under workspace-write must still approve once and run bash:\n{screen}"
    );
    assert!(
        screen.contains("unattended: a question had nobody to answer it"),
        "non-TTY pipe must still note dismissed question:\n{screen}"
    );
    let approved_note = format!(
        "unattended: {} approved once",
        core_types::tool_names::CoreTool::Bash.wire()
    );
    assert!(
        screen.contains(&approved_note),
        "non-TTY pipe must still emit unattended allow-once note:\n{screen}"
    );
    assert!(
        screen.contains("Pipe policy kept."),
        "non-TTY pipe must finish the turn cleanly:\n{screen}"
    );
}

/// Closing TTY input while a bracketed paste is still open on a parked
/// `AllowOnce` approval must discard the unfinished paste and deny the call
/// rather than flushing `o` as an approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closed_tty_incomplete_paste_does_not_approve_tool() {
    let layout = Layout::new();
    let bash_call = serde_json::json!({
        "command": "touch incomplete-paste-should-not-run.txt && printf should-not-run"
    });
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", bash_call)],
        "Incomplete paste approval denied.",
    )
    .await
    .expect("start scripted incomplete-paste approval provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Run bash with incomplete paste\r")
        .expect("send initial prompt");
    let parked = run.wait_for_after("⏸ ", initial_idle, TEST_TIMEOUT);
    let _choices = run.wait_for_after(" — [", parked, TEST_TIMEOUT);

    run.send(b"\x1b[200~o\n")
        .expect("send unclosed bracketed paste");
    run.send(&[0x04]).expect("send TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "closed TTY after unclosed paste must exit 0 cleanly:\n{shown}"
    );
    assert!(
        !layout.cwd.join("incomplete-paste-should-not-run.txt").exists(),
        "TTY EOF must not flush unclosed paste into tool approval:\n{shown}"
    );
    assert!(
        !shown.contains("approved once"),
        "closed TTY must never auto-approve:\n{shown}"
    );
    let denied_note = format!(
        "input closed: {} denied",
        core_types::tool_names::CoreTool::Bash.wire()
    );
    assert!(
        shown.contains(&denied_note),
        "closed TTY must record denied approval:\n{shown}"
    );
    assert!(
        shown.contains("Incomplete paste approval denied."),
        "turn must finish after denying parked approval:\n{shown}"
    );
    assert_eq!(
        service.request_bodies().await.len(),
        2,
        "expected bash request and final response after denial"
    );
}

/// Closing TTY input while a bracketed paste is still open on a parked
/// `AskUserQuestion` must discard the unfinished paste and dismiss the
/// question rather than submitting partial text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closed_tty_incomplete_paste_does_not_answer_question() {
    let layout = Layout::new();
    let question = serde_json::json!({ "questions": [
        { "question": "Which branch should be tagged?", "header": "Tag", "options": [
            { "label": "alpha", "description": "Option alpha." },
            { "label": "beta", "description": "Option beta." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(
        &[("AskUserQuestion", question)],
        "Incomplete paste question dismissed.",
    )
    .await
    .expect("start scripted incomplete-paste question provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Ask me a question\r")
        .expect("send initial prompt");
    let _asked = run.wait_for_after("[1]-[2] or free text", initial_idle, TEST_TIMEOUT);

    run.send(b"\x1b[200~partial-paste-answer\n")
        .expect("send unclosed bracketed paste");
    run.send(&[0x04]).expect("send TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "closed TTY after unclosed question paste must exit 0 cleanly:\n{shown}"
    );
    assert!(
        shown.contains("input closed: question dismissed"),
        "closed TTY must dismiss question instead of submitting unclosed paste:\n{shown}"
    );
    assert!(
        shown.contains("Incomplete paste question dismissed."),
        "turn must finish after dismissing parked question:\n{shown}"
    );
    let bodies = service.request_bodies().await;
    assert_eq!(
        bodies.len(),
        2,
        "expected question request and final response after dismissal"
    );
    let follow_up = parse_body(&bodies[1]);
    assert!(
        !e2e::scripted::body_text_contains(&follow_up, "partial-paste-answer"),
        "unclosed paste must not be submitted as question answer: {}",
        bodies[1]
    );
}

/// Completed bracketed pastes on a TTY before EOF still submit their answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_completed_tty_paste_before_eof_submits_answers() {
    let layout = Layout::new();
    let bash_call = serde_json::json!({
        "command": "touch completed-paste-approved.txt && printf completed-ran"
    });
    let question = serde_json::json!({ "questions": [
        { "question": "Confirm paste answer?", "header": "Confirm", "options": [
            { "label": "alpha", "description": "Option alpha." },
            { "label": "beta", "description": "Option beta." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", bash_call), ("AskUserQuestion", question)],
        "Completed paste turn finished.",
    )
    .await
    .expect("start scripted completed-paste provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Approve then answer with paste\r")
        .expect("send initial prompt");
    let parked = run.wait_for_after("⏸ ", initial_idle, TEST_TIMEOUT);
    let choices = run.wait_for_after(" — [", parked, TEST_TIMEOUT);
    run.send(b"\x1b[200~o\x1b[201~\n")
        .expect("send completed paste approval");
    let _asked = run.wait_for_after("[1]-[2] or free text", choices, TEST_TIMEOUT);
    run.send(b"\x1b[200~completed-paste-answer\x1b[201~\n")
        .expect("send completed paste question answer");
    run.send(&[0x04]).expect("send TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "completed TTY paste before EOF must exit 0:\n{shown}"
    );
    assert!(
        layout.cwd.join("completed-paste-approved.txt").exists(),
        "completed paste `o` must approve and run bash:\n{shown}"
    );
    assert!(
        shown.contains("Completed paste turn finished."),
        "turn must complete after completed paste answers:\n{shown}"
    );
    let bodies = service.request_bodies().await;
    assert_eq!(
        bodies.len(),
        3,
        "expected bash request, question request, and final response"
    );
    let answer_request = parse_body(&bodies[2]);
    assert!(
        e2e::scripted::body_text_contains(&answer_request, "completed-paste-answer"),
        "completed paste answer must reach the model: {}",
        bodies[2]
    );
}

/// Non-TTY pipes keep flushing an unterminated bracketed paste on EOF.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_pipe_flushes_open_paste_on_eof() {
    let pipe_layout = Layout::new();
    let pipe_service = ScriptedAnthropicService::text("Piped paste finished.")
        .await
        .expect("start scripted piped-paste provider");
    let pipe_output = run_pipe(
        &pipe_layout.cwd,
        &pipe_layout.home,
        &pipe_layout.sessions,
        &pipe_layout.state,
        pipe_service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
        b"\x1b[200~piped open paste\n",
    )
    .expect("run plain pipe with open paste");
    let pipe_screen = format!(
        "{}{}",
        String::from_utf8_lossy(&pipe_output.stdout),
        String::from_utf8_lossy(&pipe_output.stderr)
    );
    assert!(
        pipe_output.status.success(),
        "non-TTY pipe with open paste at EOF must succeed:\n{pipe_screen}"
    );
    assert!(
        pipe_screen.contains("Piped paste finished."),
        "non-TTY pipe must flush open paste on EOF:\n{pipe_screen}"
    );
    let pipe_bodies = pipe_service.request_bodies().await;
    assert_eq!(pipe_bodies.len(), 1, "expected one piped turn request");
    let pipe_request = parse_body(&pipe_bodies[0]);
    assert!(
        user_text_contains(&pipe_request, "piped open paste"),
        "non-TTY pipe must keep flushing unclosed paste on EOF: {}",
        pipe_bodies[0]
    );
}

/// Closing TTY input while a second bracketed paste started on the same line
/// as a completed paste is still open must discard the unfinished paste and
/// deny a parked `AllowOnce` approval rather than running a later `o` line.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closed_tty_second_incomplete_paste_on_same_line_does_not_approve_tool() {
    let layout = Layout::new();
    let bash_call = serde_json::json!({
        "command": "touch second-incomplete-paste-should-not-run.txt && printf should-not-run"
    });
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", bash_call)],
        "Second incomplete paste approval denied.",
    )
    .await
    .expect("start scripted second-incomplete-paste approval provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Run bash with second incomplete paste\r")
        .expect("send initial prompt");
    let parked = run.wait_for_after("⏸ ", initial_idle, TEST_TIMEOUT);
    let _choices = run.wait_for_after(" — [", parked, TEST_TIMEOUT);

    run.send(b"\x1b[200~A\x1b[201~\x1b[200~B\no\n")
        .expect("send completed then unclosed bracketed paste");
    run.send(&[0x04]).expect("send TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "closed TTY after second unclosed paste must exit 0 cleanly:\n{shown}"
    );
    assert!(
        !layout
            .cwd
            .join("second-incomplete-paste-should-not-run.txt")
            .exists(),
        "TTY EOF must not let a second unclosed paste approve bash:\n{shown}"
    );
    assert!(
        !shown.contains("approved once"),
        "closed TTY must never auto-approve:\n{shown}"
    );
    let denied_note = format!(
        "input closed: {} denied",
        core_types::tool_names::CoreTool::Bash.wire()
    );
    assert!(
        shown.contains(&denied_note),
        "closed TTY must record denied approval:\n{shown}"
    );
    assert!(
        shown.contains("Second incomplete paste approval denied."),
        "turn must finish after denying parked approval:\n{shown}"
    );
    assert_eq!(
        service.request_bodies().await.len(),
        2,
        "expected bash request and final response after denial"
    );
}

/// Closing TTY input while a second bracketed paste started on the same line
/// as a completed paste is still open must dismiss a parked `AskUserQuestion`
/// rather than submitting partial text from the line.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closed_tty_second_incomplete_paste_on_same_line_does_not_answer_question() {
    let layout = Layout::new();
    let question = serde_json::json!({ "questions": [
        { "question": "Which branch should be tagged?", "header": "Tag", "options": [
            { "label": "alpha", "description": "Option alpha." },
            { "label": "beta", "description": "Option beta." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(
        &[("AskUserQuestion", question)],
        "Second incomplete paste question dismissed.",
    )
    .await
    .expect("start scripted second-incomplete-paste question provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Ask me a question with second incomplete paste\r")
        .expect("send initial prompt");
    let _asked = run.wait_for_after("[1]-[2] or free text", initial_idle, TEST_TIMEOUT);

    run.send(b"\x1b[200~first-part\x1b[201~\x1b[200~second-unclosed\n")
        .expect("send completed then unclosed bracketed paste");
    run.send(&[0x04]).expect("send TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "closed TTY after second unclosed question paste must exit 0 cleanly:\n{shown}"
    );
    assert!(
        shown.contains("input closed: question dismissed"),
        "closed TTY must dismiss question instead of submitting second unclosed paste:\n{shown}"
    );
    assert!(
        shown.contains("Second incomplete paste question dismissed."),
        "turn must finish after dismissing parked question:\n{shown}"
    );
    let bodies = service.request_bodies().await;
    assert_eq!(
        bodies.len(),
        2,
        "expected question request and final response after dismissal"
    );
    let follow_up = parse_body(&bodies[1]);
    assert!(
        !e2e::scripted::body_text_contains(&follow_up, "first-part")
            && !e2e::scripted::body_text_contains(&follow_up, "second-unclosed"),
        "second unclosed paste must not be submitted as question answer: {}",
        bodies[1]
    );
}

/// Typing `o` on a real PTY without Enter and then closing with double Ctrl-D
/// must discard the unterminated fragment, deny the parked approval without
/// running the tool or persisting any lasting allow, and exit 0 cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closing_tty_unterminated_o_double_ctrl_d_denies_without_running_or_lasting_allow() {
    let layout = Layout::new();
    let git = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&layout.cwd)
        .status()
        .expect("git init");
    assert!(git.success(), "workspace git init must succeed");
    let settings = layout.cwd.join(".zo").join("settings.local.json");
    fs::create_dir_all(settings.parent().expect(".zo dir")).expect("create .zo dir");
    let before = "{\"permissions\":{\"allow\":[]}}\n";
    fs::write(&settings, before).expect("seed local settings");

    let bash_call = serde_json::json!({
        "command": "touch unterminated-o-should-not-run.txt && printf should-not-run"
    });
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", bash_call)],
        "Unterminated o denied.",
    )
    .await
    .expect("start scripted unterminated-o provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Run bash without Enter\r")
        .expect("send initial prompt");
    let parked = run.wait_for_after("⏸ ", initial_idle, TEST_TIMEOUT);
    let choices = run.wait_for_after("[o] Allow once  [n] Deny", parked, TEST_TIMEOUT);

    run.send(b"o").expect("send unterminated o");
    let _echoed = run.wait_for_after("o", choices, TEST_TIMEOUT);
    run.send(&[0x04]).expect("send first Ctrl-D");
    run.send(&[0x04]).expect("send second Ctrl-D");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "unterminated TTY o followed by double Ctrl-D must exit 0:\n{shown}"
    );
    assert!(
        !layout.cwd.join("unterminated-o-should-not-run.txt").exists(),
        "unterminated TTY o must not approve or run bash:\n{shown}"
    );
    assert_eq!(
        fs::read_to_string(&settings).expect("read local settings"),
        before,
        "unterminated TTY input must not persist any lasting allow:\n{shown}"
    );
    assert!(
        !shown.contains("approved once"),
        "closed TTY must never auto-approve:\n{shown}"
    );
    let denied_note = format!(
        "input closed: {} denied",
        core_types::tool_names::CoreTool::Bash.wire()
    );
    assert!(shown.contains(&denied_note), "{shown}");
    assert!(shown.contains("Unterminated o denied."), "{shown}");
    assert_eq!(service.request_bodies().await.len(), 2);
}

/// An unterminated bracketed paste on a real PTY without Enter followed by
/// double Ctrl-D must dismiss a parked `AskUserQuestion` without sending the
/// partial answer to the provider, and exit 0 cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closing_tty_unterminated_paste_double_ctrl_d_dismisses_question_without_sending_answer() {
    let layout = Layout::new();
    let question = serde_json::json!({ "questions": [
        { "question": "Which release label?", "header": "Release", "options": [
            { "label": "alpha", "description": "Alpha label." },
            { "label": "beta", "description": "Beta label." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(
        &[("AskUserQuestion", question)],
        "Unterminated paste question dismissed.",
    )
    .await
    .expect("start scripted unterminated-paste provider");

    let mut run = pty(
        &layout,
        service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Ask without Enter\r")
        .expect("send initial prompt");
    let asked = run.wait_for_after("[1]-[2] or free text", initial_idle, TEST_TIMEOUT);

    run.send(b"\x1b[200~unterminated-paste-answer")
        .expect("send unterminated bracketed paste");
    let _echoed = run.wait_for_after("unterminated-paste-answer", asked, TEST_TIMEOUT);
    run.send(&[0x04]).expect("send first Ctrl-D");
    run.send(&[0x04]).expect("send second Ctrl-D");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(
        code,
        Some(0),
        "unterminated TTY paste followed by double Ctrl-D must exit 0:\n{shown}"
    );
    assert!(
        shown.contains("input closed: question dismissed"),
        "closed TTY must dismiss question instead of submitting partial paste:\n{shown}"
    );
    assert!(
        shown.contains("Unterminated paste question dismissed."),
        "{shown}"
    );
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2);
    let follow_up = parse_body(&bodies[1]);
    assert!(
        !e2e::scripted::body_text_contains(&follow_up, "unterminated-paste-answer"),
        "unterminated paste must not reach the provider: {}",
        bodies[1]
    );
}

/// Contrast: an Enter-confirmed TTY `o` before EOF approves and runs the tool,
/// while an explicit piped `n` denies the tool without unattended approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closing_tty_enter_confirmed_answer_before_eof_succeeds_and_pipe_n_denies() {
    let tty_layout = Layout::new();
    let tty_bash = serde_json::json!({
        "command": "touch enter-confirmed-approved.txt && printf enter-ran"
    });
    let tty_service = ScriptedAnthropicService::tool_calls(
        &[("bash", tty_bash)],
        "Enter confirmed finished.",
    )
    .await
    .expect("start scripted enter-confirmed provider");

    let mut run = pty(
        &tty_layout,
        tty_service.base_url(),
        &["--plain", "--permission-mode", "workspace-write"],
    );
    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Run bash with Enter\r")
        .expect("send initial prompt");
    let parked = run.wait_for_after("⏸ ", initial_idle, TEST_TIMEOUT);
    let _choices = run.wait_for_after("[o] Allow once  [n] Deny", parked, TEST_TIMEOUT);
    run.send(b"o\r").expect("send Enter-confirmed allow once");
    run.send(&[0x04]).expect("send trailing TTY EOF");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);
    assert_eq!(code, Some(0), "Enter-confirmed answer + EOF must exit 0:\n{shown}");
    assert!(
        tty_layout.cwd.join("enter-confirmed-approved.txt").exists(),
        "Enter-confirmed o must approve and run bash:\n{shown}"
    );
    assert!(shown.contains("Enter confirmed finished."), "{shown}");

    let pipe_layout = Layout::new();
    let pipe_bash = serde_json::json!({
        "command": "touch pipe-n-should-not-run.txt && printf pipe-n-ran"
    });
    let pipe_service = ScriptedAnthropicService::tool_calls(
        &[("bash", pipe_bash)],
        "Pipe explicit deny finished.",
    )
    .await
    .expect("start scripted pipe-deny provider");
    let pipe_output = run_pipe(
        &pipe_layout.cwd,
        &pipe_layout.home,
        &pipe_layout.sessions,
        &pipe_layout.state,
        pipe_service.base_url(),
        &["--plain", "--stdin-lines", "--permission-mode", "workspace-write"],
        b"Run bash then deny\nn\n",
    )
    .expect("run plain pipe with explicit n");
    let pipe_screen = format!(
        "{}{}",
        String::from_utf8_lossy(&pipe_output.stdout),
        String::from_utf8_lossy(&pipe_output.stderr)
    );
    assert!(pipe_output.status.success(), "{pipe_screen}");
    assert!(
        !pipe_layout.cwd.join("pipe-n-should-not-run.txt").exists(),
        "explicit piped n must deny bash:\n{pipe_screen}"
    );
    assert!(
        !pipe_screen.contains("approved once"),
        "explicit piped n must not fall back to unattended approval:\n{pipe_screen}"
    );
    assert!(pipe_screen.contains("Pipe explicit deny finished."), "{pipe_screen}");
}

async fn wait_for_prompt_frame(
    subscriber: &mut Client,
    kind: &str,
    deadline: tokio::time::Instant,
) -> u64 {
    use zerocode_harness::Incoming;

    loop {
        let incoming = tokio::time::timeout_at(deadline, subscriber.next_incoming())
            .await
            .expect("prompt frame within timeout")
            .expect("read frame")
            .expect("stream open");
        if let Incoming::Frame(frame) = incoming {
            if frame["type"] == kind {
                return frame["prompt_id"].as_u64().expect("prompt_id");
            }
        }
    }
}

/// Contrast: with an open plain PTY and no TTY input, answering solely over
/// the real IDE events channel approves the tool, allows a follow-up question,
/// and rejects a late duplicate response for the retired prompt ID.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plain_closing_normal_ide_only_answer_runs_tool_and_allows_followup_question() {
    use zerocode_harness::{HarnessError, ServeErrorKind};

    let layout = Layout::new();
    let bash_call = serde_json::json!({
        "command": "touch ide-only-approved.txt && printf ide-only-ran"
    });
    let question = serde_json::json!({ "questions": [
        { "question": "Follow-up after IDE approval?", "header": "Followup", "options": [
            { "label": "alpha", "description": "Option alpha." },
            { "label": "beta", "description": "Option beta." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(
        &[("bash", bash_call), ("AskUserQuestion", question)],
        "IDE only turn finished.",
    )
    .await
    .expect("start scripted ide-only provider");

    let addr_file = layout.root.path().join("plain-closing-ide.addr");
    let addr_text = addr_file.to_string_lossy().into_owned();
    let token = "plain-closing-ide-token";
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--plain", "--events-bind", "127.0.0.1:0", "--permission-mode", "workspace-write"],
        &[("ZO_EVENTS_ADDR_FILE", &addr_text), ("ZO_SERVE_TOKEN", token)],
    )
    .expect("spawn plain PTY with events channel");

    let mut subscriber = connect_to_addr_file(&addr_file, token).await;
    let info = subscriber.call(method::INFO, serde_json::json!({})).await.expect("session.info");
    let session_id = info["id"].as_str().expect("session id").to_string();
    subscriber.subscribe(&session_id, true).await.expect("subscribe events");
    let mut answerer = connect_to_addr_file(&addr_file, token).await;

    let initial_idle = run.wait_for("❯ ", TEST_TIMEOUT);
    run.send(b"Approve via IDE then answer question\r").expect("send initial prompt");

    let deadline = tokio::time::Instant::now() + TEST_TIMEOUT;
    let perm_id = wait_for_prompt_frame(&mut subscriber, "permission_prompt", deadline).await;
    answerer.respond_to_permission(perm_id, "allow_once").await.expect("IDE allow_once");

    let question_id =
        wait_for_prompt_frame(&mut subscriber, "user_question_prompt", deadline).await;
    let late = answerer.respond_to_permission(perm_id, "deny").await;
    assert!(
        matches!(late, Err(HarnessError::Rpc { kind: ServeErrorKind::NoSuchSession, .. })),
        "late duplicate permission response must be rejected, got {late:?}"
    );
    answerer
        .call(
            zo_ide::ide::channel::wire::method::QUESTION_RESPOND,
            serde_json::json!({ "prompt_id": question_id, "answers": ["beta"] }),
        )
        .await
        .expect("IDE question.respond");

    let _done = run.wait_for_after("IDE only turn finished.", initial_idle, TEST_TIMEOUT);
    run.send(b"/exit\r").expect("send /exit");
    let code = run.exit_code(TEST_TIMEOUT);
    let output = run.finish();
    let shown = String::from_utf8_lossy(&output);

    assert_eq!(code, Some(0), "IDE-only turn must exit 0:\n{shown}");
    assert!(layout.cwd.join("ide-only-approved.txt").exists(), "IDE allow_once must run bash:\n{shown}");
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 3);
    assert!(
        e2e::scripted::body_text_contains(&parse_body(&bodies[2]), "beta"),
        "IDE question answer must reach the provider: {}",
        bodies[2]
    );
}
