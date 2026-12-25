//! The footer's second row — codex 0.157.1 `bottom_pane/footer.rs`
//! (`left_side_line`, the narrow-width ladder) and
//! `bottom_pane/chat_composer/warning_notice.rs`, on zo's [`Line`].
//!
//! Row one stays [`super::view::footer`] (model · cwd · indicators). This row
//! says what the keys do right now on the left and how many warnings the
//! conversation has shown on the right:
//!
//! ```text
//!   claude-opus-5 high · ~/project
//!   ← for agents · ? for shortcuts                ⚠ 4 warnings · f2 to view
//! ```
//!
//! Keys are bold, their words dim; only the count itself wears the warning
//! colour ([`palette::WARNING_NOTICE`]).
//!
//! While a turn runs the row names the keys that act on it; with a draft in
//! the field it says what Enter and Tab do to the draft instead — Enter adds
//! it to the running turn, Tab queues it as the next turn:
//!
//! ```text
//!   esc stop · ctrl+o details · ctrl+t transcript · ? shortcuts
//!   enter to add to this turn · tab to queue next turn
//! ```

use super::ansi::{Line, Span, Style};
use super::keymap::{KEY_AGENTS, KEY_BACKGROUND, KEY_ENTER, KEY_ESC, KEY_LEFT, KEY_QUEUE, KEY_QUIT_REMINDER, KEY_SHORTCUTS, KEY_TRANSCRIPT, KEY_VIEW, KEY_WARNINGS};
use super::palette;
use super::strings;

/// Codex `ui_consts.rs::FOOTER_INDENT_COLS`.
pub const INDENT: &str = "  ";
/// Codex `warning_notice.rs`: one clear cell at the terminal's right edge.
const BADGE_RIGHT_MARGIN: usize = 1;
/// Codex `chat_composer.rs::render_with_options`: the hint area ends two
/// columns before the badge.
const BADGE_GAP: usize = 2;
/// Codex `warning_notice.rs::warning_notice_layout`: the badge may take half
/// the row, and never less than this.
const BADGE_MIN_BUDGET: usize = 14;

const FOR_AGENTS: &str = " for agents";
const FOR_SHORTCUTS: &str = " for shortcuts";
const TO_QUEUE_NEXT_TURN: &str = " to queue next turn";
const TO_QUEUE: &str = " to queue";
const TO_ADD_TO_THIS_TURN: &str = " to add to this turn";
const TO_ADD: &str = " to add";
const TO_RUN: &str = " to run";
const OR: &str = " or ";
const CLOSE_JOIN: &str = " / ";
const CLOSE: &str = " close";
pub const AGAIN_TO_QUIT: &str = " again to quit";
pub const SEPARATOR: &str = " · ";
const WARNING_MARK: &str = "⚠ ";
const TO_VIEW: &str = " to view";

/// What the left half says — codex `FooterMode`, the states zo has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HintMode {
    /// `ComposerEmpty`: `← for agents · ? for shortcuts`.
    #[default]
    Empty,
    /// `ComposerHasDraft` with no turn running: nothing on the left.
    Draft,
    /// An empty prompt while a turn runs. `to_background`: a shell command
    /// has run a while that the key can send there.
    Running { live_details: bool, to_background: bool },
    /// `ComposerHasDraft` while a turn runs: what Enter does to this draft,
    /// and that Tab queues it as the next turn.
    Queue(EnterKey),
    /// `ShortcutOverlay`: `? / esc close`.
    Overlay,
    /// `QuitShortcutReminder`: `ctrl + c again to quit`.
    QuitReminder,
}

/// What Enter does to a draft while a turn runs (the app's
/// `submit_composer_during_turn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterKey {
    /// Text goes into the running turn's steering queue.
    AddToTurn,
    /// A `/command` runs now.
    RunCommand,
    /// A draft with an image is queued as the next turn, as Tab does: the
    /// steering queue carries text only.
    Queue,
}

impl HintMode {
    /// A queue hint, the open card and the quit reminder keep the row to themselves.
    const fn shows_badge(self) -> bool {
        matches!(self, Self::Empty | Self::Draft | Self::Running { .. })
    }
}

/// Everything the second row reads, as one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FooterHints {
    pub mode: HintMode,
    /// Distinct warnings this conversation has shown; `0` draws no badge.
    pub warnings: usize,
    /// Active background sub-agents; `0` draws no chip.
    pub running_agents: usize,
    /// `run_in_background` shells still running while idle; `0` draws no
    /// chip (t-158340).
    pub running_shells: usize,
}

/// The second footer row at `width` columns.
///
/// Codex's narrow ladder: the whole hint when it fits; for an empty prompt
/// `? for shortcuts` goes first and `← for agents` stays, the queue and close
/// hints take their short words; whatever is left is cut two columns before
/// the badge.
#[must_use]
pub fn hint_row(hints: FooterHints, width: usize) -> Line {
    let badge = if hints.mode.shows_badge() {
        right_badges(hints.warnings, hints.running_agents, hints.running_shells, width)
    } else {
        None
    };
    let badge_at = badge
        .as_ref()
        .map(|badge| width.saturating_sub(badge.width() + BADGE_RIGHT_MARGIN));
    let room = badge_at
        .map_or(width, |at| at.saturating_sub(BADGE_GAP))
        .saturating_sub(INDENT.len());
    let full = left_line(hints.mode, false);
    let left = if full.width() <= room {
        full
    } else {
        left_line(hints.mode, true).truncated(room)
    };
    let mut spans = Vec::new();
    if left.width() > 0 {
        spans.push(Span::raw(INDENT));
        spans.extend(left.spans);
    }
    if let (Some(badge), Some(at)) = (badge, badge_at) {
        let used: usize = spans.iter().map(Span::width).sum();
        spans.push(Span::raw(" ".repeat(at.saturating_sub(used))));
        spans.extend(badge.spans);
    }
    Line::new(spans)
}

/// The left half — codex `footer.rs::left_side_line` for the full words,
/// its narrow fallbacks when `short`.
fn left_line(mode: HintMode, short: bool) -> Line {
    let key = |text: &str| Span::bold(text);
    let words = |text: &str| Span::dim(text);
    let spans = match mode {
        HintMode::Empty if short => vec![key(KEY_LEFT), words(FOR_AGENTS)],
        HintMode::Empty => vec![
            key(KEY_LEFT),
            words(FOR_AGENTS),
            words(SEPARATOR),
            key(KEY_SHORTCUTS),
            words(FOR_SHORTCUTS),
        ],
        HintMode::Draft => Vec::new(),
        HintMode::Running { live_details, to_background } => {
            let mut spans = vec![key(KEY_ESC), words(strings::RUNNING_STOP)];
            if to_background {
                spans.extend([words(SEPARATOR), key(KEY_BACKGROUND), words(strings::RUNNING_BACKGROUND)]);
            }
            spans.extend([
                words(SEPARATOR),
                key(KEY_VIEW),
                words(if live_details { strings::RUNNING_FOLD } else { strings::RUNNING_DETAILS }),
            ]);
            if !short {
                spans.extend([
                    words(SEPARATOR),
                    key(KEY_TRANSCRIPT),
                    words(strings::RUNNING_TRANSCRIPT),
                    words(SEPARATOR),
                    key(KEY_SHORTCUTS),
                    words(strings::RUNNING_SHORTCUTS),
                ]);
            }
            spans
        }
        HintMode::Queue(enter) => {
            let mut spans = match enter {
                EnterKey::AddToTurn => {
                    vec![key(KEY_ENTER), words(if short { TO_ADD } else { TO_ADD_TO_THIS_TURN })]
                }
                EnterKey::RunCommand => vec![key(KEY_ENTER), words(TO_RUN)],
                EnterKey::Queue => vec![key(KEY_ENTER), words(OR)],
            };
            if enter != EnterKey::Queue {
                spans.push(words(SEPARATOR));
            }
            spans.push(key(KEY_QUEUE));
            spans.push(words(if short { TO_QUEUE } else { TO_QUEUE_NEXT_TURN }));
            spans
        }
        HintMode::Overlay if short => vec![key(KEY_ESC), words(CLOSE)],
        HintMode::Overlay => vec![
            key(KEY_SHORTCUTS),
            words(CLOSE_JOIN),
            key(KEY_ESC),
            words(CLOSE),
        ],
        HintMode::QuitReminder => vec![key(KEY_QUIT_REMINDER), words(AGAIN_TO_QUIT)],
    };
    Line::new(spans)
}

/// Codex `warning_notice.rs::warning_notice`: the longest of
/// `⚠ N warnings · f2 to view`, `⚠ N · f2` and `⚠ N` that fits the badge's
/// budget — half the row less its clear cell, at least
/// `BADGE_MIN_BUDGET` — or nothing when not even the count fits.
#[must_use]
pub fn warning_badge(count: usize, width: usize) -> Option<Line> {
    if count == 0 {
        return None;
    }
    let available = width.saturating_sub(BADGE_RIGHT_MARGIN);
    let budget = (available / 2).max(BADGE_MIN_BUDGET).min(available);
    let amber = Style::new().fg(palette::WARNING_NOTICE);
    let plural = if count == 1 { "" } else { "s" };
    let full = Line::new(vec![
        Span::dim(WARNING_MARK),
        Span::new(format!("{count} warning{plural}"), amber),
        Span::dim(SEPARATOR),
        Span::bold(KEY_WARNINGS),
        Span::dim(TO_VIEW),
    ]);
    let compact = Line::new(vec![
        Span::dim(WARNING_MARK),
        Span::new(count.to_string(), amber),
        Span::dim(SEPARATOR),
        Span::bold(KEY_WARNINGS),
    ]);
    let bare = Line::new(vec![Span::dim(WARNING_MARK), Span::new(count.to_string(), amber)]);
    [full, compact, bare]
        .into_iter()
        .find(|line| line.width() <= budget)
}

#[must_use]
pub fn agent_badge(running: usize, width: usize) -> Option<Line> {
    if running == 0 {
        return None;
    }
    let available = width.saturating_sub(BADGE_RIGHT_MARGIN);
    let budget = (available / 2).max(BADGE_MIN_BUDGET).min(available);
    let cyan = Style::new().fg(super::ansi::Color::CYAN);
    let full = Line::new(vec![
        Span::new("◇ ", cyan),
        Span::new(format!("{running} running"), cyan),
        Span::dim(SEPARATOR),
        Span::bold(KEY_AGENTS),
        Span::dim(" agents"),
    ]);
    let compact = Line::new(vec![
        Span::new("◇ ", cyan),
        Span::new(running.to_string(), cyan),
        Span::dim(SEPARATOR),
        Span::bold(KEY_AGENTS),
    ]);
    let bare = Line::new(vec![Span::new("◇ ", cyan), Span::new(running.to_string(), cyan)]);
    [full, compact, bare]
        .into_iter()
        .find(|line| line.width() <= budget)
}

/// The idle shells' chip (t-158340): how many `run_in_background` shells of
/// this session still run after the turn that started them ended. `keyed`
/// adds the key that lists them (t-167212) — the first words to go when the
/// row is short.
#[must_use]
pub fn shell_badge(running: usize, width: usize, keyed: bool) -> Option<Line> {
    if running == 0 {
        return None;
    }
    let available = width.saturating_sub(BADGE_RIGHT_MARGIN);
    let budget = (available / 2).max(BADGE_MIN_BUDGET).min(available);
    let cyan = Style::new().fg(super::ansi::Color::CYAN);
    let noun = if running == 1 { "shell" } else { "shells" };
    let full = Line::new(vec![
        Span::new("$ ", cyan),
        Span::new(format!("{running} {noun} running"), cyan),
    ]);
    let with_key = keyed.then(|| {
        let mut spans = full.spans.clone();
        spans.extend([Span::dim(SEPARATOR), Span::bold(KEY_AGENTS), Span::dim(TO_VIEW)]);
        Line::new(spans)
    });
    let bare = Line::new(vec![Span::new("$ ", cyan), Span::new(running.to_string(), cyan)]);
    with_key
        .into_iter()
        .chain([full, bare])
        .find(|line| line.width() <= budget)
}

/// The chips at the right of the row, in order — helpers, shells, warnings —
/// joined while they fit half the row; past that the later one stands alone,
/// so a warning is never the one dropped.
///
/// The shells' chip names the key that lists them where the helpers' chip
/// does not name it already (t-167212), and only while every chip that
/// stands without those words still stands with them.
fn right_badges(
    warnings: usize,
    running_agents: usize,
    running_shells: usize,
    width: usize,
) -> Option<Line> {
    let available = width.saturating_sub(BADGE_RIGHT_MARGIN);
    let budget = (available / 2).max(BADGE_MIN_BUDGET).min(available);
    let beside = |left: Line, right: Line| {
        let mut spans = left.spans;
        spans.push(Span::dim(SEPARATOR));
        spans.extend(right.spans);
        Line::new(spans)
    };
    if running_agents == 0 {
        match (shell_badge(running_shells, width, true), warning_badge(warnings, width)) {
            (Some(shells), None) => return Some(shells),
            (Some(shells), Some(warning)) if shells.width() + SEPARATOR.len() + warning.width() <= budget => {
                return Some(beside(shells, warning));
            }
            _ => {}
        }
    }
    [
        agent_badge(running_agents, width),
        shell_badge(running_shells, width, false),
        warning_badge(warnings, width),
    ]
    .into_iter()
    .flatten()
    .reduce(|left, right| {
        if left.width() + SEPARATOR.len() + right.width() <= budget {
            beside(left, right)
        } else {
            right
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{hint_row, warning_badge, EnterKey, FooterHints, HintMode};
    use crate::tui::ansi::{Color, Style};
    use crate::tui::palette;

    fn row(mode: HintMode, warnings: usize, width: usize) -> String {
        hint_row(
            FooterHints {
                mode,
                warnings,
                running_agents: 0,
                running_shells: 0,
            },
            width,
        )
        .plain()
    }

    #[test]
    fn each_mode_says_what_the_keys_do_now() {
        assert_eq!(row(HintMode::Empty, 0, 80), "  ← for agents · ? for shortcuts");
        assert_eq!(row(HintMode::Draft, 0, 80), "");
        assert_eq!(row(HintMode::Queue(EnterKey::AddToTurn), 0, 80), "  enter to add to this turn · tab to queue next turn");
        assert_eq!(row(HintMode::Queue(EnterKey::RunCommand), 0, 80), "  enter to run · tab to queue next turn");
        assert_eq!(row(HintMode::Queue(EnterKey::Queue), 0, 80), "  enter or tab to queue next turn");
        assert_eq!(row(HintMode::Overlay, 0, 80), "  ? / esc close");
        assert_eq!(row(HintMode::QuitReminder, 0, 80), "  ctrl + c again to quit");
    }

    /// Codex's narrow ladder: `? for shortcuts` goes first and `← for
    /// agents` stays; the queue and close hints have their short words.
    #[test]
    fn a_narrow_row_drops_the_shortcuts_hint_before_the_agents_hint() {
        assert_eq!(row(HintMode::Empty, 0, 32), "  ← for agents · ? for shortcuts");
        assert_eq!(row(HintMode::Empty, 0, 31), "  ← for agents");
        assert_eq!(row(HintMode::Empty, 0, 8), "  ← for…");
        let add = HintMode::Queue(EnterKey::AddToTurn);
        assert_eq!(row(add, 0, 52), "  enter to add to this turn · tab to queue next turn");
        assert_eq!(row(add, 0, 51), "  enter to add · tab to queue");
        assert_eq!(row(HintMode::Queue(EnterKey::Queue), 0, 30), "  enter or tab to queue");
        assert_eq!(row(HintMode::Overlay, 0, 14), "  esc close");
    }

    #[test]
    fn an_empty_running_prompt_names_the_live_toggle_at_both_widths() {
        for (live_details, word) in [(false, "details"), (true, "fold")] {
            let mode = HintMode::Running { live_details, to_background: false };
            assert_eq!(row(mode, 0, 80), format!("  esc stop · ctrl+o {word} · ctrl+t transcript · ? shortcuts"));
            assert_eq!(row(mode, 0, 32), format!("  esc stop · ctrl+o {word}"));
            let with_badge = row(mode, 2, 40);
            assert!(with_badge.starts_with(&format!("  esc stop · ctrl+o {word}")));
            assert!(with_badge.ends_with("⚠ 2 · f2"));
        }
    }

    #[test]
    fn a_command_that_can_go_to_the_background_names_its_key_beside_stop() {
        let mode = HintMode::Running { live_details: false, to_background: true };
        assert_eq!(row(mode, 0, 100), "  esc stop · ctrl+b background · ctrl+o details · ctrl+t transcript · ? shortcuts");
        assert_eq!(row(mode, 0, 80), "  esc stop · ctrl+b background · ctrl+o details");
    }

    #[test]
    fn the_badge_stands_right_with_one_clear_cell_and_falls_back_in_three_steps() {
        let wide = row(HintMode::Empty, 3, 80);
        assert!(wide.ends_with("⚠ 3 warnings · f2 to view"), "{wide:?}");
        assert_eq!(wide.chars().count(), 79, "one clear cell at the right edge: {wide:?}");
        assert!(wide.starts_with("  ← for agents · ? for shortcuts "), "{wide:?}");
        assert!(row(HintMode::Draft, 1, 80).ends_with("⚠ 1 warning · f2 to view"));
        // Half of 39 is 19: the long words do not fit, the key does.
        let narrow = row(HintMode::Empty, 2, 40);
        assert!(narrow.ends_with("⚠ 2 · f2"), "{narrow:?}");
        assert!(narrow.starts_with("  ← for agents "), "{narrow:?}");
        assert!(!narrow.contains("shortcuts"), "{narrow:?}");
        assert_eq!(warning_badge(12, 16).map(|line| line.plain()), Some("⚠ 12 · f2".to_string()));
        assert_eq!(warning_badge(12, 8).map(|line| line.plain()), Some("⚠ 12".to_string()));
        assert_eq!(warning_badge(12, 4), None);
    }

    #[test]
    fn the_badge_yields_to_the_queue_the_card_and_the_quit_reminder() {
        assert_eq!(row(HintMode::Queue(EnterKey::AddToTurn), 2, 80), "  enter to add to this turn · tab to queue next turn");
        assert_eq!(row(HintMode::Overlay, 2, 80), "  ? / esc close");
        assert_eq!(row(HintMode::QuitReminder, 2, 80), "  ctrl + c again to quit");
        assert!(row(HintMode::Draft, 2, 80).trim_start().starts_with("⚠ 2 warnings"));
    }

    #[test]
    fn keys_are_bold_words_dim_and_only_the_count_wears_the_warning_colour() {
        let line = hint_row(
            FooterHints {
                mode: HintMode::Empty,
                warnings: 3,
                running_agents: 0,
                running_shells: 0,
            },
            80,
        );
        let style_of = |text: &str| {
            line.spans
                .iter()
                .find(|span| span.text == text)
                .unwrap_or_else(|| panic!("no span {text:?} in {:?}", line.spans))
                .style
        };
        assert_eq!(style_of("←"), Style::new().bold());
        assert_eq!(style_of(" for agents"), Style::new().dim());
        assert_eq!(style_of("?"), Style::new().bold());
        assert_eq!(style_of("⚠ "), Style::new().dim());
        assert_eq!(style_of("3 warnings"), Style::new().fg(palette::WARNING_NOTICE));
        assert_eq!(style_of("f2"), Style::new().bold());
        assert_eq!(style_of(" to view"), Style::new().dim());
        assert_eq!(
            crate::tui::ansi::Role::Warning.terminal_color(),
            Color::Rgb(196, 167, 103)
        );
    }

    #[test]
    fn idle_agent_badge_shows_running_count_and_respects_zero() {
        let plain = hint_row(
            FooterHints {
                mode: HintMode::Empty,
                warnings: 0,
                running_agents: 2,
                running_shells: 0,
            },
            80,
        )
        .plain();
        assert!(plain.ends_with("◇ 2 running · alt+a agents"), "{plain:?}");
        assert_eq!(row(HintMode::Empty, 0, 80), "  ← for agents · ? for shortcuts");
    }

    /// The idle row says a `run_in_background` shell still runs (t-158340):
    /// a turn that ended on one looked finished while its test ran for six
    /// minutes. Beside the helpers' chip when both fit; a warning still wins
    /// the narrow row.
    #[test]
    fn idle_shell_badge_says_background_shells_still_run() {
        let with = |running_agents, running_shells, warnings, width| {
            hint_row(
                FooterHints {
                    mode: HintMode::Empty,
                    warnings,
                    running_agents,
                    running_shells,
                },
                width,
            )
            .plain()
        };
        let one = with(0, 1, 0, 80);
        assert!(one.ends_with("$ 1 shell running · alt+a to view"), "{one:?}");
        let two = with(0, 2, 0, 80);
        assert!(two.ends_with("$ 2 shells running · alt+a to view"), "{two:?}");
        let both = with(1, 2, 0, 120);
        assert!(both.ends_with("◇ 1 running · alt+a agents · $ 2 shells running"), "{both:?}");
        let warned = with(0, 1, 2, 40);
        assert!(warned.ends_with("⚠ 2 · f2"), "{warned:?}");
        assert_eq!(with(0, 0, 0, 80), "  ← for agents · ? for shortcuts");
    }

    /// The shells' chip names the key that lists them (t-167212, Claude
    /// Code's `↓ to manage`). Short of room the key goes first, then the
    /// words; it never costs another chip its place, and where the helpers'
    /// chip names the same key it is not said twice.
    #[test]
    fn the_shell_chip_names_its_key_and_gives_it_up_first() {
        let with = |running_agents, running_shells, warnings, width| {
            hint_row(
                FooterHints {
                    mode: HintMode::Empty,
                    warnings,
                    running_agents,
                    running_shells,
                },
                width,
            )
            .plain()
        };
        // `$ 1 shell running · alt+a to view` is 33 columns: a chip may take
        // half the row less its clear cell, 33 of 67 columns, 32 of 66.
        assert!(with(0, 1, 0, 67).ends_with("  $ 1 shell running · alt+a to view"));
        assert!(with(0, 1, 0, 66).ends_with("  $ 1 shell running"));
        assert!(with(0, 1, 0, 30).ends_with("  $ 1"));
        // Beside a warning: both chips with the key where they fit together,
        // both without it where only that fits — never the warning alone.
        assert!(with(0, 2, 3, 160).ends_with("$ 2 shells running · alt+a to view · ⚠ 3 warnings · f2 to view"));
        assert!(with(0, 2, 3, 120).ends_with("  $ 2 shells running · ⚠ 3 warnings · f2 to view"));
        assert!(!with(1, 1, 0, 160).contains("to view"), "{:?}", with(1, 1, 0, 160));
    }
}
