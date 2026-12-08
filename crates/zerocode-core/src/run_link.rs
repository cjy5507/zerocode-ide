//! A row of zo's run list, opened by a click in the window (t-167212).
//!
//! zo draws each row of the run list under its prompt as an OSC 8 link to
//! [`SCHEME`] and the row's id — a helper's agent id or a shell's task id.
//! The window answers a click on one by calling [`OPEN_METHOD`] on the zo
//! channel of the pane that drew it. Nothing is typed into the pane, and zo
//! opens the row only while its own list still holds that id.

/// The head of the link a run list row carries.
pub const SCHEME: &str = "zo-task://";

/// The channel method the window calls for a click: params `id` (the
/// channel's session id, which it must name) and `run` (the row's id).
pub const OPEN_METHOD: &str = "session.open_run";

/// The key under `session.capabilities`' `support` by which zo says it takes
/// [`OPEN_METHOD`]: the window calls it on no other zo.
pub const SUPPORT_KEY: &str = "open_run";

/// Whether `id` may stand in a run link: what a helper's id (`agent-<digits>`)
/// and a shell's id (`task_<hex>_<n>`) are made of — ASCII letters, digits,
/// `_`, `-` and `.`, at most 80 of them. Nothing that could end the address
/// or start another part of it (`/`, `?`, `#`, a space) is one.
#[must_use]
pub fn is_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::is_run_id;

    #[test]
    fn a_run_id_is_a_helpers_or_a_shells_id_and_nothing_else() {
        for id in ["agent-1796736272339000123", "task_6757a1b2_3", "a.b-c_d"] {
            assert!(is_run_id(id), "{id}");
        }
        let long = "a".repeat(81);
        for id in [
            "",
            "1/2",
            "a b",
            "a?b",
            "a#b",
            "a:b",
            "１",
            "a\u{1b}b",
            long.as_str(),
        ] {
            assert!(!is_run_id(id), "{id:?}");
        }
    }
}
