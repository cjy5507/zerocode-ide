//! Composer shortcuts and their labels.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::{palette, strings};

pub const KEY_TRANSCRIPT: &str = "ctrl+t";
pub const KEY_VIEW: &str = "ctrl+o";
pub const KEY_AGENTS: &str = "alt+a";
pub const KEY_WARNINGS: &str = "f2";
pub const KEY_PERMISSIONS: &str = "shift+tab";
pub const KEY_QUEUE: &str = "tab";
pub const KEY_EDIT_QUEUED: &str = "⌥ + ↑";
pub const KEY_NEW_LINE: &str = "ctrl+j";
pub const KEY_NEW_LINE_IN_WINDOW: &str = "shift+enter";
pub const KEY_PASTE_IMAGE: &str = "ctrl+v";
pub const KEY_SHORTCUTS: &str = "?";
pub const KEY_INTERRUPT: &str = "ctrl+c";
pub const KEY_BACKGROUND: &str = "ctrl+b";
pub const KEY_SEARCH: &str = "ctrl+r";
pub(super) const KEY_QUIT_REMINDER: &str = "ctrl + c";
pub const KEY_REDRAW: &str = "ctrl+l";
pub const KEY_STASH: &str = "ctrl+s";
pub const KEY_COPY: &str = "ctrl+y";
pub const KEY_EFFORT_DOWN: &str = "alt+,";
pub const KEY_EFFORT_UP: &str = "alt+.";
pub const KEY_THINKING: &str = "alt+t";

pub const KEY_ENTER: &str = "enter";
pub const KEY_ESC: &str = "esc";
pub const KEY_LEFT: &str = "←";
pub const KEY_SLASH: &str = "/";
pub const KEY_MENTION: &str = "@";
pub const KEY_HISTORY: &str = "↑ / ↓";
pub const KEY_SCROLL: &str = "pgup / pgdn";
pub const KEY_TRANSCRIPT_ENDS: &str = "home / end";

const OPTION_A: char = 'å';
const OPTION_COMMA: char = '≤';
const OPTION_PERIOD: char = '≥';
const OPTION_T: char = '†';
const WARNINGS_FUNCTION_KEY: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    OpenTranscript,
    ToggleView,
    OpenAgents,
    OpenAgentsFromEmptyPrompt,
    OpenWarnings,
    CyclePermissions,
    QueueMessage,
    EditLastQueued,
    InsertNewLine,
    PasteImage,
    ShowShortcuts,
    InterruptOrQuit,
    MoveToBackground,
    SearchPrompts,
    RedrawScreen,
    StashDraft,
    CopyLastAnswer,
    StepEffortDown,
    StepEffortUp,
    CycleThinking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Compose,
    Session,
    Transcript,
}

pub struct BindingSpec {
    pub action: Action,
    pub key_label: &'static str,
    pub description: &'static str,
    pub group: Group,
    pub idle: bool,
    pub running: bool,
    chords: &'static [Chord],
}

impl BindingSpec {
    const fn new(action: Action, key_label: &'static str, description: &'static str, group: Group, chords: &'static [Chord]) -> Self {
        Self { action, key_label, description, group, idle: true, running: true, chords }
    }

    #[must_use]
    pub const fn available(&self, running: bool) -> bool {
        if running { self.running } else { self.idle }
    }

    /// The key the card names. The window sends Shift+Enter as a new line,
    /// except on Windows, and most other terminals send it as a plain Enter,
    /// which submits, so everywhere else the card names the key that works in
    /// every terminal.
    #[must_use]
    pub fn key_label(&self) -> &'static str {
        match self.action {
            Action::InsertNewLine if !cfg!(windows) && palette::in_window() => KEY_NEW_LINE_IN_WINDOW,
            _ => self.key_label,
        }
    }

    /// Whether the card names this key.
    #[must_use]
    pub fn told(&self) -> bool {
        self.action != Action::MoveToBackground || background_key_reaches_zo()
    }

    #[must_use]
    pub const fn description(&self, running: bool) -> &'static str {
        match self.action {
            Action::InterruptOrQuit if running => strings::SHORTCUT_INTERRUPT,
            Action::ToggleView if running => strings::SHORTCUT_LIVE_DETAILS,
            _ => self.description,
        }
    }
}

/// The window keeps Ctrl+B for its sidebar, except on macOS, where the
/// sidebar has Cmd+B.
#[must_use]
pub fn background_key_reaches_zo() -> bool {
    cfg!(target_os = "macos") || !palette::in_window()
}

struct Chord {
    code: KeyCode,
    required: KeyModifiers,
    allowed: KeyModifiers,
    empty_only: bool,
    ignore_ascii_case: bool,
}

impl Chord {
    const fn new(code: KeyCode, required: KeyModifiers) -> Self {
        Self { code, required, allowed: required, empty_only: false, ignore_ascii_case: false }
    }

    const fn allow(mut self, allowed: KeyModifiers) -> Self {
        self.allowed = allowed;
        self
    }

    const fn empty_only(mut self) -> Self {
        self.empty_only = true;
        self
    }

    const fn ignore_ascii_case(mut self) -> Self {
        self.ignore_ascii_case = true;
        self
    }

    fn matches(&self, key: &KeyEvent, empty_composer: bool) -> bool {
        (!self.empty_only || empty_composer)
            && key.modifiers.contains(self.required)
            && self.allowed.contains(key.modifiers)
            && (self.code == key.code
                || self.ignore_ascii_case
                    && matches!((self.code, key.code), (KeyCode::Char(a), KeyCode::Char(b)) if a.eq_ignore_ascii_case(&b)))
    }
}

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const ALT: KeyModifiers = KeyModifiers::ALT;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
const ANY: KeyModifiers = KeyModifiers::all();

use Action::{CopyLastAnswer, CyclePermissions, CycleThinking, EditLastQueued, InsertNewLine, InterruptOrQuit, MoveToBackground, OpenAgents, OpenAgentsFromEmptyPrompt, OpenTranscript, OpenWarnings, PasteImage, QueueMessage, RedrawScreen, SearchPrompts, ShowShortcuts, StashDraft, StepEffortDown, StepEffortUp, ToggleView};
use Group::{Compose, Session, Transcript};
use KeyCode::Char;

pub const BINDINGS: &[BindingSpec] = &[
    BindingSpec::new(InsertNewLine, KEY_NEW_LINE, strings::SHORTCUT_NEW_LINE, Compose, &[
        Chord::new(KeyCode::Enter, SHIFT).allow(SHIFT.union(ALT).union(CTRL)),
        Chord::new(KeyCode::Enter, ALT).allow(ALT.union(CTRL)),
        // A Windows pseudoconsole may hand Ctrl+J on as Ctrl+Enter.
        Chord::new(KeyCode::Enter, CTRL),
        Chord::new(Char('j'), CTRL).ignore_ascii_case(),
    ]),
    BindingSpec::new(PasteImage, KEY_PASTE_IMAGE, strings::SHORTCUT_PASTE_IMAGE, Compose, &[Chord::new(Char('v'), CTRL).allow(ANY).ignore_ascii_case()]),
    BindingSpec::new(StashDraft, KEY_STASH, strings::SHORTCUT_STASH, Compose, &[Chord::new(Char('s'), CTRL).ignore_ascii_case()]),
    BindingSpec::new(SearchPrompts, KEY_SEARCH, strings::SHORTCUT_SEARCH, Compose, &[Chord::new(Char('r'), CTRL).ignore_ascii_case()]),
    BindingSpec::new(CopyLastAnswer, KEY_COPY, strings::SHORTCUT_COPY, Compose, &[Chord::new(Char('y'), CTRL).ignore_ascii_case()]),
    BindingSpec::new(ShowShortcuts, KEY_SHORTCUTS, strings::SHORTCUT_SHOW, Compose, &[Chord::new(Char('?'), NONE).allow(SHIFT).empty_only()]),
    BindingSpec {
        idle: false,
        ..BindingSpec::new(QueueMessage, KEY_QUEUE, strings::SHORTCUT_QUEUE, Session, &[Chord::new(KeyCode::Tab, NONE).allow(ANY.difference(SHIFT))])
    },
    BindingSpec::new(CyclePermissions, KEY_PERMISSIONS, strings::SHORTCUT_PERMISSIONS, Session, &[
        Chord::new(KeyCode::BackTab, NONE).allow(SHIFT),
        Chord::new(KeyCode::Tab, SHIFT),
    ]),
    BindingSpec::new(OpenAgents, KEY_AGENTS, strings::SHORTCUT_AGENTS, Session, &[
        Chord::new(Char('a'), ALT).allow(ANY.difference(CTRL)).ignore_ascii_case(),
        Chord::new(Char(OPTION_A), NONE).empty_only(),
    ]),
    BindingSpec::new(OpenAgentsFromEmptyPrompt, KEY_LEFT, strings::SHORTCUT_AGENTS_EMPTY, Session, &[Chord::new(KeyCode::Left, NONE).empty_only()]),
    BindingSpec::new(EditLastQueued, KEY_EDIT_QUEUED, strings::SHORTCUT_EDIT_QUEUED, Session, &[Chord::new(KeyCode::Up, ALT).allow(ANY)]),
    BindingSpec::new(OpenWarnings, KEY_WARNINGS, strings::SHORTCUT_WARNINGS, Session, &[Chord::new(KeyCode::F(WARNINGS_FUNCTION_KEY), NONE).allow(ANY)]),
    BindingSpec::new(InterruptOrQuit, KEY_INTERRUPT, strings::SHORTCUT_QUIT, Session, &[Chord::new(Char('c'), CTRL).allow(ANY).ignore_ascii_case()]),
    BindingSpec {
        idle: false,
        ..BindingSpec::new(MoveToBackground, KEY_BACKGROUND, strings::SHORTCUT_BACKGROUND, Session, &[Chord::new(Char('b'), CTRL).ignore_ascii_case()])
    },
    BindingSpec::new(RedrawScreen, KEY_REDRAW, strings::SHORTCUT_REDRAW, Session, &[Chord::new(Char('l'), CTRL).ignore_ascii_case()]),
    BindingSpec::new(StepEffortDown, KEY_EFFORT_DOWN, strings::SHORTCUT_EFFORT_DOWN, Session, &[
        Chord::new(Char(','), ALT), Chord::new(Char(OPTION_COMMA), NONE).empty_only(),
    ]),
    BindingSpec::new(StepEffortUp, KEY_EFFORT_UP, strings::SHORTCUT_EFFORT_UP, Session, &[
        Chord::new(Char('.'), ALT), Chord::new(Char(OPTION_PERIOD), NONE).empty_only(),
    ]),
    BindingSpec::new(CycleThinking, KEY_THINKING, strings::SHORTCUT_THINKING, Session, &[
        Chord::new(Char('t'), ALT).ignore_ascii_case(), Chord::new(Char(OPTION_T), NONE).empty_only(),
    ]),
    BindingSpec::new(OpenTranscript, KEY_TRANSCRIPT, strings::SHORTCUT_TRANSCRIPT, Transcript, &[Chord::new(Char('t'), CTRL).allow(ANY.difference(ALT)).ignore_ascii_case()]),
    BindingSpec::new(ToggleView, KEY_VIEW, strings::SHORTCUT_VIEW, Transcript, &[Chord::new(Char('o'), CTRL).allow(ANY).ignore_ascii_case()]),
];

#[must_use]
pub fn match_shortcut(key: &KeyEvent, running: bool, empty_composer: bool) -> Option<Action> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    BINDINGS.iter()
        .filter(|binding| binding.action != CyclePermissions || key.kind == KeyEventKind::Press)
        .find(|binding| binding.available(running) && binding.chords.iter().any(|chord| chord.matches(key, empty_composer)))
        .map(|binding| binding.action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_cycle_requires_exactly_one_shift_tab_press() {
        for running in [false, true] {
            for (code, modifiers) in [(KeyCode::Tab, SHIFT), (KeyCode::BackTab, SHIFT), (KeyCode::BackTab, NONE)] {
                assert_eq!(match_shortcut(&KeyEvent::new(code, modifiers), running, true), Some(CyclePermissions));
                for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                    let key = KeyEvent::new_with_kind(code, modifiers, kind);
                    assert_eq!(match_shortcut(&key, running, true), None, "{key:?}");
                }
                for extra in [ALT, CTRL, KeyModifiers::SUPER] {
                    let key = KeyEvent::new(code, modifiers | extra);
                    assert_eq!(match_shortcut(&key, running, true), None, "{key:?}");
                }
            }
        }
    }

    #[test]
    fn bindings_do_not_overlap_in_either_context() {
        for running in [false, true] {
            let mut labels = std::collections::HashSet::new();
            let mut actions = std::collections::HashSet::new();
            for binding in BINDINGS.iter().filter(|binding| binding.available(running)) {
                assert!(labels.insert(binding.key_label), "{}", binding.key_label);
                assert!(actions.insert(binding.action), "{:?}", binding.action);
                for chord in binding.chords {
                    let upper = match chord.code {
                        Char(ch) => Char(ch.to_ascii_uppercase()),
                        code => code,
                    };
                    for code in [chord.code, upper] {
                        for bits in 0..=ANY.bits() {
                            let key = KeyEvent::new(code, KeyModifiers::from_bits_truncate(bits));
                            assert!(BINDINGS.iter()
                                .filter(|binding| binding.available(running))
                                .flat_map(|binding| binding.chords)
                                .filter(|chord| chord.matches(&key, true))
                                .count() <= 1, "{key:?}, running={running}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn new_shortcuts_work_idle_and_during_a_turn() {
        for running in [false, true] {
            for (code, modifiers, action) in [
                ('o', CTRL, ToggleView), ('l', CTRL, RedrawScreen), ('s', CTRL, StashDraft),
                ('y', CTRL, CopyLastAnswer), (',', ALT, StepEffortDown), ('.', ALT, StepEffortUp),
                ('t', ALT, CycleThinking), ('t', CTRL, OpenTranscript),
            ] {
                let key = KeyEvent::new(Char(code), modifiers);
                for empty in [false, true] {
                    assert_eq!(match_shortcut(&key, running, empty), Some(action));
                }
            }
            for (code, action) in [
                ('å', OpenAgents),
                ('≤', StepEffortDown),
                ('≥', StepEffortUp),
                ('†', CycleThinking),
            ] {
                let key = KeyEvent::new(Char(code), NONE);
                assert_eq!(match_shortcut(&key, running, true), Some(action));
                assert_eq!(match_shortcut(&key, running, false), None);
                let key = KeyEvent::new(Char(code), CTRL);
                assert_eq!(match_shortcut(&key, running, true), None);
            }
            assert_eq!(match_shortcut(&KeyEvent::new(Char('O'), CTRL), running, false), Some(ToggleView));
            assert_eq!(match_shortcut(&KeyEvent::new(Char('S'), CTRL), running, false), Some(StashDraft));
            assert_eq!(match_shortcut(&KeyEvent::new(Char('Y'), CTRL), running, false), Some(CopyLastAnswer));
            assert_eq!(match_shortcut(&KeyEvent::new(Char('L'), CTRL), running, false), Some(RedrawScreen));
            assert_eq!(match_shortcut(&KeyEvent::new(Char('t'), ALT | CTRL), running, true), None);
            assert_eq!(match_shortcut(&KeyEvent::new(KeyCode::Tab, SHIFT), running, true), Some(CyclePermissions));
            assert_eq!(match_shortcut(&KeyEvent::new(KeyCode::Tab, NONE), running, true), running.then_some(QueueMessage));
        }
    }
}
