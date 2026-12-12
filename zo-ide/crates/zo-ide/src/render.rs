//! `NO_COLOR` 판정 — `-p` 글과 TUI 가 같은 규칙으로 읽는다.

use std::fmt::Write as _;

use runtime::message_stream::{
    BashResult, DiffLineKind, DiffView, TodoResultItem, TodoResultStatus, ToolResultBody,
};

/// True when `NO_COLOR` is set to a non-empty value (see <https://no-color.org>).
/// When it holds, the `-p` text and the TUI print no colour.
#[must_use]
pub fn no_color_env() -> bool {
    let disabled = no_color_asked();
    if !disabled {
        // App::new calls this after raw mode starts and before its EventStream
        // exists. That is the only safe point in the current TUI boundary for
        // the bounded OSC 10/11 startup probe: plain/cooked callers fail the
        // raw-TTY guard and retain their byte-for-byte output.
        crate::tui::palette::initialize_if_raw_tty();
    }
    disabled
}

/// Whether `NO_COLOR` asks for no colour — the environment's word alone.
fn no_color_asked() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// [`no_color_env`]'s answer read once and without its palette probe — for a
/// draw path that asks every frame.
#[must_use]
pub fn colour_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(no_color_asked)
}

/// Formats a [`ToolResultBody`] as plain text, appending `truncation_note`
/// when the upstream adapter flagged truncation.
#[must_use]
pub(crate) fn tool_result_body_text(body: &ToolResultBody, truncation_note: &str) -> String {
    match body {
        ToolResultBody::Bash(result) => bash_body_text(result, truncation_note),
        ToolResultBody::Text { content, truncated }
        | ToolResultBody::Generic {
            content, truncated, ..
        }
        | ToolResultBody::Read {
            content, truncated, ..
        } => {
            let trimmed = content.trim_end_matches('\n');
            if !*truncated {
                return trimmed.to_string();
            }
            let mut out = String::with_capacity(
                trimmed.len() + usize::from(!trimmed.is_empty()) + truncation_note.len(),
            );
            out.push_str(trimmed);
            append_truncation_note(&mut out, truncation_note);
            out
        }
        ToolResultBody::Listing { entries, truncated } => {
            listing_body_text(entries, *truncated, truncation_note)
        }
        ToolResultBody::Diff(diff) => diff_body_text(diff),
        ToolResultBody::Todos(items) => todos_body_text(items),
        ToolResultBody::Declined { reason } | ToolResultBody::NotRun { reason } => {
            reason.trim_end_matches('\n').to_string()
        }
    }
}

fn bash_body_text(result: &BashResult, truncation_note: &str) -> String {
    let stdout = result.stdout.trim_end_matches('\n');
    let stderr = result.stderr.trim_end_matches('\n');
    let note_cap = if result.truncated {
        1 + truncation_note.len()
    } else {
        0
    };
    let sep_len = usize::from(!stdout.is_empty() && !stderr.is_empty());
    let mut out = String::with_capacity(stdout.len() + sep_len + stderr.len() + note_cap);
    if !stdout.is_empty() {
        out.push_str(stdout);
    }
    if !stderr.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(stderr);
    }
    if result.truncated {
        append_truncation_note(&mut out, truncation_note);
    }
    out
}

fn listing_body_text(entries: &[String], truncated: bool, truncation_note: &str) -> String {
    let entries_len: usize = entries.iter().map(String::len).sum();
    let sep_len = entries.len().saturating_sub(1);
    let note_cap = if truncated {
        1 + truncation_note.len()
    } else {
        0
    };
    let mut out = String::with_capacity(entries_len + sep_len + note_cap);
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(entry);
    }
    let trimmed_len = out.trim_end_matches('\n').len();
    out.truncate(trimmed_len);
    if truncated {
        append_truncation_note(&mut out, truncation_note);
    }
    out
}

fn diff_body_text(diff: &DiffView) -> String {
    let cap = diff
        .hunks
        .iter()
        .map(|hunk| {
            let lines_len: usize = hunk.lines.iter().map(|line| 2 + line.text.len()).sum();
            24 + lines_len
        })
        .sum();
    let mut out = String::with_capacity(cap);
    for hunk in &diff.hunks {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = write!(
            out,
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
        );
        for line in &hunk.lines {
            let marker = match line.kind {
                DiffLineKind::Added => '+',
                DiffLineKind::Removed => '-',
                DiffLineKind::Context => ' ',
            };
            out.push('\n');
            out.push(marker);
            out.push_str(&line.text);
        }
    }
    out
}

fn todos_body_text(items: &[TodoResultItem]) -> String {
    let cap = items
        .iter()
        .map(|item| {
            let text_len = match item.status {
                TodoResultStatus::InProgress => item.active_form.len(),
                TodoResultStatus::Pending | TodoResultStatus::Completed => item.content.len(),
            };
            5 + text_len
        })
        .sum();
    let mut out = String::with_capacity(cap);
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let (prefix, text) = match item.status {
            TodoResultStatus::Pending => ("[ ] ", item.content.as_str()),
            TodoResultStatus::InProgress => ("[~] ", item.active_form.as_str()),
            TodoResultStatus::Completed => ("[x] ", item.content.as_str()),
        };
        out.push_str(prefix);
        out.push_str(text);
    }
    out
}

fn append_truncation_note(out: &mut String, note: &str) {
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(note);
}
