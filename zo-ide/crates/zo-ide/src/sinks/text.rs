//! One-line text preview of a tool result, carried in the wire frame's
//! `content` field (`serializable::SerializableRenderBlock::from_block`).

use runtime::message_stream::ToolResultBody;

/// Best-effort one-line preview of a [`ToolResultBody`] for the wire
/// projection.
pub(crate) fn tool_result_preview(body: &ToolResultBody) -> String {
    match body {
        ToolResultBody::Text { content, truncated } => truncated_mark(content, *truncated),
        ToolResultBody::Bash(result) => format!(
            "exit={} stdout_len={} stderr_len={}",
            result.exit_code,
            result.stdout.len(),
            result.stderr.len()
        ),
        ToolResultBody::Read {
            path,
            content,
            truncated,
            ..
        } => format!(
            "{path} ({} bytes){}",
            content.len(),
            trunc_suffix(*truncated)
        ),
        ToolResultBody::Diff(diff) => {
            let old = diff.old_path.as_deref().unwrap_or("<new>");
            let new = diff.new_path.as_deref().unwrap_or("<deleted>");
            format!("{old} -> {new} ({} hunks)", diff.hunks.len())
        }
        ToolResultBody::Listing { entries, truncated } => {
            format!("{} entries{}", entries.len(), trunc_suffix(*truncated))
        }
        ToolResultBody::Declined { reason } | ToolResultBody::NotRun { reason } => reason.clone(),
        ToolResultBody::Generic {
            name,
            content,
            truncated,
        } => format!("{name}: {}", truncated_mark(content, *truncated)),
        ToolResultBody::Todos(items) => {
            let done = items
                .iter()
                .filter(|item| {
                    matches!(
                        item.status,
                        runtime::message_stream::TodoResultStatus::Completed
                    )
                })
                .count();
            format!("todos {done}/{} done", items.len())
        }
    }
}

fn truncated_mark(content: &str, truncated: bool) -> String {
    let mut first_line = content.lines().next().unwrap_or("").to_string();
    if truncated {
        first_line.push_str(" …");
    }
    first_line
}

const fn trunc_suffix(truncated: bool) -> &'static str {
    if truncated { " (truncated)" } else { "" }
}
