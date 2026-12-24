//! What a turn READ, as the recall seat's hindsight label reads it: the path
//! a tool call opened, so the label can say whether the note the seat put
//! first was read.

/// Only the dedicated reader, or a shell command the existing dispatcher
/// proves equivalent to it, witnesses a read. An edit or a path substring
/// says nothing about which note was read.
pub(super) fn read_path(name: &str, input: &str) -> Option<String> {
    let input: serde_json::Value = serde_json::from_str(input).ok()?;
    let name = crate::aliases::canonical_tool_name(name);
    if name == crate::file_tools::READ_FILE_TOOL_NAME {
        return serde_json::from_value::<crate::file_tools::ReadFileInput>(input)
            .ok()
            .map(|read| read.path);
    }
    if name != crate::aliases::canonical_tool_name("Bash") {
        return None;
    }
    match crate::bash_redirect::dedicated_read_for(input.get("command")?.as_str()?) {
        Some(crate::bash_redirect::DedicatedRead::ReadFile { path, .. }) => Some(path),
        _ => None,
    }
}
