//! stdin 단일 소유자 — cooked-mode 줄 읽기와 붙여넣기 봉투 누적.
//!
//! IDE 는 여러 줄 프롬프트를 `ESC[200~ … ESC[201~` 로 감싸 보낸다. tty 의
//! 정규 모드는 줄마다 따로 넘기므로, 시작 마커부터 끝 마커까지의 줄을 하나의
//! 제출로 다시 합쳐야 여러 줄 붙여넣기가 N 턴이 아니라 한 턴이 된다.
//! 사용자 텍스트 안의 ESC 는 IDE 가 `␛` 로 바꿔 보내므로 마커는 모호하지 않다.

use std::io::{self, BufRead, Seek};

use tokio::sync::mpsc;

use crate::slash::Slash;

pub const PASTE_START: &str = "\u{1b}[200~";
pub const PASTE_END: &str = "\u{1b}[201~";

/// stdin 에서 온 한 사건.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// 완성된 제출(단일 줄, 또는 붙여넣기 봉투를 합친 여러 줄).
    Submit(String),
    /// Ctrl-D / 파이프 종료.
    Eof,
}

/// 붙여넣기 봉투를 줄 단위 입력에서 되살리는 누적기.
#[derive(Debug, Default)]
pub struct PasteAccumulator {
    open: Option<String>,
}

impl PasteAccumulator {
    /// 개행이 벗겨진 줄 하나를 먹이고, 제출이 완성되면 돌려준다.
    pub fn push_line(&mut self, raw: &str) -> Option<String> {
        if let Some(buffer) = self.open.as_mut() {
            if let Some(end) = raw.find(PASTE_END) {
                buffer.push('\n');
                buffer.push_str(&raw[..end]);
                buffer.push_str(&raw[end + PASTE_END.len()..]);
                return self.open.take();
            }
            buffer.push('\n');
            buffer.push_str(raw);
            return None;
        }
        let Some(start) = raw.find(PASTE_START) else {
            return Some(raw.to_string());
        };
        let mut text = String::new();
        text.push_str(&raw[..start]);
        let rest = &raw[start + PASTE_START.len()..];
        if let Some(end) = rest.find(PASTE_END) {
            text.push_str(&rest[..end]);
            text.push_str(&rest[end + PASTE_END.len()..]);
            return Some(text);
        }
        text.push_str(rest);
        self.open = Some(text);
        None
    }

    /// EOF 시 열린 봉투가 있으면 그대로 제출로 만든다.
    pub fn flush(&mut self) -> Option<String> {
        self.open.take().filter(|text| !text.trim().is_empty())
    }
}

/// 완성된 제출이 세션 종료를 확정하는 단독 `Slash::Exit` 명령인가.
///
/// 턴 중에는 인자가 붙은 `/exit foo` 를 무시하므로(`run_loop::run_one_turn`),
/// `Slash::Exit.is_bare_line` 과 같은 기준을 써서 대화 중 명령이나 여러 줄
/// 붙여넣기가 다음 입력을 끊지 않게 한다.
fn is_exit_submission(submit: &str) -> bool {
    Slash::Exit.is_bare_line(submit.trim())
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

fn pump_lines(source: &mut impl LineSource, tx: &mpsc::Sender<InputEvent>) {
    let mut paste = PasteAccumulator::default();
    let mut raw = String::new();
    loop {
        raw.clear();
        match source.next_line(&mut raw) {
            Ok(0) | Err(_) => {
                if let Some(submit) = paste.flush() {
                    let _ = tx.blocking_send(InputEvent::Submit(submit));
                }
                let _ = tx.blocking_send(InputEvent::Eof);
                return;
            }
            Ok(_) => {
                let line = raw.strip_suffix('\n').unwrap_or(&raw).trim_end_matches('\r');
                if let Some(submit) = paste.push_line(line) {
                    let stop_after = is_exit_submission(&submit);
                    if stop_after {
                        source.rewind_unread();
                    }
                    if tx.blocking_send(InputEvent::Submit(submit)).is_err() {
                        if !stop_after {
                            source.rewind_unread();
                        }
                        return;
                    }
                    if stop_after {
                        return;
                    }
                }
            }
        }
    }
}

/// `reader` 에서 줄을 동기식으로 읽어 `tx` 로 사건을 보낸다.
fn pump_reader(reader: &mut impl BufRead, tx: &mpsc::Sender<InputEvent>) {
    let mut source = BufferedLineSource(reader);
    pump_lines(&mut source, tx);
}

/// 선행 버퍼 없이 줄 끝(`\n`)까지만 읽어 `tx` 로 사건을 보낸다.
fn pump_unbuffered(reader: &mut impl io::Read, tx: &mpsc::Sender<InputEvent>) {
    let mut source = UnbufferedLineSource {
        reader,
        raw_bytes: Vec::new(),
    };
    pump_lines(&mut source, tx);
}

fn is_seekable_file(file: &mut std::fs::File) -> bool {
    file.metadata().is_ok_and(|meta| meta.is_file())
        && file.seek(io::SeekFrom::Current(0)).is_ok()
}

#[cfg(unix)]
fn clone_unbuffered_stdin(stdin: &io::Stdin) -> Option<std::fs::File> {
    use std::os::fd::AsFd as _;

    stdin.as_fd().try_clone_to_owned().ok().map(std::fs::File::from)
}

#[cfg(windows)]
fn clone_unbuffered_stdin(stdin: &io::Stdin) -> Option<std::fs::File> {
    use std::os::windows::io::AsHandle as _;

    stdin
        .as_handle()
        .try_clone_to_owned()
        .ok()
        .map(std::fs::File::from)
}

#[cfg(not(any(unix, windows)))]
fn clone_unbuffered_stdin(_stdin: &io::Stdin) -> Option<std::fs::File> {
    None
}

/// 루프의 유일한 stdin 독자 스레드를 띄운다.
///
/// `tokio::io::stdin` 은 내부 blocking 풀 읽기를 취소할 수 없어 열린 터미널에서
/// 런타임 종료를 붙잡는다. 전용 `std::thread` 를 분리해 두고 join 하지 않아야
/// `/exit` 뒤 추가 입력이나 EOF 없이 정상 종료할 수 있다.
///
/// 터미널(Unix canonical TTY · Windows 콘솔)은 `stdin.lock()` 으로 줄 단위
/// 읽기와 콘솔 유니코드를 유지한다. 파이프는 복제한 OS 핸들에서 선행 버퍼
/// 없이 `\n` 까지만 읽어 `/exit` 뒤 다음 프로그램의 입력을 먹지 않는다.
/// 탐색 가능한 일반 파일은 버퍼링해 읽되 조기 종료 시 남은 바이트만큼 오프셋을
/// 되돌린다.
pub fn spawn_stdin_pump(tx: mpsc::Sender<InputEvent>) -> io::Result<()> {
    let is_tty = tools::stdin_is_terminal();
    std::thread::Builder::new()
        .name("zo-plain-stdin".into())
        .spawn(move || {
            let stdin = io::stdin();
            if is_tty {
                let mut locked = stdin.lock();
                pump_reader(&mut locked, &tx);
                return;
            }
            if let Some(mut file) = clone_unbuffered_stdin(&stdin) {
                if is_seekable_file(&mut file) {
                    let mut source = SeekableFileLineSource {
                        buffered: io::BufReader::new(file),
                    };
                    pump_lines(&mut source, &tx);
                } else {
                    pump_unbuffered(&mut file, &tx);
                }
                return;
            }
            let mut locked = stdin.lock();
            pump_reader(&mut locked, &tx);
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{self, BufReader, Read, Seek, Write};

    use tokio::sync::mpsc;

    use super::{
        is_seekable_file, pump_lines, pump_reader, pump_unbuffered, InputEvent, PasteAccumulator,
        SeekableFileLineSource, PASTE_END, PASTE_START,
    };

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

    fn drain_events(mut rx: mpsc::Receiver<InputEvent>) -> Vec<InputEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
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
            drain_events(rx),
            vec![
                InputEvent::Submit("first".to_string()),
                InputEvent::Submit("alpha\nbeta".to_string()),
                InputEvent::Submit("last".to_string()),
                InputEvent::Eof,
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
            drain_events(rx),
            vec![InputEvent::Submit("partial".to_string()), InputEvent::Eof]
        );
    }

    #[test]
    fn pump_reader_stops_when_receiver_drops() {
        let (tx, mut rx) = mpsc::channel(1);
        let handle = std::thread::spawn(move || {
            let mut cursor = io::Cursor::new(b"one\ntwo\nthree\n".as_slice());
            pump_reader(&mut cursor, &tx);
        });
        assert_eq!(
            rx.blocking_recv(),
            Some(InputEvent::Submit("one".to_string()))
        );
        drop(rx);
        handle.join().expect("pump thread stops after receiver drop");
    }

    #[test]
    fn pump_unbuffered_stops_after_exit_and_preserves_trailing_bytes() {
        let mut cursor = io::Cursor::new(b"/exit\nnext\n".to_vec());
        let (tx, rx) = mpsc::channel(8);
        pump_unbuffered(&mut cursor, &tx);
        drop(tx);
        assert_eq!(drain_events(rx), vec![InputEvent::Submit("/exit".to_string())]);
        let pos = usize::try_from(cursor.position()).expect("cursor position fits usize");
        assert_eq!(&cursor.into_inner()[pos..], b"next\n");
    }

    #[test]
    fn pump_unbuffered_recognizes_exit_alias_outer_whitespace_and_crlf() {
        let mut cursor = io::Cursor::new(b"  /quit \t\r\nnext\r\n".to_vec());
        let (tx, rx) = mpsc::channel(8);
        pump_unbuffered(&mut cursor, &tx);
        drop(tx);
        assert_eq!(
            drain_events(rx),
            vec![InputEvent::Submit("  /quit \t".to_string())]
        );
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
        let mut cursor = io::Cursor::new(input.into_bytes());
        let (tx, rx) = mpsc::channel(16);
        pump_unbuffered(&mut cursor, &tx);
        drop(tx);
        assert_eq!(
            drain_events(rx),
            vec![
                InputEvent::Submit("alpha\n/exit\nbeta".to_string()),
                InputEvent::Submit("/exit\nmore".to_string()),
                InputEvent::Submit("//exit".to_string()),
                InputEvent::Submit("/exit later".to_string()),
                InputEvent::Submit("/help".to_string()),
                InputEvent::Submit("/exit".to_string()),
            ]
        );
        let pos = usize::try_from(cursor.position()).expect("cursor position fits usize");
        assert_eq!(&cursor.into_inner()[pos..], b"next\n");
    }

    #[test]
    fn pump_unbuffered_on_open_os_pipe_exits_without_eof_and_leaves_next_bytes() {
        let (mut reader, mut writer) = io::pipe().expect("open pipe");
        writer.write_all(b"/exit\nnext\n").expect("write pipe");
        writer.flush().expect("flush pipe");

        let mut first = reader.try_clone().expect("clone pipe reader");
        let (tx, rx) = mpsc::channel(8);
        pump_unbuffered(&mut first, &tx);
        drop(tx);
        drop(first);
        assert_eq!(drain_events(rx), vec![InputEvent::Submit("/exit".to_string())]);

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
        let (tx, rx) = mpsc::channel(8);
        let mut source = SeekableFileLineSource {
            buffered: BufReader::new(file),
        };
        pump_lines(&mut source, &tx);
        drop(tx);
        assert_eq!(drain_events(rx), vec![InputEvent::Submit("/exit".to_string())]);

        let mut remaining = Vec::new();
        second
            .read_to_end(&mut remaining)
            .expect("read unread file bytes");
        assert_eq!(remaining, b"next\r\n");
    }

    #[test]
    fn pump_unbuffered_handles_utf8_and_interrupted_reads() {
        let mut reader = InterruptedReader {
            bytes: "안녕\n/exit\n다음\n".as_bytes(),
            pos: 0,
            interrupt_next: true,
        };
        let (tx, rx) = mpsc::channel(8);
        pump_unbuffered(&mut reader, &tx);
        drop(tx);
        assert_eq!(
            drain_events(rx),
            vec![
                InputEvent::Submit("안녕".to_string()),
                InputEvent::Submit("/exit".to_string()),
            ]
        );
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
            drain_events(rx),
            vec![InputEvent::Submit("partial".to_string()), InputEvent::Eof]
        );
    }
}
