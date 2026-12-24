//! The `?` card — codex 0.157.1 `bottom_pane/shortcut_overlay.rs` and the
//! column flow of `shortcut_help.rs`, listing zo's own keys.
//!
//! Three groups (Compose · Session · Transcript) flow into three, two or one
//! column by width; zo's keep-list of slash commands
//! ([`super::view::shortcut_card`]) follows where codex prints
//! `/keymap customize`. A key zo does not have is not on the card.

use super::ansi::{Line, Span, Style};
use super::footer_hints::INDENT;
use super::keymap::{self, BINDINGS, KEY_HISTORY, KEY_MENTION, KEY_SCROLL, KEY_SLASH, KEY_TRANSCRIPT_ENDS};
use super::palette;
use super::strings;

/// Codex `shortcut_help.rs::COLUMN_GAP`.
const COLUMN_GAP: usize = 4;
/// Codex `shortcut_help.rs::Group::lines`: two cells between a key and its
/// action.
const KEY_GAP: usize = 2;
/// Codex `shortcut_overlay.rs::render` when the card is taller than its room.
pub use strings::SHORTCUTS_CUT as CUT_NOTICE;

/// The conversation actions offered beside a completed answer, each with the
/// word the row names it by. Native slash commands, so terminal selection and
/// scrolling stay native.
pub(crate) const CONVERSATION_ACTIONS: [(&str, &str); 3] =
    [("/find", "search"), ("/diff", "changes"), ("/rewind", "restore")];

/// The approved conversation actions sit beside a completed answer.
pub(crate) fn conversation_actions(width: usize) -> Vec<Line> {
    let mut spans = vec![Span::raw(INDENT)];
    for (index, (command, word)) in CONVERSATION_ACTIONS.iter().enumerate() {
        let tail = if index + 1 < CONVERSATION_ACTIONS.len() { " · " } else { "" };
        spans.push(Span::bold(*command));
        spans.push(Span::dim(format!(" {word}{tail}")));
    }
    super::wrap::wrap_line(&Line::new(spans), width, &Span::raw(INDENT))
}

struct Group {
    title: &'static str,
    entries: Vec<(&'static str, &'static str)>,
}

impl Group {
    /// Codex `Group::lines`: a bold title, then each key in the command
    /// colour, padded to the group's longest key and [`KEY_GAP`].
    fn lines(&self) -> Vec<Line> {
        let key_width = self
            .entries
            .iter()
            .map(|(key, _)| Span::raw(*key).width())
            .max()
            .unwrap_or(0);
        let mut lines = vec![Line::new(vec![Span::bold(self.title)])];
        for (key, action) in &self.entries {
            let key = Span::new(*key, Style::new().fg(palette::COMMAND_TOKEN));
            let padding = " ".repeat(key_width.saturating_sub(key.width()) + KEY_GAP);
            lines.push(Line::new(vec![key, Span::raw(padding), Span::raw(*action)]));
        }
        lines
    }
}

/// zo's keys, in codex's three groups. Only keys zo binds are listed: idle
/// Tab completes the popup rather than sending, so Tab is on the card only
/// while a turn runs and it queues.
fn groups(running: bool) -> [Group; 3] {
    let entries = |group| {
        BINDINGS.iter()
            .filter(move |binding| binding.group == group && binding.available(running) && binding.told())
            .map(|binding| (binding.key_label(), binding.description(running)))
    };
    [
        Group {
            title: strings::SHORTCUTS_COMPOSE,
            entries: [(KEY_SLASH, strings::SHORTCUT_COMMANDS), (KEY_MENTION, strings::SHORTCUT_MENTION)]
                .into_iter()
                .chain(entries(keymap::Group::Compose))
                .chain([(KEY_HISTORY, strings::SHORTCUT_HISTORY)])
                .collect(),
        },
        Group {
            title: strings::SHORTCUTS_SESSION,
            entries: entries(keymap::Group::Session).collect(),
        },
        Group {
            title: strings::SHORTCUTS_TRANSCRIPT,
            entries: entries(keymap::Group::Transcript)
                .chain([
                    (KEY_SCROLL, strings::SHORTCUT_SCROLL),
                    (KEY_TRANSCRIPT_ENDS, strings::SHORTCUT_TRANSCRIPT_ENDS),
                ])
                .collect(),
        },
    ]
}

/// The card at `width` columns; `running` picks the words a turn changes
/// (Tab queues, Ctrl+C interrupts). A row longer than `width` is cut.
#[must_use]
pub fn card(width: usize, running: bool) -> Vec<Line> {
    rows(width, running).into_iter().map(|row| row.truncated(width)).collect()
}

/// The `/help` cell: the rows of [`card`] with nothing cut — a longer one
/// goes on under its own words.
#[must_use]
pub fn whole_card(width: usize, running: bool) -> Vec<Line> {
    let words = INDENT.len() + super::view::COMMAND_COLUMN;
    let under_words = Span::raw(" ".repeat(words.min(width / 2)));
    rows(width, running)
        .iter()
        .flat_map(|row| super::wrap::wrap_line(row, width, &under_words))
        .collect()
}

fn rows(width: usize, running: bool) -> Vec<Line> {
    let inner = width.saturating_sub(INDENT.len()).max(1);
    let mut lines = vec![Line::new(vec![Span::bold(strings::SHORTCUTS_TITLE)]), Line::empty()];
    lines.push(Line::from_text(strings::SHORTCUTS_GUIDE));
    lines.extend(group_lines(groups(running), inner));
    lines.push(Line::empty());
    lines.extend(
        super::view::shortcut_card()
            .into_iter()
            .map(|entry| Line::new(vec![Span::dim(entry)])),
    );
    lines
        .into_iter()
        .map(|line| {
            if line.width() == 0 {
                line
            } else {
                line.prefixed(Span::raw(INDENT))
            }
        })
        .collect()
}

/// Codex `shortcut_help.rs::group_lines`: three columns when they fit, else
/// the first group beside the other two stacked, else one column.
fn group_lines(groups: [Group; 3], width: usize) -> Vec<Line> {
    let groups = groups.map(|group| group.lines());
    let widths = groups
        .each_ref()
        .map(|group| group.iter().map(Line::width).max().unwrap_or(0));
    if widths.iter().sum::<usize>() + COLUMN_GAP * 2 <= width {
        return columns(&groups, &widths);
    }
    let [compose, session, transcript] = groups;
    let right_width = widths[1].max(widths[2]);
    if widths[0] + COLUMN_GAP + right_width <= width {
        let mut right = session;
        right.push(Line::empty());
        right.extend(transcript);
        return columns(&[compose, right], &[widths[0], right_width]);
    }
    let mut lines = compose;
    for group in [session, transcript] {
        lines.push(Line::empty());
        lines.extend(group);
    }
    lines
}

/// Codex `shortcut_help.rs::columns`: row by row, each column padded to its
/// width and [`COLUMN_GAP`]; the last column is not padded.
fn columns(groups: &[Vec<Line>], widths: &[usize]) -> Vec<Line> {
    let height = groups.iter().map(Vec::len).max().unwrap_or(0);
    (0..height)
        .map(|row| {
            let mut spans = Vec::new();
            for (column, group) in groups.iter().enumerate() {
                let entry = group.get(row).cloned().unwrap_or_default();
                let padding = widths[column].saturating_sub(entry.width()) + COLUMN_GAP;
                spans.extend(entry.spans);
                if column + 1 < groups.len() {
                    spans.push(Span::raw(" ".repeat(padding)));
                }
            }
            Line::new(spans)
        })
        .collect()
}

/// The card cut to `rows`, its last row saying so — codex keeps the body's
/// head and ends it with [`CUT_NOTICE`].
#[must_use]
pub fn fit(card: &[Line], rows: usize) -> Vec<Line> {
    if card.len() <= rows {
        return card.to_vec();
    }
    if rows == 0 {
        return Vec::new();
    }
    let mut lines = card[..rows - 1].to_vec();
    lines.push(Line::new(vec![Span::raw(INDENT), Span::dim(CUT_NOTICE)]));
    lines
}

#[cfg(test)]
mod tests {
    use super::{card, fit, whole_card, CUT_NOTICE};
    use crate::slash::Slash;
    use crate::tui::ansi::{Line, Style};

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    /// Codex `shortcut_help_above_wide.snap`: three columns, four cells apart,
    /// each key column as wide as its longest key and two.
    #[test]
    fn a_wide_card_flows_into_three_columns() {
        let rows = plain(&card(130, false));
        assert_eq!(rows[0], "  Keyboard shortcuts");
        assert_eq!(rows[1], "");
        assert_eq!(
            rows[3],
            format!("  {:<33}{:<39}{}", "Compose", "Session", "Transcript (open first)")
        );
        assert_eq!(
            rows[4],
            format!(
                "  {:<33}{:<39}{}",
                "/       Commands", "shift+tab  Cycle permissions", "ctrl+t       Open transcript"
            )
        );
        assert!(rows.iter().any(|row| row.contains("←          Agents (empty prompt)")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("f2         Warnings")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("⌥ + ↑      Edit last queued message")));
        assert!(rows.iter().any(|row| row.contains("ctrl+c     Quit")));
        assert!(rows.iter().any(|row| row.contains("ctrl+j  New line")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("ctrl+s  Stash / restore draft")));
        assert!(rows.iter().any(|row| row.contains("alt+.      Raise effort")));
        assert!(!rows.iter().any(|row| row.contains("Queue message")), "idle Tab does not queue");
    }

    #[test]
    fn a_narrower_card_takes_two_columns_then_one() {
        let two = plain(&card(80, false));
        assert_eq!(two[3], format!("  {:<33}{}", "Compose", "Session"));
        assert!(two.iter().any(|row| row.ends_with("Transcript (open first)")));
        let one = plain(&card(40, false));
        assert_eq!(one[3], "  Compose");
        let session = one.iter().position(|row| row == "  Session").expect("Session group");
        assert_eq!(one[session - 1], "", "groups stand a blank row apart");
        assert!(one.iter().any(|row| row == "  Transcript (open first)"));
    }

    #[test]
    fn a_running_turn_changes_what_tab_and_ctrl_c_do() {
        let rows = plain(&card(130, true));
        assert!(rows.iter().any(|row| row.contains("tab        Queue message")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("ctrl+c     Interrupt")));
        assert!(rows.iter().any(|row| row.contains("ctrl+o       Toggle live details")));
        assert!(!rows.iter().any(|row| row.contains("ctrl+c     Quit")));
    }

    /// `?` ends a row the pane cannot hold; `/help` says all of it, whatever
    /// the pane's width.
    #[test]
    fn the_help_card_cuts_no_row() {
        for width in [40, 80] {
            let rows = whole_card(width, false);
            assert!(rows.iter().all(|row| row.width() <= width), "{rows:#?}");
            let said = plain(&rows).join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
            for command in Slash::CATALOG {
                assert!(said.contains(command.description()), "{} at {width}: {said}", command.name());
            }
        }
        assert!(plain(&card(40, false)).iter().any(|row| row.ends_with('…')), "the `?` card cuts");
    }

    /// The `?` card has one row a command, so its words are kept to what a
    /// terminal of the usual width shows.
    #[test]
    fn no_row_of_the_card_is_cut_at_80_columns() {
        for running in [false, true] {
            let mut rows = super::rows(80, running);
            rows.retain(|row| row.width() > 80);
            assert!(rows.is_empty(), "{:#?}", plain(&rows));
        }
    }

    #[test]
    fn titles_are_bold_and_keys_wear_the_command_colour() {
        let lines = card(130, false);
        assert!(lines[0].spans.iter().any(|span| span.text == "Keyboard shortcuts"
            && span.style == Style::new().bold()));
        assert!(lines[4].spans.iter().any(|span| span.text == "/"
            && span.style == Style::new().fg(crate::tui::palette::COMMAND_TOKEN)));
    }

    #[test]
    fn a_short_room_keeps_the_head_and_says_so() {
        let lines = card(80, false);
        let cut = plain(&fit(&lines, 6));
        assert_eq!(cut.len(), 6);
        assert_eq!(cut[0], "  Keyboard shortcuts");
        assert_eq!(cut[5], format!("  {CUT_NOTICE}"));
        assert_eq!(fit(&lines, lines.len()).len(), lines.len(), "a card that fits is whole");
        assert!(fit(&lines, 0).is_empty());
    }
}
