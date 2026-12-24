//! stdin 단일 소유자 — cooked-mode 줄 읽기와 붙여넣기 봉투 누적.
//!
//! IDE 는 여러 줄 프롬프트를 `ESC[200~ … ESC[201~` 로 감싸 보낸다. tty 의
//! 정규 모드는 줄마다 따로 넘기므로, 시작 마커부터 끝 마커까지의 줄을 하나의
//! 제출로 다시 합쳐야 여러 줄 붙여넣기가 N 턴이 아니라 한 턴이 된다.
//! 사용자 텍스트 안의 ESC 는 IDE 가 `␛` 로 바꿔 보내므로 마커는 모호하지 않다.

use std::io::{self, BufRead, Seek};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::slash::Slash;

pub const PASTE_START: &str = "\u{1b}[200~";
pub const PASTE_END: &str = "\u{1b}[201~";

/// One-shot signal telling the stdin pump that a possible exit submission did
/// not terminate the session and reading must continue. Dropping this handle
/// without calling [`Self::allow_next`] wakes the pump so it stops reading.
#[derive(Debug)]
pub struct ContinueReading(oneshot::Sender<()>);

impl ContinueReading {
    /// Resume reading subsequent stdin input after a non-exiting candidate.
    pub fn allow_next(self) {
        let _ = self.0.send(());
    }

    #[cfg(test)]
    pub(super) fn pair() -> (Self, oneshot::Receiver<()>) {
        let (tx, rx) = oneshot::channel();
        (Self(tx), rx)
    }
}

/// stdin 에서 온 한 사건.
#[derive(Debug)]
pub enum InputEvent {
    /// 완성된 제출(단일 줄, 또는 붙여넣기 봉투를 합친 여러 줄).
    ///
    /// 가능한 종료 제출에만 일회성 계속읽기 신호가 붙는다. 일반 입력은 `None`
    /// 이라 왕복 없이 바로 다음 줄을 읽는다.
    Submit {
        text: String,
        continue_reading: Option<ContinueReading>,
    },
    /// Ctrl-D / 파이프 종료.
    Eof,
}

impl InputEvent {
    /// 일반 제출 사건(왕복 신호 없음)을 만든다.
    #[must_use]
    pub fn submit(text: String) -> Self {
        Self::Submit {
            text,
            continue_reading: None,
        }
    }
}

/// 붙여넣기 봉투를 줄 단위 입력에서 되살리는 누적기.
#[derive(Debug, Default)]
pub struct PasteAccumulator {
    open: Option<String>,
}

impl PasteAccumulator {
    /// 개행이 벗겨진 줄 하나를 먹이고, 제출이 완성되면 돌려준다.
    pub fn push_line(&mut self, raw: &str) -> Option<String> {
        let (mut buffer, mut in_paste) = if let Some(mut open) = self.open.take() {
            open.push('\n');
            (open, true)
        } else {
            if !raw.contains(PASTE_START) {
                return Some(raw.to_string());
            }
            (String::new(), false)
        };

        let mut rest = raw;
        loop {
            if in_paste {
                let Some((inside, after)) = rest.split_once(PASTE_END) else {
                    buffer.push_str(rest);
                    self.open = Some(buffer);
                    return None;
                };
                buffer.push_str(inside);
                rest = after;
                in_paste = false;
            } else {
                let Some((before, after)) = rest.split_once(PASTE_START) else {
                    buffer.push_str(rest);
                    return Some(buffer);
                };
                buffer.push_str(before);
                rest = after;
                in_paste = true;
            }
        }
    }

    /// EOF 시 열린 봉투가 있으면 그대로 제출로 만든다.
    pub fn flush(&mut self) -> Option<String> {
        self.open.take().filter(|text| !text.trim().is_empty())
    }
}

/// `text` with every bracketed-paste envelope opened, the last one also when
/// nothing closes it.
#[must_use]
pub fn without_paste_marks(text: &str) -> String {
    let mut paste = PasteAccumulator::default();
    let mut lines: Vec<String> = text.lines().filter_map(|line| paste.push_line(line)).collect();
    lines.extend(paste.flush());
    lines.join("\n")
}

/// 완성된 제출이 유휴 `handle_slash` 또는 턴 중 종료 분기에서 세션 종료를
/// 일으킬 수 있는 후보인가.
///
/// 일반 입력·`//exit`·본문 안에 `/exit` 가 섞인 붙여넣기에는 `false` 를 돌려
/// 왕복 없이 바로 다음 줄을 읽고, `Slash::from_word` 가 `Slash::Exit` 로
/// 판정하는 슬래시 제출에만 일회성 계속읽기 신호를 붙인다.
fn is_exit_candidate(submit: &str) -> bool {
    let trimmed = submit.trim();
    let Some(command) = trimmed.strip_prefix('/') else {
        return false;
    };
    if command.starts_with('/') {
        return false;
    }
    let name = command
        .split_once(char::is_whitespace)
        .map_or(command, |(name, _)| name);
    Slash::from_word(name) == Some(Slash::Exit)
}

trait LineSource {
    fn next_line(&mut self, buf: &mut String) -> io::Result<usize>;

    fn rewind_unread(&mut self) {}
}

struct BufferedLineSource<'a, R>(&'a mut R);

impl<R: BufRead> LineSource for BufferedLineSource<'_, R> {
    fn next_line(&mut self, buf: &mut String) -> io::Result<usize> {
        self.0.read_line(buf)
    }
}

struct SeekableFileLineSource {
    buffered: io::BufReader<std::fs::File>,
}

impl LineSource for SeekableFileLineSource {
    fn next_line(&mut self, buf: &mut String) -> io::Result<usize> {
        self.buffered.read_line(buf)
    }

    fn rewind_unread(&mut self) {
        let unread = self.buffered.buffer().len();
        if unread > 0 {
            self.buffered.consume(unread);
            if let Ok(offset) = i64::try_from(unread) {
                let _ = self.buffered.get_mut().seek(io::SeekFrom::Current(-offset));
            }
        }
    }
}

struct UnbufferedLineSource<'a, R> {
    reader: &'a mut R,
    raw_bytes: Vec<u8>,
}

impl<R: io::Read> LineSource for UnbufferedLineSource<'_, R> {
    fn next_line(&mut self, buf: &mut String) -> io::Result<usize> {
        self.raw_bytes.clear();
        let mut byte = [0u8; 1];
        loop {
            match self.reader.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    self.raw_bytes.push(byte[0]);
                    if byte[0] == b'\n' {
                        break;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        if self.raw_bytes.is_empty() {
            return Ok(0);
        }
        let line = std::str::from_utf8(&self.raw_bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        buf.push_str(line);
        Ok(self.raw_bytes.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenPasteOnEof {
    /// Non-TTY pipes and files keep flushing an unterminated paste on EOF.
    Flush,
    /// Real TTYs discard an unterminated paste or trailing fragment on EOF so
    /// closing the terminal never submits unfinished input into an approval or
    /// question.
    Discard,
}

fn pump_lines(
    source: &mut impl LineSource,
    tx: &mpsc::Sender<InputEvent>,
    on_eof: OpenPasteOnEof,
) {
    let mut paste = PasteAccumulator::default();
    let mut raw = String::new();
    loop {
        raw.clear();
        match source.next_line(&mut raw) {
            Ok(0) | Err(_) => {
                match on_eof {
                    OpenPasteOnEof::Flush => {
                        if let Some(submit) = paste.flush() {
                            let _ = tx.blocking_send(InputEvent::submit(submit));
                        }
                    }
                    OpenPasteOnEof::Discard => {}
                }
                let _ = tx.blocking_send(InputEvent::Eof);
                return;
            }
            Ok(_) => {
                if on_eof == OpenPasteOnEof::Discard && !raw.ends_with('\n') {
                    let _ = tx.blocking_send(InputEvent::Eof);
                    return;
                }
                let line = raw.strip_suffix('\n').unwrap_or(&raw).trim_end_matches('\r');
                if let Some(submit) = paste.push_line(line) {
                    if is_exit_candidate(&submit) {
                        source.rewind_unread();
                        let (continue_tx, continue_rx) = oneshot::channel();
                        let event = InputEvent::Submit {
                            text: submit,
                            continue_reading: Some(ContinueReading(continue_tx)),
                        };
                        if tx.blocking_send(event).is_err() {
                            return;
                        }
                        if continue_rx.blocking_recv().is_err() {
                            return;
                        }
                    } else if tx.blocking_send(InputEvent::submit(submit)).is_err() {
                        source.rewind_unread();
                        return;
                    }
                }
            }
        }
    }
}

/// 실제 TTY `reader` 에서 줄을 동기식으로 읽어 `tx` 로 보내고 EOF 시 미완성 붙여넣기는 버린다.
fn pump_tty_reader(reader: &mut impl BufRead, tx: &mpsc::Sender<InputEvent>) {
    let mut source = BufferedLineSource(reader);
    pump_lines(&mut source, tx, OpenPasteOnEof::Discard);
}

/// `reader` 에서 줄을 동기식으로 읽어 `tx` 로 사건을 보낸다.
#[cfg(test)]
fn pump_reader(reader: &mut impl BufRead, tx: &mpsc::Sender<InputEvent>) {
    let mut source = BufferedLineSource(reader);
    pump_lines(&mut source, tx, OpenPasteOnEof::Flush);
}

/// 선행 버퍼 없이 줄 끝(`\n`)까지만 읽어 `tx` 로 사건을 보낸다.
fn pump_unbuffered(reader: &mut impl io::Read, tx: &mpsc::Sender<InputEvent>) {
    let mut source = UnbufferedLineSource {
        reader,
        raw_bytes: Vec::new(),
    };
    pump_lines(&mut source, tx, OpenPasteOnEof::Flush);
}

#[cfg(windows)]
fn is_seekable_file(file: &mut std::fs::File) -> bool {
    // Windows: `Metadata::is_file()` and `stream_position()` both accept an
    // anonymous pipe, so `GetFileType == FILE_TYPE_DISK` is required to keep
    // pipes on the unbuffered path. winapi-util wraps the call safely
    // (the workspace forbids `unsafe`).
    winapi_util::file::typ(&*file).is_ok_and(|t| t.is_disk())
        && file.metadata().is_ok_and(|meta| meta.is_file())
        && file.stream_position().is_ok()
}

#[cfg(not(windows))]
fn is_seekable_file(file: &mut std::fs::File) -> bool {
    file.metadata().is_ok_and(|meta| meta.is_file()) && file.stream_position().is_ok()
}

enum StdinSource {
    Tty,
    Seekable(SeekableFileLineSource),
    Unbuffered(std::fs::File),
}

#[cfg(unix)]
fn clone_unbuffered_stdin(stdin: &io::Stdin) -> io::Result<std::fs::File> {
    use std::os::fd::AsFd as _;

    stdin
        .as_fd()
        .try_clone_to_owned()
        .map(std::fs::File::from)
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("failed to clone non-TTY stdin for unbuffered reading: {error}"),
            )
        })
}

#[cfg(windows)]
fn clone_unbuffered_stdin(stdin: &io::Stdin) -> io::Result<std::fs::File> {
    use std::os::windows::io::AsHandle as _;

    stdin
        .as_handle()
        .try_clone_to_owned()
        .map(std::fs::File::from)
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("failed to clone non-TTY stdin for unbuffered reading: {error}"),
            )
        })
}

#[cfg(not(any(unix, windows)))]
fn clone_unbuffered_stdin(_stdin: &io::Stdin) -> io::Result<std::fs::File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unbuffered non-TTY stdin handle cloning is unsupported on this platform",
    ))
}

fn prepare_stdin_source<F>(is_tty: bool, clone_non_tty: F) -> io::Result<StdinSource>
where
    F: FnOnce() -> io::Result<std::fs::File>,
{
    if is_tty {
        return Ok(StdinSource::Tty);
    }
    let mut file = clone_non_tty()?;
    if is_seekable_file(&mut file) {
        Ok(StdinSource::Seekable(SeekableFileLineSource {
            buffered: io::BufReader::new(file),
        }))
    } else {
        Ok(StdinSource::Unbuffered(file))
    }
}

/// How long stdin may stay open without a word before [`stdin_to_its_end`]
/// says that it waits.
const SAID_AFTER: Duration = Duration::from_secs(1);

/// All of stdin as text, read to its end.
pub fn read_whole_stdin() -> io::Result<String> {
    String::from_utf8(stdin_to_its_end()?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("cannot read stdin: {error}")))
}

/// [`read_whole_stdin`] for text that stands beside a prompt: one file in
/// another encoding must not keep a whole diff or log from the model, so each
/// byte that is not UTF-8 becomes `U+FFFD`.
pub fn read_text_beside_a_prompt() -> io::Result<String> {
    Ok(String::from_utf8_lossy(&stdin_to_its_end()?).into_owned())
}

/// A caller that leaves its end of the pipe open is told on stderr what the
/// run waits for: from outside, that wait looks like a zo that hangs.
fn stdin_to_its_end() -> io::Result<Vec<u8>> {
    let (ended, waiting) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if waiting.recv_timeout(SAID_AFTER) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("zo: reading stdin until it closes (`< /dev/null` when nothing is to be read; with no prompt named, `--stdin-lines` runs each line as it comes)");
        }
    });
    let mut bytes = Vec::new();
    let read = io::Read::read_to_end(&mut io::stdin(), &mut bytes);
    drop(ended);
    read.map_err(|error| io::Error::new(error.kind(), format!("cannot read stdin: {error}")))?;
    Ok(bytes)
}

/// 루프의 유일한 stdin 독자 스레드를 띄운다.
///
/// `tokio::io::stdin` 은 내부 blocking 풀 읽기를 취소할 수 없어 열린 터미널에서
/// 런타임 종료를 붙잡는다. 전용 `std::thread` 를 분리해 두고 join 하지 않아야
/// `/exit` 뒤 추가 입력이나 EOF 없이 정상 종료할 수 있다.
///
/// 터미널(Unix canonical TTY · Windows 콘솔)은 `stdin.lock()` 으로 줄 단위
/// 읽기와 콘솔 유니코드를 유지하며 EOF 시 미완성 붙여넣기를 제출하지 않는다.
/// 파이프는 읽기 전에 OS 핸들을 복제해 선행 버퍼 없이 `\n` 까지만 읽어
/// `/exit` 뒤 다음 프로그램의 입력을 먹지 않으며, 복제할 수 없으면 한 바이트도
/// 읽기 전에 오류로 실패한다. 탐색 가능한 일반 파일은 버퍼링해 읽되 조기 종료 시
/// 남은 바이트만큼 오프셋을 되돌린다.
pub fn spawn_stdin_pump(tx: mpsc::Sender<InputEvent>) -> io::Result<()> {
    let is_tty = tools::stdin_is_terminal();
    let source = prepare_stdin_source(is_tty, || clone_unbuffered_stdin(&io::stdin()))?;
    std::thread::Builder::new()
        .name("zo-plain-stdin".into())
        .spawn(move || match source {
            StdinSource::Tty => {
                let stdin = io::stdin();
                let mut locked = stdin.lock();
                pump_tty_reader(&mut locked, &tx);
            }
            StdinSource::Seekable(mut seekable) => {
                pump_lines(&mut seekable, &tx, OpenPasteOnEof::Flush);
            }
            StdinSource::Unbuffered(mut file) => {
                pump_unbuffered(&mut file, &tx);
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{self, BufReader, Read, Seek, Write};

    use tokio::sync::mpsc;

    use super::{
        is_seekable_file, prepare_stdin_source, pump_lines, pump_reader, pump_tty_reader,
        pump_unbuffered, ContinueReading, InputEvent, OpenPasteOnEof, PasteAccumulator,
        SeekableFileLineSource, StdinSource, PASTE_END, PASTE_START,
    };

    #[derive(Debug, PartialEq, Eq)]
    enum RecordedEvent {
        Submit(String),
        Eof,
    }

    struct FailAfterChunkReader {
        chunk: Option<Vec<u8>>,
    }

    impl Read for FailAfterChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(mut bytes) = self.chunk.take() {
                let count = bytes.len().min(buf.len());
                buf[..count].copy_from_slice(&bytes[..count]);
                if count < bytes.len() {
                    bytes.drain(..count);
                    self.chunk = Some(bytes);
                }
                return Ok(count);
            }
            Err(io::Error::other("simulated stdin error"))
        }
    }

    struct InterruptedReader<'a> {
        bytes: &'a [u8],
        pos: usize,
        interrupt_next: bool,
    }

    impl Read for InterruptedReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.interrupt_next {
                self.interrupt_next = false;
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            self.interrupt_next = true;
            if self.pos >= self.bytes.len() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.bytes[self.pos];
            self.pos += 1;
            Ok(1)
        }
    }

    fn drain_non_exit_events(mut rx: mpsc::Receiver<InputEvent>) -> Vec<RecordedEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                InputEvent::Submit {
                    text,
                    continue_reading,
                } => {
                    assert!(
                        continue_reading.is_none(),
                        "unexpected continue gate on non-exit submission: {text:?}"
                    );
                    events.push(RecordedEvent::Submit(text));
                }
                InputEvent::Eof => events.push(RecordedEvent::Eof),
            }
        }
        events
    }

    fn recv_submit(rx: &mut mpsc::Receiver<InputEvent>) -> (String, Option<ContinueReading>) {
        match rx.blocking_recv() {
            Some(InputEvent::Submit {
                text,
                continue_reading,
            }) => (text, continue_reading),
            other => panic!("expected Submit event, got {other:?}"),
        }
    }

    #[test]
    fn plain_line_passes_through() {
        let mut acc = PasteAccumulator::default();
        assert_eq!(acc.push_line("hello"), Some("hello".to_string()));
    }

    #[test]
    fn single_line_paste_strips_markers() {
        let mut acc = PasteAccumulator::default();
        let line = format!("{PASTE_START}fix it{PASTE_END}");
        assert_eq!(acc.push_line(&line), Some("fix it".to_string()));
    }

    #[test]
    fn multi_line_paste_becomes_one_submission() {
        let mut acc = PasteAccumulator::default();
        assert_eq!(acc.push_line(&format!("{PASTE_START}line one")), None);
        assert_eq!(acc.push_line("line two"), None);
        assert_eq!(
            acc.push_line(&format!("line three{PASTE_END}")),
            Some("line one\nline two\nline three".to_string())
        );
        assert_eq!(acc.push_line("after"), Some("after".to_string()));
    }

    #[test]
    fn eof_flushes_an_open_envelope() {
        let mut acc = PasteAccumulator::default();
        assert_eq!(acc.push_line(&format!("{PASTE_START}dangling")), None);
        assert_eq!(acc.flush(), Some("dangling".to_string()));
        assert_eq!(acc.flush(), None);
    }

    #[test]
    fn pump_reader_strips_crlf_accumulates_paste_and_sends_eof() {
        let input = format!("first\r\n{PASTE_START}alpha\r\nbeta{PASTE_END}\r\nlast");
        let mut cursor = io::Cursor::new(input.into_bytes());
        let (tx, rx) = mpsc::channel(16);
        pump_reader(&mut cursor, &tx);
        drop(tx);
        assert_eq!(
            drain_non_exit_events(rx),
            vec![
                RecordedEvent::Submit("first".to_string()),
                RecordedEvent::Submit("alpha\nbeta".to_string()),
                RecordedEvent::Submit("last".to_string()),
                RecordedEvent::Eof,
            ]
        );
    }

    #[test]
    fn pump_reader_flushes_open_paste_and_sends_eof_on_read_error() {
        let reader = FailAfterChunkReader {
            chunk: Some(format!("{PASTE_START}partial\n").into_bytes()),
        };
        let mut buffered = BufReader::new(reader);
        let (tx, rx) = mpsc::channel(16);
        pump_reader(&mut buffered, &tx);
        drop(tx);
        assert_eq!(
            drain_non_exit_events(rx),
            vec![
                RecordedEvent::Submit("partial".to_string()),
                RecordedEvent::Eof,
            ]
        );
    }

    #[test]
    fn pump_reader_stops_when_receiver_drops() {
        let (tx, mut rx) = mpsc::channel(1);
        let handle = std::thread::spawn(move || {
            let mut cursor = io::Cursor::new(b"one\ntwo\nthree\n".as_slice());
            pump_reader(&mut cursor, &tx);
        });
        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "one");
        assert!(gate.is_none());
        drop(rx);
        handle.join().expect("pump thread stops after receiver drop");
    }

    #[test]
    fn pump_unbuffered_stops_after_exit_and_preserves_trailing_bytes() {
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut cursor = io::Cursor::new(b"/exit\nnext\n".to_vec());
            pump_unbuffered(&mut cursor, &tx);
            cursor
        });
        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit");
        drop(gate.expect("bare /exit carries continue gate"));
        let cursor = handle.join().expect("pump thread stops on exit");
        assert!(rx.blocking_recv().is_none());
        let pos = usize::try_from(cursor.position()).expect("cursor position fits usize");
        assert_eq!(&cursor.into_inner()[pos..], b"next\n");
    }

    #[test]
    fn pump_unbuffered_recognizes_exit_alias_outer_whitespace_and_crlf() {
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut cursor = io::Cursor::new(b"  /quit \t\r\nnext\r\n".to_vec());
            pump_unbuffered(&mut cursor, &tx);
            cursor
        });
        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "  /quit \t");
        drop(gate.expect("/quit alias carries continue gate"));
        let cursor = handle.join().expect("pump thread stops on /quit");
        assert!(rx.blocking_recv().is_none());
        let pos = usize::try_from(cursor.position()).expect("cursor position fits usize");
        assert_eq!(&cursor.into_inner()[pos..], b"next\r\n");
    }

    #[test]
    fn pump_unbuffered_keeps_pasted_exit_and_non_bare_commands_reading() {
        let input = format!(
            "{PASTE_START}alpha\n/exit\nbeta{PASTE_END}\n\
             {PASTE_START}/exit\nmore{PASTE_END}\n\
             //exit\n\
             /exit later\n\
             /help\n\
             /exit\n\
             next\n"
        );
        let (tx, mut rx) = mpsc::channel(16);
        let handle = std::thread::spawn(move || {
            let mut cursor = io::Cursor::new(input.into_bytes());
            pump_unbuffered(&mut cursor, &tx);
            cursor
        });

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "alpha\n/exit\nbeta");
        assert!(gate.is_none());

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit\nmore");
        gate.expect("pasted /exit prefix carries continue gate")
            .allow_next();

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "//exit");
        assert!(gate.is_none());

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit later");
        gate.expect("/exit with arg carries continue gate")
            .allow_next();

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/help");
        assert!(gate.is_none());

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit");
        drop(gate.expect("bare /exit carries continue gate"));

        let cursor = handle.join().expect("pump thread stops on exit");
        assert!(rx.blocking_recv().is_none());
        let pos = usize::try_from(cursor.position()).expect("cursor position fits usize");
        assert_eq!(&cursor.into_inner()[pos..], b"next\n");
    }

    #[test]
    fn pump_unbuffered_on_open_os_pipe_exits_without_eof_and_leaves_next_bytes() {
        let (mut reader, mut writer) = io::pipe().expect("open pipe");
        writer.write_all(b"/exit\nnext\n").expect("write pipe");
        writer.flush().expect("flush pipe");

        let mut first = reader.try_clone().expect("clone pipe reader");
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            pump_unbuffered(&mut first, &tx);
        });
        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit");
        drop(gate.expect("bare /exit carries continue gate"));
        handle.join().expect("pipe pump thread stops on exit");
        assert!(rx.blocking_recv().is_none());

        drop(writer);
        let mut remaining = Vec::new();
        reader
            .read_to_end(&mut remaining)
            .expect("read remaining pipe bytes");
        assert_eq!(remaining, b"next\n");
    }

    #[test]
    fn pump_unbuffered_on_open_os_pipe_continues_when_exit_candidate_allowed_and_stops_on_real_exit() {
        let (mut reader, mut writer) = io::pipe().expect("open pipe");
        writer
            .write_all(b"/exit foo\nfollow up\n/quit bar\nnext\n")
            .expect("write pipe");
        writer.flush().expect("flush pipe");

        let mut first = reader.try_clone().expect("clone pipe reader");
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            pump_unbuffered(&mut first, &tx);
        });

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit foo");
        gate.expect("/exit foo carries continue gate").allow_next();

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "follow up");
        assert!(gate.is_none());

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/quit bar");
        drop(gate.expect("/quit bar carries continue gate"));

        handle.join().expect("pipe pump thread stops on real exit");
        assert!(rx.blocking_recv().is_none());

        drop(writer);
        let mut remaining = Vec::new();
        reader
            .read_to_end(&mut remaining)
            .expect("read remaining pipe bytes");
        assert_eq!(remaining, b"next\n");
    }

    #[test]
    fn seekable_file_source_rewinds_unread_bytes_on_exit() {
        let mut file = tempfile::tempfile().expect("create temp file");
        file.write_all(b"/exit\r\nnext\r\n").expect("write temp file");
        file.seek(io::SeekFrom::Start(0)).expect("rewind temp file");
        assert!(is_seekable_file(&mut file));

        let mut second = file.try_clone().expect("clone temp file");
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut source = SeekableFileLineSource {
                buffered: BufReader::new(file),
            };
            pump_lines(&mut source, &tx, OpenPasteOnEof::Flush);
        });

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit");
        let gate = gate.expect("bare /exit carries continue gate");

        let mut remaining = Vec::new();
        second
            .read_to_end(&mut remaining)
            .expect("read unread file bytes");
        assert_eq!(remaining, b"next\r\n");

        drop(gate);
        handle.join().expect("seekable pump thread stops on exit");
        assert!(rx.blocking_recv().is_none());
    }

    #[test]
    fn seekable_file_source_resumes_cleanly_when_exit_candidate_continues_and_rewinds_on_exit() {
        let mut file = tempfile::tempfile().expect("create temp file");
        file.write_all(b"/exit foo\r\nfollow up\r\n/quit bar\r\nnext\r\n")
            .expect("write temp file");
        file.seek(io::SeekFrom::Start(0)).expect("rewind temp file");

        let mut second = file.try_clone().expect("clone temp file");
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut source = SeekableFileLineSource {
                buffered: BufReader::new(file),
            };
            pump_lines(&mut source, &tx, OpenPasteOnEof::Flush);
        });

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit foo");
        gate.expect("/exit foo carries continue gate").allow_next();

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "follow up");
        assert!(gate.is_none());

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/quit bar");
        let gate = gate.expect("/quit bar carries continue gate");

        let mut remaining = Vec::new();
        second
            .read_to_end(&mut remaining)
            .expect("read unread file bytes");
        assert_eq!(remaining, b"next\r\n");

        drop(gate);
        handle.join().expect("seekable pump thread stops on real exit");
        assert!(rx.blocking_recv().is_none());
    }

    #[test]
    fn pump_unbuffered_wakes_and_stops_if_receiver_drops_before_handling_candidate() {
        let (mut reader, mut writer) = io::pipe().expect("open pipe");
        writer.write_all(b"/exit\nnext\n").expect("write pipe");
        writer.flush().expect("flush pipe");

        let mut first = reader.try_clone().expect("clone pipe reader");
        let (tx, rx) = mpsc::channel(1);
        let handle = std::thread::spawn(move || {
            pump_unbuffered(&mut first, &tx);
        });

        drop(rx);
        handle
            .join()
            .expect("pump thread wakes and stops when receiver drops");

        drop(writer);
        let mut remaining = Vec::new();
        reader
            .read_to_end(&mut remaining)
            .expect("read remaining pipe bytes");
        assert_eq!(remaining, b"next\n");
    }

    #[test]
    fn pump_unbuffered_handles_utf8_and_interrupted_reads() {
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut reader = InterruptedReader {
                bytes: "안녕\n/exit\n다음\n".as_bytes(),
                pos: 0,
                interrupt_next: true,
            };
            pump_unbuffered(&mut reader, &tx);
            reader
        });
        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "안녕");
        assert!(gate.is_none());

        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit");
        drop(gate.expect("bare /exit carries continue gate"));

        let reader = handle.join().expect("pump thread stops on exit");
        assert!(rx.blocking_recv().is_none());
        assert_eq!(&reader.bytes[reader.pos..], "다음\n".as_bytes());
    }

    #[test]
    fn pump_unbuffered_flushes_open_paste_and_sends_eof_on_read_error() {
        let mut reader = FailAfterChunkReader {
            chunk: Some(format!("{PASTE_START}partial\n").into_bytes()),
        };
        let (tx, rx) = mpsc::channel(8);
        pump_unbuffered(&mut reader, &tx);
        drop(tx);
        assert_eq!(
            drain_non_exit_events(rx),
            vec![
                RecordedEvent::Submit("partial".to_string()),
                RecordedEvent::Eof,
            ]
        );
    }

    #[test]
    fn pump_tty_reader_discards_unclosed_paste_on_eof_and_read_error() {
        let mut eof_cursor = io::Cursor::new(format!("{PASTE_START}o\n").into_bytes());
        let (tx, rx) = mpsc::channel(8);
        pump_tty_reader(&mut eof_cursor, &tx);
        drop(tx);
        assert_eq!(drain_non_exit_events(rx), vec![RecordedEvent::Eof]);

        let mut error_reader = BufReader::new(FailAfterChunkReader {
            chunk: Some(format!("{PASTE_START}partial\n").into_bytes()),
        });
        let (tx, rx) = mpsc::channel(8);
        pump_tty_reader(&mut error_reader, &tx);
        drop(tx);
        assert_eq!(drain_non_exit_events(rx), vec![RecordedEvent::Eof]);

        let mixed = format!(
            "before\n{PASTE_START}done{PASTE_END}\n{PASTE_START}unclosed\n"
        );
        let mut mixed_cursor = io::Cursor::new(mixed.into_bytes());
        let (tx, rx) = mpsc::channel(8);
        pump_tty_reader(&mut mixed_cursor, &tx);
        drop(tx);
        assert_eq!(
            drain_non_exit_events(rx),
            vec![
                RecordedEvent::Submit("before".to_string()),
                RecordedEvent::Submit("done".to_string()),
                RecordedEvent::Eof,
            ]
        );
    }

    #[test]
    fn prepare_stdin_source_fails_before_reading_and_preserves_pipe_bytes_when_clone_fails() {
        let (mut reader, mut writer) = io::pipe().expect("open pipe");
        writer.write_all(b"/exit\nnext\n").expect("write pipe");
        writer.flush().expect("flush pipe");

        let failed = prepare_stdin_source(false, || Err(io::Error::other("simulated clone failure")));
        let Err(error) = failed else {
            panic!("clone failure on non-TTY stdin must fail explicitly");
        };
        assert!(error.to_string().contains("simulated clone failure"), "{error}");

        drop(writer);
        let mut remaining = Vec::new();
        reader
            .read_to_end(&mut remaining)
            .expect("read untouched pipe bytes");
        assert_eq!(remaining, b"/exit\nnext\n");

        #[cfg(unix)]
        let clone_pipe = |pipe: &io::PipeReader| {
            use std::os::fd::AsFd as _;

            pipe.as_fd().try_clone_to_owned().map(std::fs::File::from)
        };
        #[cfg(windows)]
        let clone_pipe = |pipe: &io::PipeReader| {
            use std::os::windows::io::AsHandle as _;

            pipe.as_handle().try_clone_to_owned().map(std::fs::File::from)
        };
        #[cfg(any(unix, windows))]
        {
            let (pipe_reader, _pipe_writer) = io::pipe().expect("open second pipe");
            let unbuffered = prepare_stdin_source(false, || clone_pipe(&pipe_reader))
                .expect("cloning pipe succeeds");
            assert!(matches!(unbuffered, StdinSource::Unbuffered(_)));
        }

        let temp_file = tempfile::tempfile().expect("create temp file");
        let seekable = prepare_stdin_source(false, || temp_file.try_clone())
            .expect("cloning seekable file succeeds");
        assert!(matches!(seekable, StdinSource::Seekable(_)));

        let tty = prepare_stdin_source(true, || unreachable!("TTY must not clone stdin"))
            .expect("TTY mode succeeds");
        assert!(matches!(tty, StdinSource::Tty));
    }

    #[test]
    fn same_line_multiple_pastes_complete_and_unclosed_preserve_affixes() {
        let mut acc = PasteAccumulator::default();
        let completed = format!("pre{PASTE_START}A{PASTE_END}mid{PASTE_START}B{PASTE_END}post");
        assert_eq!(acc.push_line(&completed), Some("preAmidBpost".to_string()));

        let opened = format!(
            "p0{PASTE_START}A{PASTE_END}m1{PASTE_START}B{PASTE_END}m2{PASTE_START}C"
        );
        assert_eq!(acc.push_line(&opened), None);
        assert_eq!(acc.push_line("line2"), None);
        assert_eq!(
            acc.push_line(&format!("D{PASTE_END}s0")),
            Some("p0Am1Bm2C\nline2\nDs0".to_string())
        );
        assert_eq!(acc.push_line("plain"), Some("plain".to_string()));
    }

    #[test]
    fn multi_line_paste_close_followed_by_second_paste_on_same_line() {
        let mut acc = PasteAccumulator::default();
        assert_eq!(acc.push_line(&format!("pre{PASTE_START}one")), None);
        assert_eq!(
            acc.push_line(&format!(
                "two{PASTE_END}mid{PASTE_START}three{PASTE_END}post"
            )),
            Some("preone\ntwomidthreepost".to_string())
        );

        assert_eq!(acc.push_line(&format!("head{PASTE_START}l1")), None);
        assert_eq!(
            acc.push_line(&format!("l2{PASTE_END}gap{PASTE_START}l3")),
            None
        );
        assert_eq!(acc.push_line("l4"), None);
        assert_eq!(
            acc.push_line(&format!("l5{PASTE_END}tail")),
            Some("headl1\nl2gapl3\nl4\nl5tail".to_string())
        );
    }

    #[test]
    fn pump_tty_and_pipe_handle_same_line_second_unclosed_paste_per_eof_policy() {
        let same_line = format!("{PASTE_START}A{PASTE_END}{PASTE_START}B\no\n");

        let mut eof_cursor = io::Cursor::new(same_line.as_bytes());
        let (tx, rx) = mpsc::channel(8);
        pump_tty_reader(&mut eof_cursor, &tx);
        drop(tx);
        assert_eq!(drain_non_exit_events(rx), vec![RecordedEvent::Eof]);

        let mut error_reader = BufReader::new(FailAfterChunkReader {
            chunk: Some(same_line.as_bytes().to_vec()),
        });
        let (tx, rx) = mpsc::channel(8);
        pump_tty_reader(&mut error_reader, &tx);
        drop(tx);
        assert_eq!(drain_non_exit_events(rx), vec![RecordedEvent::Eof]);

        let mut multiline_cursor = io::Cursor::new(
            format!("{PASTE_START}L1\nL2{PASTE_END}{PASTE_START}L3\no\n").into_bytes(),
        );
        let (tx, rx) = mpsc::channel(8);
        pump_tty_reader(&mut multiline_cursor, &tx);
        drop(tx);
        assert_eq!(drain_non_exit_events(rx), vec![RecordedEvent::Eof]);

        let mut pipe_cursor = io::Cursor::new(same_line.into_bytes());
        let (tx, rx) = mpsc::channel(8);
        pump_unbuffered(&mut pipe_cursor, &tx);
        drop(tx);
        assert_eq!(
            drain_non_exit_events(rx),
            vec![
                RecordedEvent::Submit("AB\no".to_string()),
                RecordedEvent::Eof,
            ]
        );
    }

    struct FailAfterEofRead {
        chunk: Option<Vec<u8>>,
        eof_returned: bool,
    }

    impl FailAfterEofRead {
        fn new(bytes: impl Into<Vec<u8>>) -> Self {
            Self {
                chunk: Some(bytes.into()),
                eof_returned: false,
            }
        }
    }

    impl Read for FailAfterEofRead {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(chunk) = self.chunk.take() {
                let count = chunk.len().min(buf.len());
                buf[..count].copy_from_slice(&chunk[..count]);
                if count < chunk.len() {
                    self.chunk = Some(chunk[count..].to_vec());
                }
                return Ok(count);
            }
            assert!(
                !self.eof_returned,
                "TTY reader must not read again after returning EOF"
            );
            self.eof_returned = true;
            Ok(0)
        }
    }

    #[test]
    fn plain_closing_tty_discards_unterminated_trailing_fragment_without_extra_read() {
        let cases: Vec<(Vec<u8>, Vec<RecordedEvent>)> = vec![
            (b"o".to_vec(), vec![RecordedEvent::Eof]),
            (format!("{PASTE_START}o").into_bytes(), vec![RecordedEvent::Eof]),
            (
                format!("{PASTE_START}o{PASTE_END}").into_bytes(),
                vec![RecordedEvent::Eof],
            ),
            (
                b"first\no".to_vec(),
                vec![RecordedEvent::Submit("first".to_string()), RecordedEvent::Eof],
            ),
            (
                format!("{PASTE_START}line1\no").into_bytes(),
                vec![RecordedEvent::Eof],
            ),
        ];

        for (bytes, expected) in cases {
            let (tx, rx) = mpsc::channel(8);
            let mut reader = BufReader::new(FailAfterEofRead::new(bytes));
            pump_tty_reader(&mut reader, &tx);
            drop(tx);
            assert_eq!(drain_non_exit_events(rx), expected);
        }

        // Unterminated `/exit` at TTY EOF must not submit an exit candidate or
        // wait on `ContinueReading`, and must emit EOF once without extra reads.
        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut reader = BufReader::new(FailAfterEofRead::new(b"/exit"));
            pump_tty_reader(&mut reader, &tx);
        });
        let first = rx.blocking_recv();
        assert!(
            matches!(first, Some(InputEvent::Eof)),
            "unterminated TTY /exit must yield EOF only, got {first:?}"
        );
        assert!(rx.blocking_recv().is_none());
        handle
            .join()
            .expect("TTY pump must stop cleanly after unterminated /exit");
    }

    #[test]
    fn plain_closing_preserves_tty_newline_and_non_tty_unterminated_lines() {
        for bytes in [
            b"o\n".to_vec(),
            b"o\r\n".to_vec(),
            format!("{PASTE_START}o{PASTE_END}\n").into_bytes(),
        ] {
            let (tx, rx) = mpsc::channel(8);
            let mut reader = BufReader::new(FailAfterEofRead::new(bytes));
            pump_tty_reader(&mut reader, &tx);
            drop(tx);
            assert_eq!(
                drain_non_exit_events(rx),
                vec![RecordedEvent::Submit("o".to_string()), RecordedEvent::Eof]
            );
        }

        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut reader = BufReader::new(FailAfterEofRead::new(b"/exit\n"));
            pump_tty_reader(&mut reader, &tx);
        });
        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit");
        drop(gate.expect("newline-terminated TTY /exit carries continue gate"));
        handle.join().expect("TTY pump stops when /exit gate drops");
        assert!(rx.blocking_recv().is_none());

        for (bytes, expected) in [
            (
                b"n".to_vec(),
                vec![RecordedEvent::Submit("n".to_string()), RecordedEvent::Eof],
            ),
            (
                b"first\nlast".to_vec(),
                vec![
                    RecordedEvent::Submit("first".to_string()),
                    RecordedEvent::Submit("last".to_string()),
                    RecordedEvent::Eof,
                ],
            ),
            (
                format!("{PASTE_START}open").into_bytes(),
                vec![
                    RecordedEvent::Submit("open".to_string()),
                    RecordedEvent::Eof,
                ],
            ),
        ] {
            let (tx, rx) = mpsc::channel(8);
            let mut cursor = io::Cursor::new(bytes);
            pump_unbuffered(&mut cursor, &tx);
            drop(tx);
            assert_eq!(drain_non_exit_events(rx), expected);
        }

        let (tx, mut rx) = mpsc::channel(8);
        let handle = std::thread::spawn(move || {
            let mut cursor = io::Cursor::new(b"/exit".to_vec());
            pump_unbuffered(&mut cursor, &tx);
        });
        let (text, gate) = recv_submit(&mut rx);
        assert_eq!(text, "/exit");
        gate.expect("unterminated pipe /exit carries continue gate")
            .allow_next();
        assert!(matches!(rx.blocking_recv(), Some(InputEvent::Eof)));
        assert!(rx.blocking_recv().is_none());
        handle.join().expect("pipe pump finishes after EOF");

        let mut file = tempfile::tempfile().expect("create temp file");
        file.write_all(b"first\nlast").expect("write temp file");
        file.seek(io::SeekFrom::Start(0)).expect("rewind temp file");
        let (tx, rx) = mpsc::channel(8);
        let mut source = SeekableFileLineSource {
            buffered: BufReader::new(file),
        };
        pump_lines(&mut source, &tx, OpenPasteOnEof::Flush);
        drop(tx);
        assert_eq!(
            drain_non_exit_events(rx),
            vec![
                RecordedEvent::Submit("first".to_string()),
                RecordedEvent::Submit("last".to_string()),
                RecordedEvent::Eof,
            ]
        );
    }
}
