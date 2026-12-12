//! `NO_COLOR` 판정 — `-p` 글과 TUI 가 같은 규칙으로 읽는다.

use std::fmt::Write as _;

use runtime::message_stream::{DiffLineKind, DiffView, TodoResultStatus, ToolResultBody};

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
        ToolResultBody::Bash(result) => {
            let stdout = result.stdout.trim_end_matches('\n');
            let stderr = result.stderr.trim_end_matches('\n');
            let mut out = stdout.to_string();
            if !stderr.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(stderr);
            }
            append_truncation_note(&mut out, result.truncated, truncation_note);
            out
        }
        ToolResultBody::Text { content, truncated }
        | ToolResultBody::Generic {
            content, truncated, ..
        }
        | ToolResultBody::Read {
            content, truncated, ..
        } => {
            let mut out = content.trim_end_matches('\n').to_string();
            append_truncation_note(&mut out, *truncated, truncation_note);
            out
        }
        ToolResultBody::Listing { entries, truncated } => {
            let mut out = entries.join("\n");
            let trimmed_len = out.trim_end_matches('\n').len();
            out.truncate(trimmed_len);
            append_truncation_note(&mut out, *truncated, truncation_note);
            out
        }
        ToolResultBody::Diff(diff) => diff_body_text(diff),
        ToolResultBody::Todos(items) => {
            let mut out = String::new();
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
        ToolResultBody::Declined { reason } | ToolResultBody::NotRun { reason } => {
            reason.trim_end_matches('\n').to_string()
        }
    }
}

fn diff_body_text(diff: &DiffView) -> String {
    let mut out = String::new();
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

fn append_truncation_note(out: &mut String, truncated: bool, note: &str) {
    if !truncated {
        return;
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(note);
}

#[cfg(test)]
mod tests {
    use runtime::message_stream::{
        BashResult, DiffHunk, DiffLine, DiffLineKind, DiffView, TodoResultItem, TodoResultStatus,
        ToolResultBody,
    };

    use super::tool_result_body_text;

    #[test]
    fn tool_result_body_text_handles_text_and_status_truncation() {
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Text {
                    content: String::new(),
                    truncated: false,
                },
                "NOTE",
            ),
            ""
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Text {
                    content: "\n\n".to_string(),
                    truncated: true,
                },
                "NOTE",
            ),
            "NOTE"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Text {
                    content: "out\n".to_string(),
                    truncated: true,
                },
                "NOTE",
            ),
            "out\nNOTE"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Read {
                    path: "a.rs".to_string(),
                    content: "fn main() {}\n".to_string(),
                    language: Some("rust".to_string()),
                    truncated: true,
                },
                "NOTE",
            ),
            "fn main() {}\nNOTE"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Generic {
                    name: "tool".to_string(),
                    content: "ok\n".to_string(),
                    truncated: false,
                },
                "NOTE",
            ),
            "ok"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Declined {
                    reason: "policy\n".to_string(),
                },
                "NOTE",
            ),
            "policy"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::NotRun {
                    reason: "denied\n".to_string(),
                },
                "NOTE",
            ),
            "denied"
        );
    }

    #[test]
    fn tool_result_body_text_handles_empty_stderr_and_truncation() {
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Bash(BashResult {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                }),
                "NOTE",
            ),
            ""
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Bash(BashResult {
                    exit_code: 1,
                    stdout: "\n".to_string(),
                    stderr: "\n\n".to_string(),
                    truncated: true,
                }),
                "NOTE",
            ),
            "NOTE"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Bash(BashResult {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: "boom\n\n".to_string(),
                    truncated: false,
                }),
                "NOTE",
            ),
            "boom"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Bash(BashResult {
                    exit_code: 0,
                    stdout: "out\n".to_string(),
                    stderr: "warn\n".to_string(),
                    truncated: true,
                }),
                "NOTE",
            ),
            "out\nwarn\nNOTE"
        );
    }

    #[test]
    fn tool_result_body_text_formats_lists_diffs_and_todos() {
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Listing {
                    entries: Vec::new(),
                    truncated: false,
                },
                "NOTE",
            ),
            ""
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Listing {
                    entries: Vec::new(),
                    truncated: true,
                },
                "NOTE",
            ),
            "NOTE"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Listing {
                    entries: vec!["a.rs".to_string(), String::new()],
                    truncated: true,
                },
                "NOTE",
            ),
            "a.rs\nNOTE"
        );
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Listing {
                    entries: vec!["a.rs".to_string(), "b.rs".to_string()],
                    truncated: false,
                },
                "NOTE",
            ),
            "a.rs\nb.rs"
        );
    }

    #[test]
    fn tool_result_body_text_formats_diffs() {
        assert_eq!(
            tool_result_body_text(
                &ToolResultBody::Diff(DiffView {
                    old_path: None,
                    new_path: None,
                    language: None,
                    hunks: Vec::new(),
                }),
                "NOTE",
            ),
            ""
        );
        let diff = DiffView {
            old_path: Some("src/lib.rs".to_string()),
            new_path: Some("src/lib.rs".to_string()),
            language: Some("rust".to_string()),
            hunks: vec![
                DiffHunk {
                    old_start: 1,
                    old_lines: 3,
                    new_start: 1,
                    new_lines: 3,
                    lines: vec![
                        DiffLine {
                            kind: DiffLineKind::Context,
                            text: "fn a() {}".to_string(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Removed,
                            text: "old".to_string(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Added,
                            text: "new".to_string(),
                        },
                    ],
                },
                DiffHunk {
                    old_start: 5,
                    old_lines: 0,
                    new_start: 5,
                    new_lines: 0,
                    lines: Vec::new(),
                },
                DiffHunk {
                    old_start: 10,
                    old_lines: 1,
                    new_start: 10,
                    new_lines: 2,
                    lines: vec![
                        DiffLine {
                            kind: DiffLineKind::Context,
                            text: "keep".to_string(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Added,
                            text: "extra".to_string(),
                        },
                    ],
                },
            ],
        };
        assert_eq!(
            tool_result_body_text(&ToolResultBody::Diff(diff), "NOTE"),
            "@@ -1,3 +1,3 @@\n fn a() {}\n-old\n+new\n@@ -5,0 +5,0 @@\n@@ -10,1 +10,2 @@\n keep\n+extra"
        );
    }

    #[test]
    fn tool_result_body_text_formats_todos() {
        assert_eq!(
            tool_result_body_text(&ToolResultBody::Todos(Vec::new()), "NOTE"),
            ""
        );
        let todos = vec![
            TodoResultItem {
                content: "first".to_string(),
                active_form: "doing first".to_string(),
                status: TodoResultStatus::Pending,
            },
            TodoResultItem {
                content: "second".to_string(),
                active_form: "doing second".to_string(),
                status: TodoResultStatus::InProgress,
            },
            TodoResultItem {
                content: "third".to_string(),
                active_form: "doing third".to_string(),
                status: TodoResultStatus::Completed,
            },
        ];
        assert_eq!(
            tool_result_body_text(&ToolResultBody::Todos(todos), "NOTE"),
            "[ ] first\n[~] doing second\n[x] third"
        );
    }
}
