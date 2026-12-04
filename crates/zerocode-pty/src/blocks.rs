//! Semantic command/output blocks (OSC 133) and bounded screen-fallback
//! snapshots for terminals without a transcript file (Tier 3).

use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum number of completed OSC 133 blocks retained per terminal grid.
pub const MAX_TERMINAL_BLOCKS: usize = 120;

/// Maximum byte length retained for a single block's command string.
pub const MAX_BLOCK_COMMAND_BYTES: usize = 4 * 1024;

/// Maximum byte length retained for a single block's output string (tail kept).
pub const MAX_BLOCK_OUTPUT_BYTES: usize = 32 * 1024;

/// Maximum number of recent lines inspected by the heuristic fallback.
pub const MAX_HEURISTIC_LINES: usize = 160;

/// Maximum byte length retained by a heuristic fallback snapshot (tail kept).
pub const MAX_HEURISTIC_BYTES: usize = 24 * 1024;

/// A structured command/output block captured from OSC 133 semantic markers or
/// synthesized from recent scrollback/visible screen output.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerminalBlock {
    pub seq: u64,
    pub command: String,
    pub output: String,
    pub exit_code: Option<i32>,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub in_progress: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Osc133Zone {
    None,
    Prompt { start_line: usize, start_col: usize },
    Input { start_line: usize, start_col: usize },
    Output,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveBlock {
    pub(crate) seq: u64,
    pub(crate) command: String,
    pub(crate) output_start_line: usize,
    pub(crate) output_start_col: usize,
    pub(crate) started_at_ms: i64,
}

/// Per-grid state for OSC 133 semantic zone tracking and O(1)-cached heuristic
/// screen snapshots.
#[derive(Debug)]
pub(crate) struct BlockTracker {
    next_seq: u64,
    zone: Osc133Zone,
    saw_osc133: bool,
    active: Option<ActiveBlock>,
    completed: VecDeque<TerminalBlock>,
    heuristic_stale: bool,
    heuristic_cached: Option<TerminalBlock>,
}

impl Default for BlockTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockTracker {
    pub(crate) fn new() -> Self {
        Self {
            next_seq: 1,
            zone: Osc133Zone::None,
            saw_osc133: false,
            active: None,
            completed: VecDeque::new(),
            heuristic_stale: true,
            heuristic_cached: None,
        }
    }

    pub(crate) fn take_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        seq
    }

    #[must_use]
    pub(crate) const fn current_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    #[must_use]
    pub(crate) const fn saw_osc133(&self) -> bool {
        self.saw_osc133
    }

    #[must_use]
    pub(crate) fn has_osc133_blocks(&self) -> bool {
        !self.completed.is_empty() || self.active.is_some()
    }

    #[must_use]
    pub(crate) fn completed(&self) -> &VecDeque<TerminalBlock> {
        &self.completed
    }

    #[must_use]
    pub(crate) fn active(&self) -> Option<&ActiveBlock> {
        self.active.as_ref()
    }

    pub(crate) fn mark_prompt(&mut self, line: usize, col: usize) {
        self.saw_osc133 = true;
        self.zone = Osc133Zone::Prompt {
            start_line: line,
            start_col: col,
        };
    }

    pub(crate) fn mark_input(&mut self, line: usize, col: usize) {
        self.saw_osc133 = true;
        self.zone = Osc133Zone::Input {
            start_line: line,
            start_col: col,
        };
    }

    #[must_use]
    pub(crate) fn input_start(&self) -> Option<(usize, usize)> {
        match self.zone {
            Osc133Zone::Input {
                start_line,
                start_col,
            } => Some((start_line, start_col)),
            _ => None,
        }
    }

    pub(crate) fn start_output(&mut self, command: String, line: usize, col: usize) {
        self.saw_osc133 = true;
        self.zone = Osc133Zone::Output;
        let seq = self.take_seq();
        self.active = Some(ActiveBlock {
            seq,
            command: bound_prefix(&command, MAX_BLOCK_COMMAND_BYTES),
            output_start_line: line,
            output_start_col: col,
            started_at_ms: now_ms(),
        });
    }

    pub(crate) fn finish_active(&mut self, output: String, exit_code: Option<i32>) {
        self.saw_osc133 = true;
        self.zone = Osc133Zone::None;
        let Some(active) = self.active.take() else {
            return;
        };
        let command = active.command;
        let output = trim_block_output(&output, MAX_BLOCK_OUTPUT_BYTES);
        // Empty prompt enters (no command, no output, zero/absent exit code)
        // add noise to conversation view; drop them cleanly.
        if command.is_empty() && output.is_empty() && exit_code.is_none_or(|code| code == 0) {
            return;
        }
        if self.completed.len() >= MAX_TERMINAL_BLOCKS {
            self.completed.pop_front();
        }
        self.completed.push_back(TerminalBlock {
            seq: active.seq,
            command,
            output,
            exit_code,
            started_at_ms: active.started_at_ms,
            finished_at_ms: Some(now_ms()),
            in_progress: false,
        });
    }

    #[must_use]
    pub(crate) fn active_snapshot(&self, output: String) -> Option<TerminalBlock> {
        let active = self.active.as_ref()?;
        let output = trim_block_output(&output, MAX_BLOCK_OUTPUT_BYTES);
        if active.command.is_empty() && output.is_empty() {
            return None;
        }
        Some(TerminalBlock {
            seq: active.seq,
            command: active.command.clone(),
            output,
            exit_code: None,
            started_at_ms: active.started_at_ms,
            finished_at_ms: None,
            in_progress: true,
        })
    }

    pub(crate) fn mark_heuristic_stale(&mut self) {
        self.heuristic_stale = true;
    }

    #[must_use]
    pub(crate) const fn is_heuristic_stale(&self) -> bool {
        self.heuristic_stale
    }

    #[must_use]
    pub(crate) fn heuristic_cached(&self) -> Option<&TerminalBlock> {
        self.heuristic_cached.as_ref()
    }

    pub(crate) fn update_heuristic(&mut self, trimmed_output: String) -> Option<&TerminalBlock> {
        self.heuristic_stale = false;
        if trimmed_output.is_empty() {
            self.heuristic_cached = None;
            return None;
        }
        if self
            .heuristic_cached
            .as_ref()
            .is_some_and(|cached| cached.output == trimmed_output)
        {
            return self.heuristic_cached.as_ref();
        }
        let seq = self.take_seq();
        self.heuristic_cached = Some(TerminalBlock {
            seq,
            command: String::new(),
            output: trimmed_output,
            exit_code: None,
            started_at_ms: now_ms(),
            finished_at_ms: None,
            in_progress: true,
        });
        self.heuristic_cached.as_ref()
    }
}

/// Current epoch milliseconds using `SystemTime`.
#[must_use]
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| i64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}

/// Parse an OSC 133 `D` exit code parameter (e.g. `133;D;0` or `133;D;exitcode=1`).
#[must_use]
pub(crate) fn parse_osc133_exit_code(params: &[&[u8]]) -> Option<i32> {
    let raw = params.get(2)?;
    let text = std::str::from_utf8(raw).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    let digits = text.strip_prefix("exitcode=").unwrap_or(text).trim();
    digits.parse::<i32>().ok()
}

/// Extract optional `cmdline=` or `cmdline_url=` fallback from `133;C;...` parameters.
#[must_use]
pub(crate) fn parse_osc133_cmdline(params: &[&[u8]]) -> Option<String> {
    for param in params.get(2..).unwrap_or_default() {
        let Ok(text) = std::str::from_utf8(param) else {
            continue;
        };
        if let Some(cmd) = text.strip_prefix("cmdline=") {
            let trimmed = cmd.trim();
            if !trimmed.is_empty() {
                return Some(bound_prefix(trimmed, MAX_BLOCK_COMMAND_BYTES));
            }
        }
        if let Some(encoded) = text.strip_prefix("cmdline_url=") {
            let decoded = percent_decode_utf8(encoded.trim());
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Some(bound_prefix(trimmed, MAX_BLOCK_COMMAND_BYTES));
            }
        }
    }
    None
}

fn percent_decode_utf8(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(idx + 1).and_then(|b| (*b as char).to_digit(16)),
                bytes.get(idx + 2).and_then(|b| (*b as char).to_digit(16)),
            )
        {
            out.push((hi * 16 + lo) as u8);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Bound a string prefix at a valid UTF-8 boundary.
#[must_use]
pub(crate) fn bound_prefix(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut cut = max_bytes;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text[..cut].to_string()
}

/// Bound a string tail at a valid UTF-8 (and preferably line) boundary.
#[must_use]
pub(crate) fn bound_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let slice = &text[start..];
    if let Some(newline_at) = slice.find('\n')
        && newline_at + 1 < slice.len()
    {
        return slice[newline_at + 1..].to_string();
    }
    slice.to_string()
}

/// Trim leading/trailing blank lines on block output and bound to `max_bytes`.
#[must_use]
pub(crate) fn trim_block_output(raw: &str, max_bytes: usize) -> String {
    let trimmed = trim_blank_lines(raw);
    if trimmed.is_empty() {
        return String::new();
    }
    bound_tail(&trimmed, max_bytes)
}

/// Trim TUI divider/spinner chrome, collapse excessive blank lines, and keep a
/// bounded tail for heuristic screen/scrollback snapshots.
#[must_use]
pub fn trim_terminal_chrome(raw: &str, max_bytes: usize) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !kept.is_empty() && blank_run == 0 {
                kept.push("");
                blank_run = 1;
            }
            continue;
        }
        if is_chrome_line(trimmed) {
            continue;
        }
        blank_run = 0;
        kept.push(trimmed);
    }
    while kept.last().is_some_and(|line| line.is_empty()) {
        kept.pop();
    }
    if kept.is_empty() {
        return String::new();
    }
    let joined = kept.join("\n");
    bound_tail(&joined, max_bytes)
}

fn trim_blank_lines(raw: &str) -> String {
    let mut lines: Vec<&str> = raw.lines().map(str::trim_end).collect();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn is_chrome_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut count = 0usize;
    let mut all_box = true;
    let mut all_rule = true;
    let mut single_spinner = false;
    for ch in trimmed.chars() {
        count += 1;
        let is_box = matches!(ch, '\u{2500}'..='\u{257F}') || ch == ' ';
        let is_rule = matches!(ch, '-' | '=' | '_' | '~' | '*');
        let is_spinner = matches!(ch, '\u{2800}'..='\u{28FF}');
        all_box &= is_box;
        all_rule &= is_rule;
        if count == 1 {
            single_spinner = is_spinner;
        } else {
            single_spinner = false;
        }
    }
    all_box || single_spinner || (all_rule && count >= 6)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Terminal;

    #[test]
    fn osc133_captures_completed_and_in_progress_blocks_with_exit_codes() {
        let mut term = Terminal::new(10, 80);
        term.feed(b"\x1b]133;A\x07~/repo % \x1b]133;B\x07ls -la\r\n\x1b]133;C\x07file1.rs\r\nfile2.rs\r\n\x1b]133;D;0\x07");
        term.feed(
            b"\x1b]133;A\x07~/repo % \x1b]133;B\x07false\r\n\x1b]133;C\x07command failed\r\n",
        );

        let completed = term.grid().completed_blocks();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].seq, 1);
        assert_eq!(completed[0].command, "ls -la");
        assert_eq!(completed[0].output, "file1.rs\nfile2.rs");
        assert_eq!(completed[0].exit_code, Some(0));
        assert!(!completed[0].in_progress);
        assert!(completed[0].finished_at_ms.is_some());

        let active = term
            .grid()
            .active_block()
            .expect("active in-progress block");
        assert_eq!(active.seq, 2);
        assert_eq!(active.command, "false");
        assert_eq!(active.output, "command failed");
        assert_eq!(active.exit_code, None);
        assert!(active.in_progress);
        assert!(active.finished_at_ms.is_none());

        term.feed(b"\x1b]133;D;1\x07");
        assert!(term.grid().active_block().is_none());
        let completed = term.grid().completed_blocks();
        assert_eq!(completed.len(), 2);
        assert_eq!(completed[1].seq, 2);
        assert_eq!(completed[1].exit_code, Some(1));
        assert!(!completed[1].in_progress);
    }

    #[test]
    fn osc133_handles_wrapped_commands_empty_enters_and_ring_buffer_cap() {
        let mut term = Terminal::new(6, 20);
        // Empty enter at prompt should not produce a block.
        term.feed(b"\x1b]133;A\x07% \x1b]133;B\x07\r\n\x1b]133;C\x07\x1b]133;D;0\x07");
        assert!(term.grid().completed_blocks().is_empty());

        // Command wrapping across > 20 columns.
        term.feed(b"\x1b]133;A\x07% \x1b]133;B\x07echo hello-world-wrapped-command\r\n\x1b]133;C\x07ok\r\n\x1b]133;D;0\x07");
        assert_eq!(term.grid().completed_blocks().len(), 1);
        assert_eq!(
            term.grid().completed_blocks()[0].command,
            "echo hello-world-wrapped-command"
        );
        assert_eq!(term.grid().completed_blocks()[0].output, "ok");

        // Exceed MAX_TERMINAL_BLOCKS (120) and verify bounded ring buffer.
        for idx in 0..130 {
            let chunk = format!(
                "\x1b]133;A\x07% \x1b]133;B\x07cmd-{idx}\r\n\x1b]133;C\x07out-{idx}\r\n\x1b]133;D;0\x07"
            );
            term.feed(chunk.as_bytes());
        }
        let completed = term.grid().completed_blocks();
        assert_eq!(completed.len(), MAX_TERMINAL_BLOCKS);
        assert_eq!(completed.front().expect("front").command, "cmd-10");
        assert_eq!(completed.back().expect("back").command, "cmd-129");
    }

    #[test]
    fn osc133_ignores_alt_screen_markers_and_supports_cmdline_fallback() {
        let mut term = Terminal::new(8, 60);
        term.feed(b"\x1b]133;A\x07% \x1b]133;B\x07vim\r\n\x1b]133;C\x07");
        // Enter alt screen and emit spurious 133 markers inside full-screen app.
        term.feed(b"\x1b[?1049h\x1b]133;A\x07\x1b]133;D;99\x07editor buffer\r\n");
        let active = term.grid().active_block().expect("active on alt screen");
        assert_eq!(active.command, "vim");
        assert_eq!(active.output, "editor buffer");
        // Exit alt screen and finish.
        term.feed(b"\x1b[?1049l\x1b]133;D;0\x07");
        assert_eq!(term.grid().completed_blocks().len(), 1);
        assert_eq!(term.grid().completed_blocks()[0].exit_code, Some(0));

        // Direct 133;C;cmdline_url=... without preceding 133;B.
        term.feed(b"\x1b]133;C;cmdline_url=git%20status\x07clean\r\n\x1b]133;D;0\x07");
        assert_eq!(term.grid().completed_blocks()[1].command, "git status");
    }

    #[test]
    fn heuristic_snapshot_strips_ansi_trims_chrome_and_is_noop_when_unchanged() {
        let mut term = Terminal::new(10, 60);
        assert!(term.grid_mut().heuristic_snapshot().is_none());

        term.feed(b"\x1b[32m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n");
        term.feed(b"\xe2\xa0\x8b\r\n");
        term.feed(b"\x1b[1mHello from SSH\x1b[0m\r\n");
        term.feed(b"========\r\n");
        term.feed(b"\xe2\x94\x82      \xe2\x94\x82\r\n");

        let first = term
            .grid_mut()
            .heuristic_snapshot()
            .expect("snapshot")
            .clone();
        assert_eq!(first.seq, 1);
        assert_eq!(first.output, "Hello from SSH");
        assert!(first.in_progress);

        // Unchanged frame keeps exact same seq (O(1) no-op).
        let second = term
            .grid_mut()
            .heuristic_snapshot()
            .expect("cached")
            .clone();
        assert_eq!(second.seq, 1);

        // Redrawing trailing spaces only (chrome unchanged) does not bump seq.
        term.feed(b"   \r\n");
        let third = term
            .grid_mut()
            .heuristic_snapshot()
            .expect("same trimmed")
            .clone();
        assert_eq!(third.seq, 1);

        // New output advances monotonic seq and preserves single collapsed blank line.
        term.feed(b"Next line\r\n");
        let fourth = term
            .grid_mut()
            .heuristic_snapshot()
            .expect("updated")
            .clone();
        assert_eq!(fourth.seq, 2);
        assert_eq!(fourth.output, "Hello from SSH\n\nNext line");
    }

    #[test]
    fn heuristic_snapshot_respects_byte_cap_and_alt_screen() {
        let mut term = Terminal::new(6, 80);
        for i in 0..500 {
            let line = format!("line-{i:03} {}\r\n", "x".repeat(70));
            term.feed(line.as_bytes());
        }
        let snap = term
            .grid_mut()
            .heuristic_snapshot()
            .expect("bounded")
            .clone();
        assert!(snap.output.len() <= MAX_HEURISTIC_BYTES);
        assert!(snap.output.contains("line-499"));

        // Enter alt screen: heuristic shows alt screen only, not old scrollback.
        term.feed(b"\x1b[?1049hAlt TUI view\r\n");
        let alt_snap = term
            .grid_mut()
            .heuristic_snapshot()
            .expect("alt snap")
            .clone();
        assert!(alt_snap.seq > snap.seq);
        assert_eq!(alt_snap.output, "Alt TUI view");
    }
}
