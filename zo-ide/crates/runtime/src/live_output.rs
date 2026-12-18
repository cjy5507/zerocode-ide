//! Process-global live output tails for foreground subprocess tools.
//!
//! Registrations are RAII-owned: dropping [`LiveOutputHandle`] removes the
//! exact entry it installed, including on unwind and early-return paths. The
//! registry retains only a bounded tail per stream; callers that need a
//! lossless final result must keep their own full capture buffer.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anstyle_parse::state::{state_change, State};

const RETAINED_TAIL_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTailSnapshot {
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub last_output_age: Option<Duration>,
    pub elapsed: Duration,
}

#[derive(Debug)]
struct Entry {
    key: String,
    sequence: u64,
    started_at: Instant,
    last_output_at: Mutex<Option<Instant>>,
    stdout: Mutex<VecDeque<u8>>,
    stderr: Mutex<VecDeque<u8>>,
}

#[derive(Default)]
struct Registry {
    entries: HashMap<String, Arc<Entry>>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

fn next_sequence() -> u64 {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

/// Owns one live registration. Dropping it removes only this exact entry, so a
/// newer run that reused the same key cannot be removed by the older guard.
#[derive(Debug)]
pub struct LiveOutputHandle {
    entry: Arc<Entry>,
}

impl LiveOutputHandle {
    #[must_use]
    pub fn key(&self) -> &str {
        &self.entry.key
    }

    #[must_use]
    pub fn writer(&self) -> LiveOutputWriter {
        LiveOutputWriter {
            entry: Arc::clone(&self.entry),
        }
    }

    #[must_use]
    pub fn tail(&self, max_bytes: usize) -> LiveTailSnapshot {
        snapshot_entry(&self.entry, max_bytes)
    }
}

impl Drop for LiveOutputHandle {
    fn drop(&mut self) {
        let mut registry = registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if registry
            .entries
            .get(&self.entry.key)
            .is_some_and(|entry| Arc::ptr_eq(entry, &self.entry))
        {
            registry.entries.remove(&self.entry.key);
        }
    }
}

/// Cloneable writer handed to stdout/stderr reader tasks. It does not own the
/// registration lifetime; the parent [`LiveOutputHandle`] remains the RAII
/// cleanup guard.
#[derive(Debug, Clone)]
pub struct LiveOutputWriter {
    entry: Arc<Entry>,
}

impl LiveOutputWriter {
    pub fn append_stdout(&self, chunk: &[u8]) {
        self.append(&self.entry.stdout, chunk);
    }

    pub fn append_stderr(&self, chunk: &[u8]) {
        self.append(&self.entry.stderr, chunk);
    }

    fn append(&self, stream: &Mutex<VecDeque<u8>>, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        let mut buffer = stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        retain_tail(&mut buffer, chunk, RETAINED_TAIL_BYTES);
        drop(buffer);
        *self
            .entry
            .last_output_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
    }
}

/// Register a foreground run. `None` or an empty key gets a generated id and
/// remains discoverable through [`current`], which is the v1 fallback for
/// dispatch paths that do not carry a tool-call id.
#[must_use]
pub fn register(key: Option<&str>) -> LiveOutputHandle {
    let sequence = next_sequence();
    let key = key
        .filter(|key| !key.is_empty())
        .map_or_else(|| format!("live-run-{sequence}"), ToOwned::to_owned);
    let entry = Arc::new(Entry {
        key: key.clone(),
        sequence,
        started_at: Instant::now(),
        last_output_at: Mutex::new(None),
        stdout: Mutex::new(VecDeque::new()),
        stderr: Mutex::new(VecDeque::new()),
    });
    registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entries
        .insert(key, Arc::clone(&entry));
    LiveOutputHandle { entry }
}

/// Snapshot a keyed still-running entry, copying at most `max_bytes` from each
/// stream tail.
#[must_use]
pub fn snapshot(key: &str, max_bytes: usize) -> Option<LiveTailSnapshot> {
    let entry = registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entries
        .get(key)
        .cloned()?;
    Some(snapshot_entry(&entry, max_bytes))
}

/// Snapshot the most recently registered still-running entry. Normal TUI Bash
/// dispatch is keyed by tool-call id; this accessor is the documented fallback
/// for direct/headless paths and is not parallel-safe attribution by itself.
#[must_use]
pub fn current(max_bytes: usize) -> Option<LiveTailSnapshot> {
    let entry = registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entries
        .values()
        .max_by_key(|entry| entry.sequence)
        .cloned()?;
    Some(snapshot_entry(&entry, max_bytes))
}

fn snapshot_entry(entry: &Entry, max_bytes: usize) -> LiveTailSnapshot {
    let stdout_tail = tail_string(&entry.stdout, max_bytes);
    let stderr_tail = tail_string(&entry.stderr, max_bytes);
    let last_output_age = entry
        .last_output_at
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .map(|at| Instant::now().saturating_duration_since(at));
    LiveTailSnapshot {
        stdout_tail,
        stderr_tail,
        last_output_age,
        elapsed: entry.started_at.elapsed(),
    }
}

fn tail_string(stream: &Mutex<VecDeque<u8>>, max_bytes: usize) -> String {
    let mut buffer = stream
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let start = buffer.len().saturating_sub(max_bytes);
    String::from_utf8_lossy(&buffer.make_contiguous()[start..]).into_owned()
}

/// Both the live preview and the final command result keep a bounded suffix.
/// Dropping bytes from the front must not move the whole buffer on each write.
pub(crate) fn retain_tail(buffer: &mut VecDeque<u8>, chunk: &[u8], cap: usize) {
    let chunk = &chunk[chunk.len().saturating_sub(cap)..];
    let discard = buffer.len().saturating_sub(cap - chunk.len());
    buffer.drain(..discard);
    buffer.extend(chunk);
}

thread_local! {
    static DISPATCH_KEY: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Run `f` with the server-injected tool-call id visible to Bash dispatch.
/// Restores the previous value on normal return or unwind.
#[doc(hidden)]
pub fn with_dispatch_key<T>(key: Option<&str>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DISPATCH_KEY.with(|slot| {
                slot.replace(self.0.take());
            });
        }
    }

    let previous = DISPATCH_KEY.with(|slot| slot.replace(key.map(str::to_owned)));
    let _restore = Restore(previous);
    f()
}

pub(crate) fn dispatch_key() -> Option<String> {
    DISPATCH_KEY.with(|slot| slot.borrow().clone())
}

/// The parser keeps one state across deltas, never an unfinished escape's
/// contents. Input is valid UTF-8, so only ASCII drives the escape grammar.
#[derive(Debug, Default)]
pub struct AnsiFilter(State);

impl AnsiFilter {
    #[inline]
    fn consumes(&mut self, ch: char) -> bool {
        if self.0 == State::Ground && ch != '\x1b' {
            return false;
        }
        // Ignore the payload of an OSC link or title until a terminator.
        if self.0 == State::OscString && !matches!(ch, '\x07' | '\x1b' | '\x18' | '\x1a') {
            return true;
        }
        if ch.is_ascii() {
            let (next, _) = state_change(self.0, ch as u8);
            if next != State::Anywhere {
                self.0 = next;
            }
        }
        true
    }

    /// Return ordinary text by reference, including on the first fragment
    /// following a completed escape.
    #[must_use]
    pub fn strip<'a>(&mut self, text: &'a str) -> Cow<'a, str> {
        if self.0 == State::Ground && !text.contains('\x1b') {
            return Cow::Borrowed(text);
        }
        let mut out = String::with_capacity(text.len());
        out.extend(text.chars().filter(|&ch| !self.consumes(ch)));
        Cow::Owned(out)
    }
}

#[must_use]
pub fn strip_ansi(text: &str) -> Cow<'_, str> {
    AnsiFilter::default().strip(text)
}

/// A CRLF ends a line. A CR inside a line replaces the preceding progress.
/// Keep the current line until the next visible character decides which.
#[must_use]
pub fn sanitize_live_output(input: &str) -> String {
    if input.chars().all(|ch| ch == '\n' || !ch.is_control()) {
        return input.to_owned();
    }
    let mut filter = AnsiFilter::default();
    let mut out = String::with_capacity(input.len());
    let mut start = 0;
    let mut repaint = false;
    for ch in input.chars() {
        if filter.consumes(ch) { continue; }
        if ch == '\r' {
            repaint = true;
            continue;
        }
        if ch == '\n' {
            repaint = false;
            out.push(ch);
            start = out.len();
            continue;
        }
        if ch != '\t' && ch.is_control() { continue; }
        if repaint {
            out.truncate(start);
            repaint = false;
        }
        out.push(if ch == '\t' { ' ' } else { ch });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{register, sanitize_live_output, strip_ansi, AnsiFilter, RETAINED_TAIL_BYTES};

    #[test]
    fn split_escapes_hide_the_same_payload_at_every_character_boundary() {
        let text = "first\x1b[38;5;32m한글\x1b[0m\x1b]8;;https://example.test/링크\x1b\\link\x1b]8;;\x07!";
        let expected = "first한글link!";
        assert_eq!(strip_ansi(text), expected);
        for (at, _) in text.char_indices() {
            let mut parser = AnsiFilter::default();
            let mut output = parser.strip(&text[..at]).into_owned();
            output.push_str(&parser.strip(&text[at..]));
            assert_eq!(output, expected, "at byte {at}");
        }
    }

    #[test]
    fn crlf_is_a_line_ending_and_a_bare_cr_replaces_progress() {
        let raw = "\x1b[32mready\x1b[0m\r\npass\r\n진행 중\r완료\r\n";
        assert_eq!(sanitize_live_output(raw), "ready\npass\n완료\n");
        assert_eq!(sanitize_live_output("old\rnew\r"), "new");
        assert_eq!(sanitize_live_output("a\tb\x07\n\x1b]0;title\x1b\\c"), "a b\nc");
    }

    #[test]
    fn tails_keep_the_latest_bytes_across_wraps_and_oversized_writes() {
        let handle = register(Some("tail-wrap"));
        let writer = handle.writer();
        writer.append_stdout(&vec![b'a'; RETAINED_TAIL_BYTES - 1]);
        writer.append_stderr(b"diagnostic");
        writer.append_stdout("완".as_bytes());
        writer.append_stdout("료".as_bytes());
        assert_eq!(handle.tail(8).stdout_tail, "aa완료");
        assert_eq!(handle.tail(8).stderr_tail, "agnostic");
        assert_eq!(handle.tail(0).stdout_tail, "");
        writer.append_stdout(&vec![b'z'; RETAINED_TAIL_BYTES + 1]);
        assert_eq!(handle.tail(usize::MAX).stdout_tail, "z".repeat(RETAINED_TAIL_BYTES));
    }
}
