//! `NO_COLOR` 판정 — `-p` 글과 TUI 가 같은 규칙으로 읽는다.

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
