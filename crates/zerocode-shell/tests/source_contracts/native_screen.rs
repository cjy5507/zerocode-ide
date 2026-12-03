//! The Rust terminal window's channel (t-124579), held by its text: what a
//! window says goes to the page's own commands, only the person's open starts
//! it, and with none open the page's notices and a terminal's end are as they
//! were. The channel's behaviour is the module's own tests
//! (`native_screen::tests`); these hold what those tests cannot reach — the
//! door to the page's commands needs the running window.

use super::quiet_children::{code_only, shell_sources};
use super::support::{block_after, strip_rust_comments};

const NATIVE: &str = include_str!("../../src/native_screen.rs");
const MAIN: &str = include_str!("../../src/main.rs");
const SELF_SURFACE: &str = include_str!("../../src/computer_use/self_surface.rs");
const PANE_RUNTIME: &str = include_str!("../../src/pane_runtime.rs");
const SHELL_RUNTIME: &str = include_str!("../../src/shell_runtime.rs");

/// The module as it ships: its test module and every comment left out.
fn shipped_native() -> String {
    strip_rust_comments(
        NATIVE
            .split_once("#[cfg(test)]")
            .map_or(NATIVE, |(shipped, _)| shipped),
    )
}

/// `text` on one line, so a call reads the same however it is wrapped.
fn flat(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(", )", ")")
}

/// One method of the door to the page's commands, cut from the others, on
/// one line.
fn door_method(method: &str) -> String {
    let shipped = shipped_native();
    let door = block_after(&shipped, "impl Door for Commands {");
    flat(block_after(door, &format!("fn {method}(")))
}

/// Each line a window says reaches the page's own command for it, called as
/// the page's input calls it — a committed text as the person's (`human`),
/// no composer chip, the hand the line said — and the module spells no input
/// of its own: the bytes a window's key writes are the bytes the page's key
/// writes, because they are written by the same function. Each of the door's
/// methods is held to its own command: a paste that went as committed text
/// would pass by the paste's brackets as the person's typing.
#[test]
fn a_windows_line_reaches_the_pages_own_command() {
    for (method, call) in [
        (
            "key",
            "crate::cmd::term_key( self.app.clone(), self.app.state(), Hand(hand), self.term, press, None)",
        ),
        (
            "text",
            "crate::cmd::term_text( self.app.clone(), self.app.state(), Hand(hand), self.term, text, Some(true))",
        ),
        (
            "paste",
            "crate::cmd::term_paste( self.app.clone(), self.app.state(), Hand(hand), self.term, text, None)",
        ),
        (
            "scroll",
            "crate::cmd::term_scroll(self.app.state(), self.term, lines)",
        ),
        (
            "focus",
            "crate::cmd::term_focus(self.app.state(), self.term, focused)",
        ),
        (
            "mouse",
            "crate::cmd::term_mouse(self.app.state(), self.term, event)",
        ),
        (
            "lines",
            "crate::cmd::term_lines(self.app.state(), self.term, from, to)",
        ),
        (
            "pull",
            "crate::cmd::board::pulled_bytes( state.watched_terms(), state.terminals(), &self.label, Some(resync))",
        ),
    ] {
        let body = door_method(method);
        assert!(
            body.contains(call),
            "the window's `{method}` no longer calls `{call}`:\n{body}"
        );
    }
    let shipped = shipped_native();
    for spelled in [
        "encode_key(",
        "encode_paste(",
        "encode_focus(",
        "encode_mouse(",
        "write_input(",
        "human_write(",
        "chip_write(",
        "renew_the_room(",
    ] {
        assert!(
            !shipped.contains(spelled),
            "the window's channel spells `{spelled}` itself, so what it writes can drift \
             from what the page's command writes"
        );
    }
}

/// A window that ends leaves nothing behind: the door forgets its own
/// label's declaration, and the open reaps its process once its output has
/// ended. The module's tests drive a door of their own and reap the program
/// they start themselves, so these two are held here.
#[test]
fn an_ended_window_leaves_no_declaration_and_no_process() {
    let closed = door_method("closed");
    assert!(
        closed.contains("self.app .state::<AppState>() .watched_terms() .remove(&self.label);"),
        "an ended window's declaration stays:\n{closed}"
    );
    let open = flat(block_after(
        &shipped_native(),
        "pub(crate) fn open_native_term(",
    ));
    assert!(
        open.contains("move || { let _ = child.wait(); }"),
        "an ended window's process is never reaped:\n{open}"
    );
}

/// The window is started by the person's own open alone: the command is on
/// the person-only list, nothing but the window's invoke handler names it, it
/// starts the one file the setting names only after that file is checked,
/// and the program gets no argument, environment or folder of the window's
/// choosing.
#[test]
fn only_the_persons_open_starts_the_window_and_only_the_settings_file() {
    let person_only = {
        let opens = "pub(crate) const PERSON_ONLY_COMMANDS: &[&str] = &[";
        let at = SELF_SURFACE.find(opens).expect("the person-only list") + opens.len();
        &SELF_SURFACE[at..at + SELF_SURFACE[at..].find("];").expect("the list closes")]
    };
    assert!(
        person_only.contains("\"open_native_term\","),
        "an agent's press may start the Rust terminal window"
    );

    let handlers = {
        let at = MAIN
            .find("tauri::generate_handler![")
            .expect("the window registers its commands");
        &MAIN[at..at + MAIN[at..].find("]))").expect("the list closes")]
    };
    assert_eq!(
        handlers.matches("native_screen::open_native_term,").count(),
        1,
        "the open is not registered once"
    );
    assert_eq!(
        code_only(MAIN).matches("open_native_term").count(),
        1,
        "main.rs names the open outside its invoke handler, so something starts the window \
         by itself"
    );
    for (name, source) in shell_sources() {
        if name == "native_screen.rs" || name == "main.rs" {
            continue;
        }
        assert!(
            !code_only(&source).contains("open_native_term"),
            "{name} calls the open, so the window starts on a road the person did not take"
        );
    }

    let shipped = shipped_native();
    let open = block_after(&shipped, "pub(crate) fn open_native_term(");
    let read = open
        .find(".native_terminal_window")
        .expect("the open no longer reads the setting");
    let checked = open
        .find("helper_to_launch(&setting)?")
        .expect("the open no longer checks the setting's file");
    let started = open
        .find("start(&program)?")
        .expect("the open no longer starts the file it checked");
    assert!(
        read < checked && checked < started,
        "the open starts something before the setting's file is checked:\n{open}"
    );
    let start = flat(block_after(&shipped, "fn start("));
    assert!(
        start.contains("SealedCommand::from(crate::proc::quiet_command(program))")
            && start.contains(".spawn()"),
        "the window is no longer started as the file it was given:\n{start}"
    );
    // So off — the setting refused — no process starts: the module's one
    // spawn is in `start`, and `start` is named twice, where it is declared
    // and where the open calls it after the setting's file is checked.
    let named = shipped
        .match_indices("start(")
        .filter(|(at, _)| !shipped[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        .count();
    assert!(
        shipped.matches(".spawn()").count() == 1 && named == 2,
        "the window starts on a road other than the person's open:\n{shipped}"
    );
    for handed in [".arg(", ".args(", ".env(", ".envs(", ".current_dir("] {
        assert!(
            !shipped.contains(handed),
            "the window is started with `{handed}`: only the file the setting names starts, \
             as it is"
        );
    }
}

/// With no window open nothing the page hears changes: a webview's notice is
/// told after one comparison and no lock, by the event it always was; and a
/// terminal's end lets its windows go from the one place the window forgets
/// a terminal, whichever road ended it.
#[test]
fn a_webviews_notice_and_a_terminals_end_are_as_they_were() {
    let telling = block_after(
        PANE_RUNTIME,
        "impl zerocode_pty::DirtyNotices for WebviewNotices<'_> {",
    );
    let asked = telling
        .find("if crate::native_screen::tell_dirty(label) {")
        .expect("a window's notice is no longer kept from the webviews");
    let emitted = telling
        .find("let _ = app.emit(&dirty_event_for(label), ());")
        .expect("a webview is no longer told");
    assert!(
        asked < emitted,
        "a webview hears a window's notice:\n{telling}"
    );

    let shipped = shipped_native();
    let told = block_after(&shipped, "pub(crate) fn tell_dirty(");
    let compared = told
        .find("if !label.starts_with(LABEL_PREFIX) {")
        .expect("a webview's label is no longer told apart");
    let locked = told
        .find("screens()")
        .expect("a window's notice is not queued");
    assert!(
        compared < locked,
        "a webview's notice takes the windows' lock:\n{told}"
    );
    assert!(
        !shipped.contains(".emit("),
        "the window's channel tells the webviews something of its own"
    );

    let forgetting = block_after(SHELL_RUNTIME, "pub(super) fn forget_term_state(");
    assert!(
        forgetting.contains("crate::native_screen::term_gone(term);"),
        "a terminal that ended leaves its Rust windows open"
    );
}
