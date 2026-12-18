//! Presentation helpers for complete records. Streaming escape state and
//! the shared terminal grammar live in the runtime.

/// Strip terminal escapes from a complete record.
#[must_use]
pub fn strip_ansi(input: &str) -> String {
    runtime::live_output::strip_ansi(input).into_owned()
}

/// A UI label fits on a single line. Preserve the character after an
/// isolated ESC in a plain label, and remove whole CSI and OSC sequences.
#[must_use]
pub fn sanitize_inline(text: &str) -> String {
    let stripped;
    let text = if text.contains("\x1b[") || text.contains("\x1b]") {
        stripped = strip_ansi(text);
        stripped.as_str()
    } else { text };
    if text.bytes().all(|b| b >= 0x20 && b != 0x7f) {
        return text.to_string();
    }
    text.chars()
        .filter(|&ch| ch != '\x1b')
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{sanitize_inline, strip_ansi};

    #[test]
    fn strip_ansi_removes_sgr_sequence() {
        assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m"), "red");
    }

    #[test]
    fn strip_ansi_passes_clean_input() {
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn sanitize_inline_drops_csi_body_and_esc() {
        // Regression: previously the ESC byte became a space and the
        // `[35;92;33M` payload leaked through as visible text.
        let raw = "\u{1b}[35;92;33Mhello\u{1b}[0m";
        assert_eq!(sanitize_inline(raw), "hello");
    }

    #[test]
    fn sanitize_inline_replaces_newline_with_space() {
        assert_eq!(sanitize_inline("a\nb"), "a b");
    }

    #[test]
    fn sanitize_inline_fast_path_returns_clean_input() {
        assert_eq!(sanitize_inline("plain ascii"), "plain ascii");
    }

    #[test]
    fn sanitize_inline_handles_lone_esc() {
        assert_eq!(sanitize_inline("a\u{1b}b"), "ab");
    }
}
