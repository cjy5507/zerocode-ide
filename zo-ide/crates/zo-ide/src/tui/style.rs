//! The transcript marks and layout settings used by the interactive renderer.
//! Layout is chosen once at startup. The field keeps the prompt mark that
//! the window reads when it sends input to a running turn.

use std::sync::OnceLock;

use crate::preferences::Preferences;

/// The marks zo puts at the head of its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    /// Before an answer's first row.
    pub answer: &'static str,
    /// Before the person's words.
    pub user: &'static str,
    /// Before the thinking header.
    pub thinking: &'static str,
    /// A finished tool's row.
    pub tool_done: &'static str,
    /// A failed tool's row (the colour says which).
    pub tool_failed: &'static str,
    /// The first row hung under a tool's row.
    pub result_first: &'static str,
    /// Every later hung row — as wide as [`Self::result_first`].
    pub result_rest: &'static str,
    /// Before the footer's permission word (`Full Access`).
    pub permission_mark: &'static str,
    /// The fixed mark beside the working row.
    pub working: &'static str,
    /// Between the working row's seconds and its interrupt key.
    pub dot: &'static str,
}

/// How a finished turn stands in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConversationView {
    /// A row a step, as every step happened — what `ctrl+o` opens.
    #[default]
    Full,
    /// Compact tool results in chronological order under their preambles.
    Turns,
}

impl ConversationView {
    /// The setting's word, as `conversationView` spells it.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "turns" => Some(Self::Turns),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    /// The other view — what `ctrl+o` turns to.
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Full => Self::Turns,
            Self::Turns => Self::Full,
        }
    }
}

/// The start page's column when `maxProseWidth` says nothing: the window's
/// new-conversation page stands in a centred column (2026-11-10), however
/// wide the conversation's prose runs.
pub const START_COLUMN: usize = 100;

/// The layouts and switches, fixed for the process.
///
/// Each switch is a setting of its own that a person turns alone, so they
/// stay booleans: an enum of them would have to name every combination.
///
/// The default is what a process that never chose draws — a test, the pipe
/// front: every layout a setting turns off turned off (`conversationView:
/// "full"`, `startScreen: "line"`, `maxProseWidth: 0`, `showThinking`), so it
/// is a screen a person can have.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    /// Code blocks start at column 0, so a mouse copy carries no indent.
    pub flush_code: bool,
    /// The working line holds still: no shimmer, no spinner frames.
    pub reduce_motion: bool,
    /// An empty conversation is a start page — the field in the middle, the
    /// conversations to continue under it (`tui::start`) — unless
    /// `startScreen` says `"line"`.
    pub start_page: bool,
    /// How a finished turn stands when the session opens; `ctrl+o` turns it.
    pub view: ConversationView,
    /// The widest prose and tool rows are drawn, or `None` for the pane's
    /// width — what they take unless `maxProseWidth` names a width. Tables,
    /// code and command output keep the pane's width.
    pub prose_width: Option<usize>,
    /// The start page's column, centred where the field may stand in:
    /// `maxProseWidth` when it names a width, else [`START_COLUMN`]; `None`
    /// (`maxProseWidth: 0`) for the pane's width.
    pub start_column: Option<usize>,
    /// A finished thinking block stands as one row — how long it took and
    /// what it was about — until `/thinking` asks for it whole, when
    /// `showThinking` says nothing.
    pub thinking_line: bool,
}

impl Look {
    /// `width` cut to the reading width: what prose and tool rows wrap to.
    #[must_use]
    pub fn reading_width(self, width: usize) -> usize {
        self.prose_width.map_or(width, |cap| width.min(cap))
    }
}

static LOOK: OnceLock<Look> = OnceLock::new();

impl Look {
    /// The interactive front's look, as zo's settings set it.
    #[must_use]
    pub fn chosen(preferences: &Preferences) -> Self {
        let start_column = preferences.max_prose_width.unwrap_or(START_COLUMN);
        Self {
            flush_code: preferences.code_blocks_flush.unwrap_or(false),
            reduce_motion: preferences.reduce_motion.unwrap_or(false),
            start_page: preferences.start_screen.as_deref().map(str::trim) != Some("line"),
            view: preferences
                .conversation_view
                .as_deref()
                .and_then(ConversationView::parse)
                .unwrap_or(ConversationView::Turns),
            prose_width: preferences.max_prose_width.filter(|width| *width > 0),
            start_column: (start_column > 0).then_some(start_column),
            thinking_line: preferences.show_thinking.is_none(),
        }
    }
}

/// Fix this process's look. The interactive front calls it once, before its
/// first frame; a second call changes nothing.
pub fn init(preferences: &Preferences) {
    let _ = LOOK.set(Look::chosen(preferences));
}

/// This process's look — [`Look::default`] until [`init`] ran.
#[must_use]
pub fn current() -> Look {
    LOOK.get().copied().unwrap_or_default()
}

/// The glyphs zo draws its rows with.
#[must_use]
pub const fn glyphs() -> Glyphs {
    // The composer keeps zo's `›`: the window reads `│› ` to know the field
    // is empty before it types at a running turn (`zerocode-shell`
    // `composer_empty::observed`).
    Glyphs {
        answer: "⏺ ",
        user: "> ",
        thinking: "✻ ",
        tool_done: "⏺",
        tool_failed: "⏺",
        result_first: "  ⎿ ",
        result_rest: "    ",
        permission_mark: "⏵⏵",
        working: "✻",
        dot: "·",
    }
}

/// Names, to a fresh run of this test binary, that it is the run a test
/// asked for — where the look can be fixed once without reaching any other
/// test.
#[cfg(test)]
const FRESH_RUN_ENV: &str = "ZO_TUI_LOOK_FRESH_RUN";

/// Whether this is the fresh run `test` (its path inside the crate) asked
/// for. In the asking run it starts that run, asserts it passed, and answers
/// `false`, so the test body runs only where a look may be fixed.
#[cfg(test)]
pub(crate) fn in_fresh_run(test: &str) -> bool {
    in_fresh_run_with(test, &[])
}

/// [`in_fresh_run`], with `env` set in the fresh run — the colour depth a
/// test draws at (`COLORTERM`), which the screen reads from the environment.
#[cfg(test)]
pub(crate) fn in_fresh_run_with(test: &str, env: &[(&str, &str)]) -> bool {
    in_fresh_run_with_and_without(test, env, &[])
}

/// [`in_fresh_run_with`], with the variables `unset` taken out of the fresh
/// run's environment as well — one read by its presence alone
/// (`WT_SESSION`) cannot be told "no" by a value.
#[cfg(test)]
pub(crate) fn in_fresh_run_with_and_without(test: &str, env: &[(&str, &str)], unset: &[&str]) -> bool {
    if std::env::var_os(FRESH_RUN_ENV).is_some() {
        return true;
    }
    let mut command = std::process::Command::new(std::env::current_exe().expect("this test binary"));
    for name in unset {
        command.env_remove(name);
    }
    let output = command
        .arg(test)
        .args(["--exact", "--nocapture", "--test-threads=1"])
        .env(FRESH_RUN_ENV, "1")
        .env_remove(super::theme::THEME_ENV)
        .env_remove(super::ground::TERMINAL_BACKGROUND_ENV)
        .env_remove(super::ground::COLORFGBG_ENV)
        // A colourless shell's `NO_COLOR` would draw every fresh run
        // without colour; a test that wants it names it in `env`.
        .env_remove("NO_COLOR")
        .envs(env.iter().copied())
        .output()
        .expect("run the test alone");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains(" 1 passed;"),
        "{test}, run alone:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[cfg(test)]
mod tests {
    use super::Look;
    use crate::preferences::Preferences;

    #[test]
    fn an_undecided_process_draws_a_marks_screen_a_person_can_set() {
        let set = Preferences {
            start_screen: Some("line".into()),
            conversation_view: Some("full".into()),
            max_prose_width: Some(0),
            show_thinking: Some(true),
            ..Preferences::default()
        };
        assert_eq!(Look::default(), Look::chosen(&set));
    }

    #[test]
    fn every_hung_row_lines_up_under_the_first() {
        let glyphs = super::glyphs();
        assert_eq!(glyphs.result_first.chars().count(), glyphs.result_rest.chars().count());
    }

    #[test]
    fn the_new_layouts_are_the_marks_looks_and_a_setting_away() {
        use super::ConversationView;
        let marks = Look::chosen(&Preferences::default());
        assert!(marks.start_page);
        assert_eq!(marks.view, ConversationView::Turns);
        assert_eq!(marks.prose_width, None, "prose takes the pane unless maxProseWidth names a width");
        assert_eq!(marks.reading_width(201), 201);
        let capped = Look::chosen(&Preferences { max_prose_width: Some(100), ..Preferences::default() });
        assert_eq!(capped.prose_width, Some(100), "a width set in maxProseWidth is the reading width");
        assert_eq!(capped.reading_width(201), 100);
        assert_eq!(capped.reading_width(80), 80);
        assert_eq!(marks.start_column, Some(super::START_COLUMN), "the start page keeps its centred column");
        assert_eq!(capped.start_column, Some(100));
        assert!(marks.thinking_line);
        let asked = Preferences { show_thinking: Some(true), ..Preferences::default() };
        assert!(!Look::chosen(&asked).thinking_line, "an explicit showThinking keeps the whole block");

        let set = Preferences {
            start_screen: Some("line".into()),
            conversation_view: Some("full".into()),
            max_prose_width: Some(0),
            ..Preferences::default()
        };
        let look = Look::chosen(&set);
        assert!(!look.start_page);
        assert_eq!(look.view, ConversationView::Full);
        assert_eq!(look.prose_width, None);
        assert_eq!(look.reading_width(201), 201);
        assert_eq!(look.start_column, None, "maxProseWidth 0 gives the start page the pane");
    }

    #[test]
    fn the_switches_are_off_unless_set() {
        let look = Look::chosen(&Preferences::default());
        assert!(!look.flush_code && !look.reduce_motion);
        let set = Preferences {
            code_blocks_flush: Some(true),
            reduce_motion: Some(true),
            ..Preferences::default()
        };
        let look = Look::chosen(&set);
        assert!(look.flush_code && look.reduce_motion);
    }
}
