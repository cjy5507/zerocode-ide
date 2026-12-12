//! stdin 단일 소유자 — cooked-mode 줄 읽기와 붙여넣기 봉투 누적.
//!
//! IDE 는 여러 줄 프롬프트를 `ESC[200~ … ESC[201~` 로 감싸 보낸다. tty 의
//! 정규 모드는 줄마다 따로 넘기므로, 시작 마커부터 끝 마커까지의 줄을 하나의
//! 제출로 다시 합쳐야 여러 줄 붙여넣기가 N 턴이 아니라 한 턴이 된다.
//! 사용자 텍스트 안의 ESC 는 IDE 가 `␛` 로 바꿔 보내므로 마커는 모호하지 않다.

use std::io::{self, BufRead};

use tokio::sync::mpsc;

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

/// `reader` 에서 줄을 동기식으로 읽어 `tx` 로 사건을 보낸다.
fn pump_reader(reader: &mut impl BufRead, tx: &mpsc::Sender<InputEvent>) {
    let mut paste = PasteAccumulator::default();
    let mut raw = String::new();
    loop {
        raw.clear();
        match reader.read_line(&mut raw) {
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
                    if tx.blocking_send(InputEvent::Submit(submit)).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// 루프의 유일한 stdin 독자 스레드를 띄운다.
///
/// `tokio::io::stdin` 은 내부 blocking 풀 읽기를 취소할 수 없어 열린 터미널에서
/// 런타임 종료를 붙잡는다. 전용 `std::thread` 를 분리해 두고 join 하지 않아야
/// `/exit` 뒤 추가 입력이나 EOF 없이 정상 종료할 수 있다.
pub fn spawn_stdin_pump(tx: mpsc::Sender<InputEvent>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("zo-plain-stdin".into())
        .spawn(move || {
            let stdin = io::stdin();
            let mut locked = stdin.lock();
            pump_reader(&mut locked, &tx);
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{self, BufReader};

    use tokio::sync::mpsc;

    use super::{pump_reader, InputEvent, PasteAccumulator, PASTE_END, PASTE_START};

    struct FailAfterChunkReader {
        chunk: Option<Vec<u8>>,
    }

    impl io::Read for FailAfterChunkReader {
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
        let (tx, mut rx) = mpsc::channel(16);
        pump_reader(&mut cursor, &tx);
        drop(tx);
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert_eq!(
            events,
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
        let (tx, mut rx) = mpsc::channel(16);
        pump_reader(&mut buffered, &tx);
        drop(tx);
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert_eq!(
            events,
            vec![
                InputEvent::Submit("partial".to_string()),
                InputEvent::Eof,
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
        assert_eq!(
            rx.blocking_recv(),
            Some(InputEvent::Submit("one".to_string()))
        );
        drop(rx);
        handle.join().expect("pump thread stops after receiver drop");
    }
}
