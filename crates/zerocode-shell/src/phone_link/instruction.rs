//! Work a phone the person allowed sends to an agent on this PC, for the
//! agent to do with Computer Use — here on this PC, or on a real device the
//! person approved here.
//!
//! The phone sends words for an agent and never keys: one bounded, printable
//! line that is no slash or shell command. The window types it, after words
//! of its own that say where it came from and where the work is to be done,
//! through its one prompt door at an agent resting at a line only its own
//! program holds. Naming a device grants nothing: the agent reaches it
//! through the device's own road, under the person's approval of that device,
//! and every confirmation stays this PC's.
//!
//! A pane's key is a MAC of the phone, its token and what the pane stood at
//! when the phone was shown it — its launch, session, task and rest — so a
//! request made against one of them lands on no other, and it lapses after a
//! few minutes. A request id is spent once.

use std::collections::VecDeque;

use hkdf::Hkdf;
use serde::Serialize;
use sha2_11::Sha256;
use zerocode_core::agent_emulator::real_android::{ANDROID_PHONE_PREFIX, is_android_phone};
use zerocode_core::agent_emulator::real_phone::REAL_PHONE_PREFIX;
use zerocode_core::board::{BoardCardAutonomy, Bucket};
use zerocode_core::orchestration::WorkerState;

use super::book;

/// The longest text a phone may send, in UTF-8 bytes: 16 KiB, some 5,400
/// Korean syllables.
pub(crate) const MAX_TEXT_BYTES: usize = 16 * 1024;
/// The target that names this PC itself.
pub(crate) const PC_TARGET: &str = "pc";
/// A key is minted for the window of time it was read in and taken in that
/// window and the next one: it stands between five and ten minutes.
pub(crate) const KEY_WINDOW_MS: i64 = 5 * 60 * 1000;
/// How long a spent request id is remembered: past the longest a key it
/// could have been sent with stands.
pub(crate) const REQUEST_MEMORY_MS: i64 = 3 * KEY_WINDOW_MS;
/// How many requests one listener takes in [`REQUEST_MEMORY_MS`].
pub(crate) const MAX_REQUESTS: usize = 64;
/// The hex digits after a real device's prefix: its hashed id
/// (`real_phone::phone_handle`), never a hardware identifier.
const MAX_HANDLE_DIGITS: usize = 16;
const KEY_MAC_BYTES: usize = 16;
const KEY_CONTEXT: &[u8] = b"zerocode-phone-instruct-v1";
const SEAT_CONTEXT: &[u8] = b"zerocode-phone-instruct-seat-v1";

/// Where the agent is asked to do the work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Pc,
    /// A real device's `phone-…` id, as `zerocode-emulator list` names it.
    Device(String),
}

impl Target {
    /// `pc`, or a real device's id; anything else names no target.
    pub(crate) fn parse(word: &str) -> Option<Self> {
        if word == PC_TARGET {
            return Some(Self::Pc);
        }
        let digits = word
            .strip_prefix(ANDROID_PHONE_PREFIX)
            .or_else(|| word.strip_prefix(REAL_PHONE_PREFIX))?;
        let hashed = !digits.is_empty()
            && digits.len() <= MAX_HANDLE_DIGITS
            && digits
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        hashed.then(|| Self::Device(word.to_string()))
    }
}

/// A real device the person approved on this PC, as a phone may see it: its
/// hashed id, and a label made of its platform and that id's last four digits
/// — never a serial number, an address or a name the device gave itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CuTarget {
    pub(crate) id: String,
    pub(crate) label: String,
}

impl CuTarget {
    pub(crate) fn of(handle: &str) -> Self {
        let platform = if is_android_phone(handle) {
            "Android"
        } else {
            "iOS"
        };
        let tail = handle
            .get(handle.len().saturating_sub(4)..)
            .unwrap_or_default();
        Self {
            id: handle.to_string(),
            label: format!("{platform} · {tail}"),
        }
    }
}

/// Characters that end a line: a second line could stand as a command of
/// its own.
fn line_break(one: char) -> bool {
    matches!(
        one,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

/// Characters that do not show where they stand, or turn the text around
/// them: controls, direction controls, zero-width marks, the invisible
/// operators, the soft hyphen and the byte-order mark.
pub(super) fn hidden(one: char) -> bool {
    one.is_control()
        || matches!(
            one,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

/// Why a phone's text is refused, as the word the phone shows, or `None` for
/// text the agent may be given: one line of printable words.
pub(crate) fn text_refusal(text: &str) -> Option<&'static str> {
    if text.len() > MAX_TEXT_BYTES {
        return Some("text-too-long");
    }
    if text.chars().any(line_break) {
        return Some("text-line-break");
    }
    if text.chars().any(hidden) {
        return Some("text-hidden-character");
    }
    let said = text.trim();
    if said.is_empty() {
        return Some("text-empty");
    }
    // An agent's composer reads a leading `/` as its own command and a
    // leading `!` as a shell line.
    if said.starts_with(['/', '!']) {
        return Some("text-command");
    }
    None
}

/// A request id: a UUID, lowercase and hyphenated as `crypto.randomUUID()`
/// writes it.
pub(crate) fn request_id_ok(id: &str) -> bool {
    uuid::Uuid::try_parse(id).is_ok_and(|parsed| parsed.hyphenated().to_string() == id)
}

/// The one line typed at the agent: where it came from, where the work is to
/// be done and nowhere else, that naming it grants nothing — then the
/// person's text. The line holds no break of its own either.
pub(crate) fn prompt_for(target: &Target, text: &str) -> String {
    let place = match target {
        Target::Pc => {
            "on this PC with desktop Computer Use (zerocode-computer), and on no mobile device"
                .to_string()
        }
        Target::Device(handle) => format!(
            "only on the real mobile device {handle} the person approved on this PC, with \
             zerocode-emulator --device {handle}; if it is not connected or cannot be reached, \
             stop and say so, and never do it on this PC or another device instead"
        ),
    };
    format!(
        "[ZeroCode phone request] The person sent this from their paired phone, to be done \
         {place}. Naming where grants no permission: this window's approvals, confirmations \
         and refusals all still apply, and a step that needs the person waits for them on \
         this PC. Request: {}",
        text.trim()
    )
}

/// Why a pane may not be given a phone's work now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unready {
    NotFound,
    /// No agent of the window's own launch holds the line: a shell, a remote
    /// terminal, an agent typed into a shell, or one that never said where it
    /// stands. Words typed there could reach a shell.
    NotAgent,
    /// The ledger ended the seat's run.
    Ended,
    /// A question or an approval waits for the person.
    Waiting,
    /// A turn, a goal or a delivery is under way.
    Busy,
    /// Somebody's words stand unsent on the line.
    Composing,
}

impl Unready {
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::NotFound => "not-found",
            Self::NotAgent => "pane-not-agent",
            Self::Ended => "pane-ended",
            Self::Waiting => "pane-waiting",
            Self::Busy => "pane-busy",
            Self::Composing => "pane-composing",
        }
    }

    pub(crate) const fn status(self) -> u16 {
        match self {
            Self::NotFound => 404,
            _ => 409,
        }
    }
}

/// What the window knows of one agent pane, for [`seat_of`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pane<'a> {
    pub(crate) term: u32,
    pub(crate) agent: &'a str,
    /// The pane's state word, as the board reads it.
    pub(crate) state: &'a str,
    pub(crate) ledger: &'a str,
    pub(crate) autonomy: Option<&'a BoardCardAutonomy>,
    /// A question, an approval or a menu stands on the pane.
    pub(crate) asking: bool,
    /// When the agent's own report put the pane where it stands, or `None`
    /// when it never reported.
    pub(crate) heard_since: Option<i64>,
    /// The pane's child is a shell, so the program in front may change.
    pub(crate) shell_pane: bool,
    /// The launch the window recorded for the pane.
    pub(crate) launch: Option<u64>,
    pub(crate) session: Option<&'a str>,
    pub(crate) task: Option<&'a str>,
    /// A delivery holds the line, waits behind one, or a move holds it.
    pub(crate) line_taken: bool,
    pub(crate) draft: bool,
}

/// What a pane's key and the phone's name for the pane are made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seat {
    /// The pane as it stands: its agent, launch, session, task and the turn
    /// it rests after. A key is made for exactly this.
    pub(crate) now: String,
    /// The same without the turn or any time: the phone's name for the pane
    /// while its agent, launch, session and task stand.
    pub(crate) identity: String,
}

pub(crate) fn identity(
    term: u32,
    agent: &str,
    launch: Option<u64>,
    session: Option<&str>,
    task: Option<&str>,
) -> serde_json::Value {
    serde_json::json!([
        term,
        agent,
        launch,
        session.unwrap_or_default(),
        task.unwrap_or_default()
    ])
}

/// Revisit only a stale composer mark. Other blockers take precedence and
/// the final delivery still checks the session, turn and any new keystrokes.
pub(crate) fn checked_seat(mut pane: Pane<'_>, recheck: impl FnOnce()) -> Result<Seat, Unready> {
    match seat_of(&pane) {
        Err(Unready::Composing) => {
            recheck();
            pane.draft = crate::human_input::line_of(pane.term).0;
            seat_of(&pane)
        }
        other => other,
    }
}

/// The seat a pane's key is made of, or why it takes no work now. Only an
/// agent the window launched as the pane's own program, heard at rest, with
/// nothing on its line or waiting for it, takes work: when that program
/// ends, its terminal goes with it, so no word typed for it reaches a shell.
pub(crate) fn seat_of(pane: &Pane<'_>) -> Result<Seat, Unready> {
    if pane.shell_pane {
        return Err(Unready::NotAgent);
    }
    let (Some(launch), Some(since)) = (pane.launch, pane.heard_since) else {
        return Err(Unready::NotAgent);
    };
    if pane
        .ledger
        .parse::<WorkerState>()
        .is_ok_and(|state| !state.is_live())
    {
        return Err(Unready::Ended);
    }
    let bucket = Bucket::of_pane(pane.state, pane.ledger, pane.autonomy);
    if pane.asking || bucket == Bucket::Attention {
        return Err(Unready::Waiting);
    }
    if bucket == Bucket::Working || pane.line_taken {
        return Err(Unready::Busy);
    }
    if pane.draft {
        return Err(Unready::Composing);
    }
    let identity = identity(pane.term, pane.agent, Some(launch), pane.session, pane.task);
    Ok(Seat {
        now: serde_json::json!([identity, since]).to_string(),
        identity: identity.to_string(),
    })
}

/// How a key a phone sent reads against the pane as it stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyVerdict {
    Valid,
    /// Made for this pane as it stands, but too long ago.
    Expired,
    /// Not made for this phone, its token, or the pane as it stands now.
    Changed,
    Malformed,
}

/// The listener's own key for panes' keys, drawn once per listener: a
/// restart, or a listener of another road, takes none of the keys before it.
pub(crate) struct Keys {
    secret: Option<[u8; 32]>,
}

impl Keys {
    pub(crate) fn new(secret: Option<[u8; 32]>) -> Self {
        Self { secret }
    }

    pub(crate) fn mint(
        &self,
        device: &str,
        token: &str,
        seat: &str,
        now_ms: i64,
    ) -> Option<String> {
        self.at(device, token, seat, now_ms.div_euclid(KEY_WINDOW_MS))
    }

    fn at(&self, device: &str, token: &str, seat: &str, window: i64) -> Option<String> {
        let window_text = window.to_string();
        let mac = self.mac(&[
            KEY_CONTEXT,
            device.as_bytes(),
            token.as_bytes(),
            window_text.as_bytes(),
            seat.as_bytes(),
        ])?;
        Some(format!("{window:x}.{mac}"))
    }

    /// The pane's name for this phone across key renewals: the same while the
    /// phone, its grant and the pane's seat stand, made for another use than
    /// a key, so no key is ever taken for it.
    pub(crate) fn seat_tag(&self, device: &str, token: &str, seat: &str) -> Option<String> {
        self.mac(&[
            SEAT_CONTEXT,
            device.as_bytes(),
            token.as_bytes(),
            seat.as_bytes(),
        ])
    }

    /// A MAC of `parts` under this listener's secret, in hex.
    fn mac(&self, parts: &[&[u8]]) -> Option<String> {
        let secret = self.secret.as_ref()?;
        let mut message = Vec::new();
        for part in parts {
            message.extend_from_slice(&part.len().to_le_bytes());
            message.extend_from_slice(part);
        }
        // HKDF's extract step is HMAC-SHA-256 keyed by its salt (RFC 5869 §2.2).
        let (mac, _) = Hkdf::<Sha256>::extract(Some(secret.as_slice()), &message);
        Some(
            mac.as_slice()[..KEY_MAC_BYTES]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }

    pub(crate) fn check(
        &self,
        key: &str,
        device: &str,
        token: &str,
        seat: &str,
        now_ms: i64,
    ) -> KeyVerdict {
        let Some((window, _)) = key.split_once('.') else {
            return KeyVerdict::Malformed;
        };
        let lowercase_hex = !window.is_empty()
            && window.len() <= 15
            && window
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        let Some(window) = lowercase_hex
            .then(|| i64::from_str_radix(window, 16).ok())
            .flatten()
        else {
            return KeyVerdict::Malformed;
        };
        let now = now_ms.div_euclid(KEY_WINDOW_MS);
        if window > now {
            return KeyVerdict::Malformed;
        }
        let Some(expected) = self.at(device, token, seat, window) else {
            return KeyVerdict::Malformed;
        };
        if !book::same(expected.as_bytes(), key.as_bytes()) {
            return KeyVerdict::Changed;
        }
        if now - window > 1 {
            KeyVerdict::Expired
        } else {
            KeyVerdict::Valid
        }
    }
}

/// The request ids one listener has taken, each spent once.
#[derive(Debug, Default)]
pub(crate) struct Requests {
    spent: VecDeque<Spent>,
}

#[derive(Debug)]
struct Spent {
    device: String,
    id: String,
    at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reserve {
    Taken,
    Duplicate,
    /// [`MAX_REQUESTS`] were taken in [`REQUEST_MEMORY_MS`].
    Full,
}

impl Requests {
    fn forget_old(&mut self, now_ms: i64) {
        self.spent
            .retain(|one| now_ms.saturating_sub(one.at_ms) < REQUEST_MEMORY_MS);
    }

    pub(crate) fn seen(&mut self, device: &str, id: &str, now_ms: i64) -> bool {
        self.forget_old(now_ms);
        self.spent
            .iter()
            .any(|one| one.device == device && one.id == id)
    }

    pub(crate) fn reserve(&mut self, device: &str, id: &str, now_ms: i64) -> Reserve {
        if self.seen(device, id, now_ms) {
            return Reserve::Duplicate;
        }
        if self.spent.len() >= MAX_REQUESTS {
            return Reserve::Full;
        }
        self.spent.push_back(Spent {
            device: device.to_string(),
            id: id.to_string(),
            at_ms: now_ms,
        });
        Reserve::Taken
    }

    /// Give back an id whose request reached no agent, for the person's next
    /// press of the same request.
    pub(crate) fn release(&mut self, device: &str, id: &str) {
        self.spent
            .retain(|one| !(one.device == device && one.id == id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "123e4567-e89b-42d3-a456-426614174000";

    fn pane() -> Pane<'static> {
        Pane {
            term: 7,
            agent: "claude",
            state: "done",
            ledger: "",
            autonomy: None,
            asking: false,
            heard_since: Some(40),
            shell_pane: false,
            launch: Some(99),
            session: Some("session-a"),
            task: Some("t-1"),
            line_taken: false,
            draft: false,
        }
    }

    #[test]
    fn text_is_one_bounded_printable_line_and_no_command() {
        assert_eq!(text_refusal("Open Settings and turn on dark mode"), None);
        assert_eq!(text_refusal(&"가".repeat(5461)), None, "16,383 bytes");
        assert_eq!(text_refusal(&"a".repeat(MAX_TEXT_BYTES)), None);
        assert_eq!(
            text_refusal(&"a".repeat(MAX_TEXT_BYTES + 1)),
            Some("text-too-long")
        );
        assert_eq!(text_refusal(&"가".repeat(5462)), Some("text-too-long"));
        for empty in ["", "   "] {
            assert_eq!(text_refusal(empty), Some("text-empty"), "{empty:?}");
        }
        for broken in [
            "line one\nline two",
            "Open Maps\n/clear",
            "Open Maps\n!rm -rf build",
            "\n\n",
            "a\rb",
            "a\r\nb",
            "a\u{0b}b",
            "a\u{0c}b",
            "a\u{85}b",
            "a\u{2028}b",
            "a\u{2029}b",
        ] {
            assert_eq!(text_refusal(broken), Some("text-line-break"), "{broken:?}");
        }
        for hidden in [
            "\u{1b}[201~ls",
            "a\tb",
            "\0",
            "\u{7f}",
            "\u{9b}",
            "\u{202e}x",
            "a\u{200b}b",
            "\u{2066}x",
            "\u{feff}x",
            "a\u{ad}b",
        ] {
            assert_eq!(
                text_refusal(hidden),
                Some("text-hidden-character"),
                "{hidden:?}"
            );
        }
        for command in ["/clear", "  /model opus", "!rm -rf build", " !ls"] {
            assert_eq!(text_refusal(command), Some("text-command"), "{command:?}");
        }
        assert_eq!(text_refusal("open /Applications in Finder"), None);
    }

    #[test]
    fn a_request_id_is_a_lowercase_uuid() {
        assert!(request_id_ok(ID));
        for bad in [
            "",
            "abc",
            "123E4567-E89B-42D3-A456-426614174000",
            "123e4567e89b42d3a456426614174000",
            "{123e4567-e89b-42d3-a456-426614174000}",
            "123e4567-e89b-42d3-a456-426614174000 ",
        ] {
            assert!(!request_id_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_target_is_this_pc_or_a_hashed_device_id_and_its_label_carries_no_more() {
        assert_eq!(Target::parse("pc"), Some(Target::Pc));
        assert_eq!(
            Target::parse("phone-0123456789ab"),
            Some(Target::Device("phone-0123456789ab".into()))
        );
        assert_eq!(
            Target::parse("phone-android-0123456789ab"),
            Some(Target::Device("phone-android-0123456789ab".into()))
        );
        for bad in [
            "",
            "PC",
            "desktop",
            "phone-",
            "phone-XYZ",
            "phone-0123456789ABCD",
            "phone-00008110-001A2B3C4D5E6F7G",
            "phone-0123456789abcdef0",
            "emulator-5554",
            "192.0.2.10:5555",
        ] {
            assert_eq!(Target::parse(bad), None, "{bad:?}");
        }
        assert_eq!(
            CuTarget::of("phone-0123456789ab"),
            CuTarget {
                id: "phone-0123456789ab".into(),
                label: "iOS · 89ab".into()
            }
        );
        assert_eq!(
            CuTarget::of("phone-android-0123456789ab").label,
            "Android · 89ab"
        );
    }

    #[test]
    fn the_prompt_is_one_line_that_says_where_and_nowhere_else_and_grants_nothing() {
        let pc = prompt_for(&Target::Pc, "  Turn on dark mode  ");
        assert!(pc.starts_with("[ZeroCode phone request]"));
        assert!(pc.contains("on this PC with desktop Computer Use"));
        assert!(pc.contains("on no mobile device"));
        assert!(pc.contains("grants no permission"));
        assert!(pc.ends_with(" Request: Turn on dark mode"));
        let device = prompt_for(&Target::Device("phone-0123456789ab".into()), "Open Maps");
        assert!(device.contains("zerocode-emulator --device phone-0123456789ab"));
        assert!(device.contains("the person approved on this PC"));
        assert!(device.contains("never do it on this PC or another device instead"));
        assert!(!device.contains("desktop Computer Use"));
        for prompt in [&pc, &device] {
            assert_eq!(
                text_refusal(prompt.trim_start_matches('[')),
                None,
                "{prompt}"
            );
            assert!(!prompt.chars().any(line_break), "{prompt}");
        }
    }

    #[test]
    fn phone_recheck_recovers_a_cleared_zo_line_and_keeps_a_real_draft() {
        use crate::human_input;
        use std::time::{Duration, Instant};
        const TERM: u32 = 481_109;
        let input = Pane {
            term: TERM,
            agent: "zo",
            draft: true,
            ..pane()
        };
        for (body, empty) in [
            ("아직 작성 중", false),
            ("Ask zo to do anything", false),
            ("\x1b[2mAsk zo to do anything\x1b[22m", true),
        ] {
            human_input::forget_term(TERM);
            human_input::provider_said(TERM, true, true);
            human_input::typed(TERM);
            let screen = crate::composer_empty::fixtures::zo_with_caret("◆", body);
            let output = Instant::now() + Duration::from_secs(1);
            let send = checked_seat(input, || {
                human_input::recheck_grid(
                    TERM,
                    input.agent,
                    screen.grid(),
                    Some(output),
                    output + Duration::from_secs(1),
                );
            });
            assert_eq!(send.is_ok(), empty);
            assert_eq!(human_input::holds_a_draft(TERM), !empty);
        }
        human_input::forget_term(TERM);
        for blocked in [
            Pane {
                line_taken: true,
                ..input
            },
            Pane {
                asking: true,
                ..input
            },
            Pane {
                launch: None,
                ..input
            },
            Pane {
                shell_pane: true,
                ..input
            },
            Pane {
                state: "working",
                ..input
            },
        ] {
            assert!(checked_seat(blocked, || panic!("a non-composer blocker must stand")).is_err());
        }
    }

    #[test]
    fn only_a_launched_agent_heard_at_rest_with_a_free_line_takes_work() {
        let seat = seat_of(&pane()).expect("at rest");
        assert_eq!(seat.identity, r#"[7,"claude",99,"session-a","t-1"]"#);
        assert_eq!(seat.now, r#"[[7,"claude",99,"session-a","t-1"],40]"#);
        assert!(
            seat_of(&Pane {
                state: "idle",
                ..pane()
            })
            .is_ok(),
            "an agent that never worked yet"
        );
        let refused = |changed: Pane<'static>| seat_of(&changed).unwrap_err();
        assert_eq!(
            refused(Pane {
                shell_pane: true,
                ..pane()
            }),
            Unready::NotAgent,
            "an agent typed into a shell"
        );
        assert_eq!(
            refused(Pane {
                launch: None,
                ..pane()
            }),
            Unready::NotAgent,
            "a pane the window launched nothing in"
        );
        assert_eq!(
            refused(Pane {
                heard_since: None,
                ..pane()
            }),
            Unready::NotAgent,
            "an agent that never said where it stands"
        );
        assert_eq!(
            refused(Pane {
                ledger: "released",
                ..pane()
            }),
            Unready::Ended
        );
        assert_eq!(
            refused(Pane {
                asking: true,
                ..pane()
            }),
            Unready::Waiting
        );
        assert_eq!(
            refused(Pane {
                state: "needs-attention",
                ..pane()
            }),
            Unready::Waiting
        );
        assert_eq!(
            refused(Pane {
                state: "working",
                ..pane()
            }),
            Unready::Busy
        );
        assert_eq!(
            refused(Pane {
                line_taken: true,
                ..pane()
            }),
            Unready::Busy
        );
        assert_eq!(
            refused(Pane {
                draft: true,
                ..pane()
            }),
            Unready::Composing
        );
        assert!(
            seat_of(&Pane {
                ledger: "active",
                ..pane()
            })
            .is_ok()
        );
        for (changed, what) in [
            (
                Pane {
                    launch: Some(100),
                    ..pane()
                },
                "launch",
            ),
            (
                Pane {
                    session: Some("session-b"),
                    ..pane()
                },
                "session",
            ),
            (
                Pane {
                    task: Some("t-2"),
                    ..pane()
                },
                "task",
            ),
            (
                Pane {
                    heard_since: Some(41),
                    ..pane()
                },
                "rest",
            ),
            (
                Pane {
                    agent: "codex",
                    ..pane()
                },
                "agent",
            ),
        ] {
            let moved = seat_of(&changed).unwrap();
            assert_ne!(moved.now, seat.now, "{what}");
            if what == "rest" {
                assert_eq!(moved.identity, seat.identity, "a new turn renamed the pane");
            } else {
                assert_ne!(moved.identity, seat.identity, "{what}");
            }
        }
    }

    #[test]
    fn a_key_holds_for_its_phone_token_and_seat_and_lapses() {
        let keys = Keys::new(Some([7; 32]));
        let now = 10 * KEY_WINDOW_MS + 5;
        let key = keys.mint("d1", "hash-1", "seat", now).expect("a key");
        assert!(!key.contains('/'));
        assert_eq!(
            keys.mint("d1", "hash-1", "seat", now + 1),
            Some(key.clone())
        );
        assert_eq!(
            keys.check(&key, "d1", "hash-1", "seat", now),
            KeyVerdict::Valid
        );
        assert_eq!(
            keys.check(&key, "d1", "hash-1", "seat", now + KEY_WINDOW_MS),
            KeyVerdict::Valid,
            "the next window still takes it"
        );
        assert_eq!(
            keys.check(&key, "d1", "hash-1", "seat", now + 2 * KEY_WINDOW_MS),
            KeyVerdict::Expired
        );
        for (device, token, seat) in [
            ("d2", "hash-1", "seat"),
            ("d1", "hash-2", "seat"),
            ("d1", "hash-1", "other seat"),
        ] {
            assert_eq!(
                keys.check(&key, device, token, seat, now),
                KeyVerdict::Changed,
                "{device} {token} {seat}"
            );
        }
        assert_eq!(
            Keys::new(Some([8; 32])).check(&key, "d1", "hash-1", "seat", now),
            KeyVerdict::Changed,
            "another listener's key"
        );
        let (window, mac) = key.split_once('.').unwrap();
        for bad in [
            String::new(),
            "zz".into(),
            mac.to_string(),
            format!("{}.{mac}", window.to_uppercase()),
            format!("+{window}.{mac}"),
            format!("{:x}.{mac}", 11),
        ] {
            assert_eq!(
                keys.check(&bad, "d1", "hash-1", "seat", now),
                KeyVerdict::Malformed,
                "{bad:?}"
            );
        }
        assert_eq!(Keys::new(None).mint("d1", "hash-1", "seat", now), None);
        assert_eq!(
            Keys::new(None).check(&key, "d1", "hash-1", "seat", now),
            KeyVerdict::Malformed
        );
    }

    #[test]
    fn a_seat_tag_holds_across_key_renewals_and_is_never_a_key() {
        let keys = Keys::new(Some([7; 32]));
        let tag = keys.seat_tag("d1", "hash-1", "seat").expect("a tag");
        assert_eq!(keys.seat_tag("d1", "hash-1", "seat"), Some(tag.clone()));
        for (device, token, seat) in [
            ("d2", "hash-1", "seat"),
            ("d1", "hash-2", "seat"),
            ("d1", "hash-1", "other seat"),
        ] {
            assert_ne!(
                keys.seat_tag(device, token, seat),
                Some(tag.clone()),
                "{device} {token} {seat}"
            );
        }
        assert_ne!(
            Keys::new(Some([8; 32])).seat_tag("d1", "hash-1", "seat"),
            Some(tag.clone()),
            "another listener's tag"
        );
        let now = 10 * KEY_WINDOW_MS;
        let key = keys.mint("d1", "hash-1", "seat", now).unwrap();
        assert!(!key.contains(&tag), "a key carries the tag");
        assert_eq!(
            keys.check(&tag, "d1", "hash-1", "seat", now),
            KeyVerdict::Malformed
        );
        assert_eq!(
            keys.check(&format!("{:x}.{tag}", 10), "d1", "hash-1", "seat", now),
            KeyVerdict::Changed,
            "a tag in a key's place"
        );
        assert_eq!(Keys::new(None).seat_tag("d1", "hash-1", "seat"), None);
    }

    #[test]
    fn a_request_id_is_spent_once_per_phone_and_the_store_is_bounded() {
        let mut requests = Requests::default();
        assert_eq!(requests.reserve("d1", ID, 0), Reserve::Taken);
        assert_eq!(requests.reserve("d1", ID, 1), Reserve::Duplicate);
        assert!(requests.seen("d1", ID, 2));
        assert_eq!(
            requests.reserve("d2", ID, 3),
            Reserve::Taken,
            "another phone's id is its own"
        );
        requests.release("d1", ID);
        assert_eq!(
            requests.reserve("d1", ID, 4),
            Reserve::Taken,
            "an id given back"
        );
        assert!(
            !requests.seen("d1", ID, 4 + REQUEST_MEMORY_MS),
            "remembered past any key it could ride"
        );

        let mut full = Requests::default();
        for at in 0..MAX_REQUESTS {
            assert_eq!(full.reserve("d1", &format!("id-{at}"), 0), Reserve::Taken);
        }
        assert_eq!(full.reserve("d1", "one more", 1), Reserve::Full);
        assert_eq!(
            full.reserve("d1", "one more", REQUEST_MEMORY_MS),
            Reserve::Taken,
            "the oldest are forgotten in time, not pushed out"
        );
    }
}
