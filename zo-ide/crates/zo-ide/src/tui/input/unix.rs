//! Incremental raw-mode input. No reads here: a snapshot may stop in the middle
//! of a character, a control sequence or a bracketed paste.

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MediaKeyCode, ModifierKeyCode, MouseButton, MouseEvent, MouseEventKind};

use super::InputEvent;

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const MAX_SEQUENCE: usize = 256;
const MAX_PASTE: usize = 16 * 1024 * 1024;
const ESC_DELAY: Duration = Duration::from_millis(50);
const REPLY_GAP: Duration = Duration::from_millis(150);

enum CsiStep {
    Pending,
    Complete(Option<Event>),
}

fn is_non_mouse_csi(pending: &[u8]) -> bool {
    pending.starts_with(b"\x1b[") && !pending.starts_with(b"\x1b[M")
}

fn is_escape_opener(byte: u8) -> bool {
    matches!(byte, b'[' | b']' | b'O')
}

fn is_unpaired_control_header(pending: &[u8]) -> bool {
    matches!(pending, b"\x1b[" | b"\x1b[[" | b"\x1bO")
        || (pending.starts_with(b"\x1b[M") && pending.len() < 6)
}

fn csi_complete(first: u8, len: usize, prev: Option<u8>, byte: u8) -> bool {
    match first {
        b'<' => matches!(byte, b'm' | b'M'),
        b'?' => (byte == b'u' && len >= 5) || byte == b'c' || (byte == b'y' && prev == Some(b'$')),
        _ => (0x40..=0x7e).contains(&byte),
    }
}

#[derive(Default)]
struct Paste {
    bytes: Vec<u8>,
    matched: usize,
    discarded: bool,
}

impl Paste {
    // A possible terminator doesn't count towards the payload limit. Only its
    // first byte can also begin another terminator, including across reads.
    fn push(&mut self, byte: u8) -> bool {
        if byte == PASTE_END[self.matched] {
            self.matched += 1;
            return self.matched == PASTE_END.len();
        }
        let begins = byte == PASTE_END[0];
        if !self.discarded {
            if self.bytes.len() + self.matched + usize::from(!begins) > MAX_PASTE {
                self.bytes = Vec::new();
                self.discarded = true;
            } else {
                self.bytes.extend_from_slice(&PASTE_END[..self.matched]);
                if !begins {
                    self.bytes.push(byte);
                }
            }
        }
        self.matched = usize::from(begins);
        false
    }

    fn event(self) -> Option<Event> {
        // An empty paste has no effect. Reserve that event on the Unix reader
        // for the discard notice, in order with the following input.
        if self.discarded {
            return Some(Event::Paste(String::new()));
        }
        if self.bytes.is_empty() {
            return None;
        }
        let text = String::from_utf8(self.bytes).unwrap_or_else(|bad| {
            String::from_utf8_lossy(bad.as_bytes()).into_owned()
        });
        Some(Event::Paste(text))
    }
}

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
    // Restoring an interrupted sequence may produce more keys than bytes read.
    // Stop and the next reservation must see the same unpublished keys.
    pub(super) deferred: std::collections::VecDeque<InputEvent>,
    paste: Option<Paste>,
    // A navigation sequence can interrupt an OSC without ending the reply.
    interrupted_colour: Option<Vec<u8>>,
    // Only bytes after this boundary can belong to an interrupted new input.
    protected: Option<usize>,
    // Overlong CSI payloads drain until a CSI final byte instead of failing.
    discard_csi: Option<u8>,
    // Marks the next published event ambiguous after an aborted colour prefix.
    mark_next_ambiguous: bool,
    deadline: Option<Instant>,
    pub(super) cursor_row: Option<u16>,
    pub(super) palette: Option<Vec<u8>>,
}

impl Decoder {
    pub(super) fn feed_reserved(
        &mut self,
        bytes: &[u8],
        more: bool,
        slots: &mut usize,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut deferred = std::mem::take(&mut self.deferred);
        let result = self.feed(bytes, more, &mut |event| {
            if *slots != 0 {
                *slots -= 1;
                return publish(event);
            }
            // Only a suffix of the one sequence begun before this read can
            // exceed the byte budget. Drain it before reading another batch.
            if deferred.len() >= MAX_SEQUENCE {
                return Err(io::Error::other("terminal recovery overflow"));
            }
            deferred.push_back(event);
            Ok(())
        });
        self.deferred = deferred;
        result
    }

    pub(super) fn at_boundary(&self) -> bool {
        self.paste.is_none()
            && self.discard_csi.is_none()
            && (self.pending.is_empty() || (self.pending.starts_with(b"\x1b]") && self.deadline.is_none()))
    }

    // Keep parsing the prefix: it may still be the start of a paste or report.
    pub(super) fn stop(&mut self) {
        self.interrupted_colour = None;
        self.mark_next_ambiguous = false;
        if self.paste.is_none() && self.pending.starts_with(b"\x1b") {
            self.protected = Some(self.pending.len());
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn expire(&mut self, now: Instant) -> Option<InputEvent> {
        if self.deadline.is_none_or(|at| now < at) {
            return None;
        }
        self.deadline = None;
        // ST can straddle an arbitrarily long gap after a complete RGB value.
        if self.pending.strip_suffix(b"\x1b").is_some_and(complete_colour) {
            return None;
        }
        if (self.discard_csi.is_some() || is_non_mouse_csi(&self.pending))
            && self.pending.ends_with(b"\x1b")
        {
            // Emit a timed-out Esc while keeping the CSI or discard state
            // intact so any late remainder (e.g. `;1R`) still discards cleanly.
            let emit = self.protected != Some(self.pending.len());
            self.pending.pop();
            if emit {
                self.mark_next_ambiguous = false;
                self.interrupted_colour = None;
                return Some(InputEvent::fresh(Event::Key(KeyCode::Esc.into())));
            }
            return None;
        }
        if self.pending.ends_with(b"\x1b") {
            // A colour terminator is ESC followed by a backslash. Trailing ESC
            // inside an unfinished OSC belongs to the user unless Stop owns it;
            // once emitted as Esc, the decoder returns to ground state.
            let emit = self.protected != Some(self.pending.len());
            self.reset();
            if emit {
                self.mark_next_ambiguous = false;
                self.interrupted_colour = None;
                return Some(InputEvent::fresh(Event::Key(KeyCode::Esc.into())));
            }
            return None;
        }
        // Silence is not a terminator. Repeated gaps cannot move the first
        // ambiguous byte into the part of the reply that we own.
        self.protected.get_or_insert(self.pending.len());
        None
    }

    fn reset(&mut self) {
        self.pending.clear();
        self.protected = None;
        self.discard_csi = None;
        self.deadline = None;
    }

    // The probe deadline stops colour collection, not recognition of a reply.
    // On a truncated reply, let the caller decode the interrupting byte once.
    fn consume_palette_byte(
        &mut self,
        byte: u8,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<bool> {
        let payload = &self.pending[2..];
        if byte == 7 || (payload.ends_with(b"\x1b") && byte == b'\\') {
            if let Some(replies) = &mut self.palette {
                if replies.len() + self.pending.len() < 4_096 {
                    replies.extend_from_slice(&self.pending);
                    replies.push(byte);
                }
            }
            self.reset();
            return Ok(true);
        }
        if payload.ends_with(b"\x1b") {
            // A CSI/SS3 key can arrive between two chunks of one colour.
            let stopped = self.protected == Some(self.pending.len());
            let had_digits = !payload.contains(&b':') && payload.iter().any(u8::is_ascii_digit);
            if matches!(byte, b'[' | b'O') && payload.contains(&b':') {
                self.pending.pop();
                self.interrupted_colour = Some(std::mem::take(&mut self.pending));
            }
            self.reset();
            if had_digits {
                self.mark_next_ambiguous = true;
            }
            self.pending.push(0x1b);
            self.protected = stopped.then_some(1);
            return Ok(false);
        }
        if byte.is_ascii_hexdigit() && payload.contains(&b':') {
            let component = payload.rsplit(|&b| matches!(b, b':' | b'/')).next().unwrap_or_default();
            if component.len() >= 4 {
                if self.protected == Some(self.pending.len()) {
                    // The 4-digit component was already full before the gap;
                    // this 5th hex digit is unambiguously fresh user input.
                    self.reset();
                    return Ok(false);
                }
                self.restore_suffix(component.len(), publish)?;
                self.reset();
                publish(InputEvent::ambiguous(Event::Key(raw_key(char::from(byte), false))))?;
                return Ok(true);
            }
        }
        let continues = match payload {
            b"" => matches!(byte, b'1' | b'4'),
            b"1" => matches!(byte, b'0' | b'1'),
            b"10" | b"11" | b"4" => byte == b';',
            _ => matches!(byte.to_ascii_lowercase(), b'0'..=b'9' | b'a'..=b'f' | b'r' | b'g' | b':' | b'/' | b';' | b' ' | 0x1b),
        };
        if continues {
            if self.pending.len() >= MAX_SEQUENCE {
                self.reset();
                self.mark_next_ambiguous = true;
                return Ok(true);
            }
            self.pending.push(byte);
            Ok(true)
        } else {
            let in_value = payload.contains(&b':');
            let had_digits = payload.iter().any(u8::is_ascii_digit);
            if in_value && byte != 3 {
                if let Some(boundary) = self.protected.filter(|&start| start < self.pending.len()) {
                    self.restore_range(boundary, publish)?;
                }
            }
            self.reset();
            if byte == b'\r' {
                publish(InputEvent::ambiguous(Event::Key(KeyCode::Enter.into())))?;
                return Ok(true);
            }
            if had_digits && byte != 3 && byte != 0x1b {
                // Mark the aborting non-Enter event ambiguous so prompts clear
                // preselected defaults without injecting a synthetic Enter.
                self.mark_next_ambiguous = true;
            }
            Ok(false)
        }
    }

    fn restore_suffix(
        &self,
        count: usize,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(boundary) = self.protected {
            let start = boundary.max(self.pending.len() - count);
            self.restore_range(start, publish)?;
        }
        Ok(())
    }

    fn restore_range(
        &self,
        start: usize,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        for &byte in self.pending.get(start..).unwrap_or_default() {
            if byte.is_ascii_graphic() || byte == b' ' {
                publish(InputEvent::ambiguous(Event::Key(raw_key(char::from(byte), false))))?;
            }
        }
        Ok(())
    }

    fn consume_payload(
        &mut self,
        byte: u8,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<bool> {
        if let Some(paste) = &mut self.paste {
            if paste.push(byte) {
                let finished = std::mem::take(paste);
                self.paste = None;
                if let Some(event) = finished.event() {
                    publish(InputEvent::fresh(event))?;
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    // A byte that rules out a reply can also release its buffered suffix.
    pub(super) fn feed(
        &mut self,
        bytes: &[u8],
        more: bool,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if self.protected.is_some()
            || (self.pending.starts_with(b"\x1b]") && !self.pending.ends_with(b"\x1b"))
        {
            if let Some(event) = self.expire(Instant::now()) {
                publish(event)?;
            }
        }
        self.deadline = None;
        for &byte in bytes {
            if self.consume_payload(byte, publish)? {
                continue;
            }
            if self.handle_csi_control(byte, publish)? {
                continue;
            }
            if self.pending.starts_with(b"\x1b]") && self.consume_palette_byte(byte, publish)? {
                continue;
            }
            self.recover_interrupted_input(byte);
            self.pending.push(byte);
            let event = match self.pending.as_slice() {
                b"\x1b" | b"\x1b]" | b"\x1bO" | b"\x1b[" | b"\x1b[[" => continue,
                b"\x1b\x1b" => {
                    if self.protected.is_none() {
                        self.mark_next_ambiguous = false;
                        self.interrupted_colour = None;
                        publish(InputEvent::fresh(Event::Key(KeyCode::Esc.into())))?;
                    }
                    self.protected = None;
                    self.pending.truncate(1);
                    continue;
                }
                [0x1b, b'O', last] => navigation(*last).map(|code| Event::Key(code.into())),
                [0x1b, b'[', b'[', key @ b'A'..=b'E'] => {
                    Some(Event::Key(KeyCode::F(key - b'A' + 1).into()))
                }
                [0x1b, b'[', b'[', _] => None,
                [0x1b, b'[', b'M', ..] if self.pending.len() < 6 => continue,
                [0x1b, b'[', b'M', button, x, y] => mouse(*button, *x, *y),
                [0x1b, b'[', first, ..] => match self.decode_csi(*first, byte) {
                    CsiStep::Pending => continue,
                    CsiStep::Complete(event) => event,
                },
                raw => {
                    if self.pending.len() > MAX_SEQUENCE {
                        self.reset();
                        continue;
                    }
                    let (data, alt) = raw.strip_prefix(b"\x1b").map_or((raw, false), |v| (v, true));
                    let text = match std::str::from_utf8(data) {
                        Ok(text) => text,
                        Err(err) if err.error_len().is_none() => continue,
                        Err(_) => {
                            self.reset();
                            continue;
                        }
                    };
                    text.chars().next().map(|ch| Event::Key(raw_key(ch, alt)))
                }
            };
            let stopped = self.protected.is_some();
            self.reset();
            if let Some(prefix) = self.interrupted_colour.take() {
                if self.paste.is_none() && matches!(&event, Some(Event::Key(_))) {
                    self.protected = Some(prefix.len());
                    self.pending = prefix;
                }
            }
            if let Some(event) = event.filter(|event| !stopped || !matches!(event, Event::Key(_))) {
                let ambiguous = matches!(event, Event::Key(_)) && std::mem::take(&mut self.mark_next_ambiguous);
                let item = if ambiguous { InputEvent::ambiguous(event) } else { InputEvent::fresh(event) };
                publish(item)?;
            }
        }
        if !more && self.paste.is_none() {
            self.flush_lone_escape(publish)?;
            self.deadline = match self.pending.as_slice() {
                b"\x1b" | [0x1b, b']', .., 0x1b] => Some(Instant::now() + ESC_DELAY),
                [0x1b, b'[', .., 0x1b] if is_non_mouse_csi(&self.pending) => Some(Instant::now() + ESC_DELAY),
                [0x1b, b']', ..] if self.protected != Some(self.pending.len()) => Some(Instant::now() + REPLY_GAP),
                _ => None,
            };
        }
        Ok(())
    }

    // Match crossterm 0.29 (`parse.rs:36-42`): a lone ESC at end of a read is
    // immediately an Esc press, not a pending Alt prefix.
    fn flush_lone_escape(
        &mut self,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.pending == b"\x1b" && self.discard_csi.is_none() && self.protected.is_none() {
            self.reset();
            self.mark_next_ambiguous = false;
            self.interrupted_colour = None;
            publish(InputEvent::fresh(Event::Key(KeyCode::Esc.into())))?;
        }
        Ok(())
    }

    fn handle_csi_control(
        &mut self,
        byte: u8,
        publish: &mut impl FnMut(InputEvent) -> io::Result<()>,
    ) -> io::Result<bool> {
        if byte == 3
            && (self.discard_csi.is_some()
                || is_non_mouse_csi(&self.pending)
                || self.pending == b"\x1bO")
        {
            // Ctrl-C cannot belong to a CSI; emit immediately while keeping the
            // CSI intact so late remainders stay discarded.
            self.mark_next_ambiguous = false;
            publish(InputEvent::fresh(Event::Key(raw_key('\x03', false))))?;
            return Ok(true);
        }
        if let Some(first) = self.discard_csi {
            if byte == 0x1b && !matches!(first, b'<' | b'?') {
                self.pending.clear();
                self.pending.push(0x1b);
            } else if self.pending == b"\x1b" && is_escape_opener(byte) {
                self.reset();
                self.pending.extend_from_slice(&[0x1b, byte]);
            } else {
                let prev = self.pending.last().copied();
                self.pending.clear();
                if csi_complete(first, MAX_SEQUENCE, prev, byte) {
                    self.reset();
                    if first == b'?' && byte == b'y' {
                        self.mark_next_ambiguous = true;
                    }
                } else if first == b'?' && byte == b'$' {
                    self.pending.push(b'$');
                }
            }
            return Ok(true);
        }
        if byte == 0x1b && is_unpaired_control_header(&self.pending) {
            // Discard only the unpaired header (including incomplete X10 mouse
            // `ESC [ M` with 0..2 trailing bytes) and start fresh on the new ESC
            // so a following multi-byte key (e.g. Shift+Up, Home, Paste) stays intact.
            self.reset();
            self.pending.push(0x1b);
            return Ok(true);
        }
        if is_non_mouse_csi(&self.pending)
            && self.pending.ends_with(b"\x1b")
            && is_escape_opener(byte)
            && !matches!(self.pending.get(2), Some(b'<' | b'?'))
        {
            // A new CSI/OSC/SS3 interrupted an unfinished CSI; restart on ESC +
            // introducer so `[` does not close the old CSI and leak digits.
            self.reset();
            self.pending.extend_from_slice(&[0x1b, byte]);
            return Ok(true);
        }
        Ok(false)
    }

    // Match crossterm parse_csi: parameterised CSIs wait for a final byte and
    // discard on parse failure; unknown first bytes after ESC [ discard now.
    fn decode_csi(&mut self, first: u8, byte: u8) -> CsiStep {
        if matches!(first, b'<' | b'?' | b'0'..=b'9') {
            let prev = self.pending.get(self.pending.len().saturating_sub(2)).copied();
            if !csi_complete(first, self.pending.len(), prev, byte) {
                if self.pending.len() >= MAX_SEQUENCE {
                    self.pending.clear();
                    self.protected = None;
                    self.discard_csi = Some(first);
                }
                return CsiStep::Pending;
            }
            if first == b'?' && byte == b'y' {
                // DECRQM terminates on `y` instead of hanging like crossterm,
                // while marking the next key ambiguous so a swallowed denial
                // before `y\r` cannot confirm a default.
                self.mark_next_ambiguous = true;
                return CsiStep::Complete(None);
            }
            if self.pending == PASTE_START {
                self.paste = Some(Paste::default());
                CsiStep::Complete(None)
            } else {
                CsiStep::Complete(csi(&self.pending[2..self.pending.len() - 1], byte, &mut self.cursor_row))
            }
        } else if (0x40..=0x7e).contains(&first) {
            CsiStep::Complete(csi(b"", first, &mut self.cursor_row))
        } else {
            CsiStep::Complete(None)
        }
    }

    fn recover_interrupted_input(&mut self, byte: u8) {
        // Stop owns the Esc, not an Alt modifier on the next character.
        if self.protected.is_some() && self.pending == b"\x1b" && !is_escape_opener(byte) {
            self.interrupted_colour = None;
            self.reset();
            return;
        }
        let data = self.pending.strip_prefix(b"\x1b").unwrap_or(&self.pending);
        // A new lead byte cannot complete a truncated UTF-8 scalar.
        if data.first().is_some_and(|b| !b.is_ascii()) && byte & 0xc0 != 0x80 {
            self.interrupted_colour = None;
            self.reset();
        }
    }
}

fn complete_colour(sequence: &[u8]) -> bool {
    let Some(value) = sequence.splitn(2, |&b| b == b':').nth(1) else { return false };
    let mut fields = value.split(|&b| b == b'/');
    (0..3).all(|_| fields.next().is_some_and(|field| {
        (1..=4).contains(&field.len()) && field.iter().all(u8::is_ascii_hexdigit)
    })) && fields.next().is_none()
}

fn raw_key(ch: char, alt: bool) -> KeyEvent {
    let mut flags = if alt { KeyModifiers::ALT } else { KeyModifiers::NONE };
    let code = match ch {
        '\r' => KeyCode::Enter,
        '\t' => KeyCode::Tab,
        '\x7f' => KeyCode::Backspace,
        '\0'..='\x1f' => {
            flags |= KeyModifiers::CONTROL;
            KeyCode::Char(match ch {
                '\0' => ' ',
                '\x1c'..='\x1f' => char::from(ch as u8 - 28 + b'4'),
                _ => char::from(ch as u8 - 1 + b'a'),
            })
        }
        _ => {
            flags.set(KeyModifiers::SHIFT, ch.is_uppercase());
            KeyCode::Char(ch)
        }
    };
    KeyEvent::new(code, flags)
}

fn navigation(last: u8) -> Option<KeyCode> {
    Some(match last {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'F' => KeyCode::End,
        b'H' => KeyCode::Home,
        b'P'..=b'S' => KeyCode::F(last - b'P' + 1),
        _ => return None,
    })
}

fn tilde(number: u8) -> Option<KeyCode> {
    Some(match number {
        1 | 7 => KeyCode::Home,
        4 | 8 => KeyCode::End,
        2 => KeyCode::Insert,
        3 => KeyCode::Delete,
        5 => KeyCode::PageUp,
        6 => KeyCode::PageDown,
        11..=15 => KeyCode::F(number - 10),
        17..=21 => KeyCode::F(number - 11),
        23..=26 => KeyCode::F(number - 12),
        28..=29 => KeyCode::F(number - 15),
        31..=34 => KeyCode::F(number - 17),
        _ => return None,
    })
}

fn csi(body: &[u8], last: u8, cursor_row: &mut Option<u16>) -> Option<Event> {
    let params = std::str::from_utf8(body).ok()?;
    match (params, last) {
        ("", b'I') => return Some(Event::FocusGained),
        ("", b'O') => return Some(Event::FocusLost),
        ("", b'Z') => return Some(Event::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))),
        (_, b'R') if !params.is_empty() => {
            let (row, col) = params.split_once(';')?;
            col.parse::<u16>().ok()?.checked_sub(1)?;
            *cursor_row = Some(row.parse::<u16>().ok()?.checked_sub(1)?);
            return None;
        }
        (_, b'm' | b'M') => return mouse_report(params, last),
        _ if params.starts_with('?') => return None,
        _ => {}
    }
    // xterm's modifyOtherKeys, `CSI 27 ; modifier ; code ~`, which Ghostty
    // sends for Shift+Enter unasked. crossterm drops it, so only a key held
    // with a modifier is made of it: never a plain Enter.
    if let (b'~', Some(rest)) = (last, params.strip_prefix("27;")) {
        let (modifier, code) = rest.split_once(';')?;
        if !code.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return csi(format!("{code};{modifier}").as_bytes(), b'u', cursor_row)
            .filter(|event| matches!(event, Event::Key(key) if !key.modifiers.is_empty()));
    }
    let mut fields = params.split(';');
    let first = fields.next()?;
    let fallback = if matches!(last, b'~' | b'u') || first.is_empty() { "1" } else { first };
    let mut mode = fields.next().unwrap_or(fallback).split(':');
    let bits = mode.next()?.parse::<u8>().ok()?.saturating_sub(1);
    let mut modifiers = key_modifiers(bits);
    let mut state = KeyEventState::NONE;
    state.set(KeyEventState::CAPS_LOCK, bits & 64 != 0);
    state.set(KeyEventState::NUM_LOCK, bits & 128 != 0);
    let kind = match mode.next() {
        None | Some("1") => KeyEventKind::Press,
        Some("2") => KeyEventKind::Repeat,
        Some("3") => KeyEventKind::Release,
        _ => return None,
    };
    if mode.next().is_some()
        || fields.next().is_some_and(|text| {
            last != b'u' || text.is_empty() || text.split(':').any(|cp| cp.parse::<u32>().is_err())
        })
        || fields.next().is_some()
    {
        return None;
    }
    let code = match last {
        b'~' => tilde(first.parse().ok()?)?,
        b'u' => encoded_key(first, &mut modifiers, &mut state)?,
        _ => navigation(last)?,
    };
    Some(Event::Key(KeyEvent::new_with_kind_and_state(code, modifiers, kind, state)))
}

// The terminal wire order is Shift, Alt, Control, not the bit order of KeyModifiers.
fn key_modifiers(bits: u8) -> KeyModifiers {
    let mut result = KeyModifiers::NONE;
    result.set(KeyModifiers::SHIFT, bits & 1 != 0);
    result.set(KeyModifiers::ALT, bits & 2 != 0);
    result.set(KeyModifiers::CONTROL, bits & 4 != 0);
    result.set(KeyModifiers::SUPER, bits & 8 != 0);
    result.set(KeyModifiers::HYPER, bits & 16 != 0);
    result.set(KeyModifiers::META, bits & 32 != 0);
    result
}

fn encoded_key(first: &str, modifiers: &mut KeyModifiers, state: &mut KeyEventState) -> Option<KeyCode> {
    let mut fields = first.split(':');
    let point = fields.next()?.parse::<u32>().ok()?;
    if modifiers.contains(KeyModifiers::SHIFT) {
        if let Some(shifted) = fields.next().and_then(|s| s.parse().ok()).and_then(char::from_u32) {
            return Some(KeyCode::Char(shifted));
        }
    }
    Some(match point {
        9 if modifiers.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        9 => KeyCode::Tab,
        13 => KeyCode::Enter,
        27 => KeyCode::Esc,
        127 => KeyCode::Backspace,
        57358 => KeyCode::CapsLock,
        57359 => KeyCode::ScrollLock,
        57360 => KeyCode::NumLock,
        57361 => KeyCode::PrintScreen,
        57362 => KeyCode::Pause,
        57363 => KeyCode::Menu,
        57376..=57398 => KeyCode::F(u8::try_from(point - 57363).ok()?),
        57399..=57427 => {
            state.insert(KeyEventState::KEYPAD);
            keypad(point)?
        }
        57428..=57440 => {
            use MediaKeyCode as M;
            let keys = [M::Play, M::Pause, M::PlayPause, M::Reverse, M::Stop, M::FastForward,
                M::Rewind, M::TrackNext, M::TrackPrevious, M::Record, M::LowerVolume, M::RaiseVolume, M::MuteVolume];
            KeyCode::Media(*keys.get(usize::try_from(point - 57428).ok()?)?)
        }
        57441..=57454 => {
            use ModifierKeyCode as M;
            let keys = [M::LeftShift, M::LeftControl, M::LeftAlt, M::LeftSuper, M::LeftHyper, M::LeftMeta,
                M::RightShift, M::RightControl, M::RightAlt, M::RightSuper, M::RightHyper, M::RightMeta,
                M::IsoLevel3Shift, M::IsoLevel5Shift];
            let index = usize::try_from(point - 57441).ok()?;
            if index < 12 {
                *modifiers |= key_modifiers([1, 4, 2, 8, 16, 32][index % 6]);
            }
            KeyCode::Modifier(*keys.get(index)?)
        }
        _ => KeyCode::Char(char::from_u32(point)?),
    })
}

fn keypad(point: u32) -> Option<KeyCode> {
    Some(match point {
        57399..=57413 => KeyCode::Char(char::from(*b"0123456789./*-+".get(usize::try_from(point - 57399).ok()?)?)),
        57414 => KeyCode::Enter,
        57415 => KeyCode::Char('='),
        57416 => KeyCode::Char(','),
        57417 => KeyCode::Left,
        57418 => KeyCode::Right,
        57419 => KeyCode::Up,
        57420 => KeyCode::Down,
        57421 => KeyCode::PageUp,
        57422 => KeyCode::PageDown,
        57423 => KeyCode::Home,
        57424 => KeyCode::End,
        57425 => KeyCode::Insert,
        57426 => KeyCode::Delete,
        57427 => KeyCode::KeypadBegin,
        _ => return None,
    })
}

fn mouse(button: u8, x: u8, y: u8) -> Option<Event> {
    mouse_event(button.checked_sub(32)?, u16::from(x.checked_sub(32)?), u16::from(y.checked_sub(32)?), false)
}

fn mouse_report(params: &str, last: u8) -> Option<Event> {
    let sgr = params.strip_prefix('<');
    let mut fields = sgr.unwrap_or(params).split(';');
    let button = fields.next()?.parse::<u8>().ok()?;
    let x = fields.next()?.parse().ok()?;
    let y = fields.next()?.parse().ok()?;
    if fields.next().is_some() || (sgr.is_none() && last != b'M') {
        return None;
    }
    let flags = if sgr.is_some() { button } else { button.checked_sub(32)? };
    mouse_event(flags, x, y, last == b'm')
}

fn mouse_event(flags: u8, x: u16, y: u16, release: bool) -> Option<Event> {
    use MouseEventKind as Kind;
    let button = match flags & 3 {
        1 => MouseButton::Middle,
        2 => MouseButton::Right,
        _ => MouseButton::Left,
    };
    let kind = match flags & 0xe3 {
        0..=2 if release => Kind::Up(button),
        0..=2 => Kind::Down(button),
        3 => Kind::Up(MouseButton::Left),
        32..=34 => Kind::Drag(button),
        35 | 96 | 97 => Kind::Moved,
        64 => Kind::ScrollUp,
        65 => Kind::ScrollDown,
        66 => Kind::ScrollLeft,
        67 => Kind::ScrollRight,
        _ => return None,
    };
    Some(Event::Mouse(MouseEvent {
        kind, column: x.checked_sub(1)?, row: y.checked_sub(1)?,
        modifiers: key_modifiers((flags >> 2) & 7),
    }))
}

#[cfg(test)]
#[path = "crossterm_ref_tests.rs"]
mod crossterm_ref;

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_split(bytes: &[u8], split: usize) -> Vec<Event> {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        let mut publish = |e: InputEvent| { events.push(e.event); Ok(()) };
        decoder.feed(&bytes[..split], split < bytes.len(), &mut publish).unwrap();
        decoder.feed(&bytes[split..], false, &mut publish).unwrap();
        events
    }

    #[test]
    fn control_replies_do_not_publish_their_digits_after_an_interruption() {
        for (bytes, keys) in [
            (b"\x1b]11;rgb:1111\x1b[D/1111/1111\x1b\\3".as_slice(), b"\x1b[D3".as_slice()),
            (b"\x1b]11;rgb:0\x1b[D111/2222/1111\x073", b"\x1b[D3"),
        ] {
            let expected = decode_split(keys, 0);
            for split in 0..=bytes.len() {
                assert_eq!(decode_split(bytes, split), expected, "{bytes:?} at {split}");
            }
        }
        // Alt+Shift+P and Alt+] 5 are ordinary Alt chords, never an unbounded swallow state.
        assert_eq!(
            decode_split(b"\x1bP1", 2),
            [
                Event::Key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::ALT)),
                Event::Key(KeyCode::Char('1').into()),
            ]
        );
        assert_eq!(
            decode_split(b"\x1b]5", 2),
            [Event::Key(KeyCode::Char('5').into())]
        );
    }

    #[test]
    fn ambiguous_colour_recovery_marks_only_aborted_colour_digits_and_enter() {
        let mut complete = Decoder::default();
        let mut out = Vec::new();
        complete.feed(b"\x1b]11;rgb:0000/0000/aaa1\x071", false, &mut |e| { out.push(e); Ok(()) }).unwrap();
        assert_eq!(out, [InputEvent::fresh(Event::Key(KeyCode::Char('1').into()))]);

        let mut full = Decoder::default();
        let mut out = Vec::new();
        full.feed(b"\x1b]11;rgb:0000/0000/aaaa", false, &mut |_| panic!("early")).unwrap();
        assert_eq!(full.expire(full.deadline().unwrap()), None);
        full.feed(b"2", false, &mut |e| { out.push(e); Ok(()) }).unwrap();
        assert_eq!(out, [InputEvent::fresh(Event::Key(KeyCode::Char('2').into()))]);

        let mut early = Decoder::default();
        let mut out = Vec::new();
        early.feed(b"\x1b]11;rgb:abc31", false, &mut |e| { out.push(e); Ok(()) }).unwrap();
        assert_eq!(out, [InputEvent::ambiguous(Event::Key(KeyCode::Char('1').into()))]);

        let mut delayed = Decoder::default();
        let mut out = Vec::new();
        delayed.feed(b"\x1b]11;rgb:0", false, &mut |_| panic!("early")).unwrap();
        assert_eq!(delayed.expire(delayed.deadline().unwrap()), None);
        delayed.feed(b"3\r", false, &mut |e| { out.push(e); Ok(()) }).unwrap();
        assert_eq!(
            out,
            [
                InputEvent::ambiguous(Event::Key(KeyCode::Char('3').into())),
                InputEvent::ambiguous(Event::Key(KeyCode::Enter.into())),
            ]
        );
    }

    #[test]
    fn oversized_paste_drains_through_a_split_end_without_losing_the_next_key() {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        let mut collect = |event: InputEvent| { events.push(event.event); Ok(()) };
        decoder.feed(PASTE_START, false, &mut collect).unwrap();
        decoder.feed(&vec![b'x'; MAX_PASTE + 1], false, &mut collect).unwrap();
        decoder.feed(b"1\r\x1b[20", false, &mut collect).unwrap();
        decoder.stop();
        decoder.feed(b"1~3", false, &mut collect).unwrap();
        assert!(decoder.at_boundary());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], Event::Paste(String::new()));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::Key(_))).count(), 1);
        assert_eq!(events.last(), Some(&Event::Key(KeyCode::Char('3').into())));
        assert!(!events.iter().any(|e| matches!(e, Event::Paste(text) if !text.is_empty())));
    }

    #[test]
    fn paste_limit_excludes_the_end_marker_but_counts_false_prefixes() {
        for extra in [0, 1] {
            let mut paste = Paste { bytes: vec![b'x'; MAX_PASTE - 4 + extra], ..Paste::default() };
            for &byte in b"\x1b[20\x1b[201" {
                assert!(!paste.push(byte));
            }
            assert!(paste.push(b'~'));
            let Some(Event::Paste(text)) = paste.event() else { panic!("missing paste result") };
            if extra == 0 {
                assert_eq!(text.len(), MAX_PASTE);
                assert!(text.ends_with("\x1b[20"));
            } else {
                assert!(text.is_empty());
            }
        }
        assert!(decode_split(b"\x1b[200~\x1b[201~", 7).is_empty());
    }

    #[test]
    fn lone_escape_expires_once_unless_stopped() {
        // Lone ESC at end of a read (`more = false`) emits Esc immediately at ground state.
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        decoder.feed(b"\x1b", false, &mut |event| { events.push(event); Ok(()) }).unwrap();
        assert_eq!(decoder.deadline(), None);
        assert!(decoder.at_boundary());
        assert_eq!(events, [InputEvent::fresh(Event::Key(KeyCode::Esc.into()))]);
        events.clear();
        decoder.feed(b"\r", false, &mut |event| { events.push(event); Ok(()) }).unwrap();
        assert_eq!(events, [InputEvent::fresh(Event::Key(KeyCode::Enter.into()))]);

        // Mid-buffer lone ESC (`more = true`) owned by Stop is never emitted.
        let mut stopped = Decoder::default();
        stopped.feed(b"\x1b", true, &mut |_| panic!("premature Esc")).unwrap();
        stopped.stop();
        assert_eq!(stopped.deadline(), None);
        let mut events = Vec::new();
        stopped.feed(b"\r", false, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
        assert_eq!(events, [Event::Key(KeyCode::Enter.into())]);
    }

    #[test]
    fn colour_escape_is_a_single_cancel_unless_stopped_or_terminated() {
        for stopped in [false, true] {
            let mut decoder = Decoder::default();
            decoder.feed(b"\x1b]11;rgb:0\x1b", false, &mut |_| panic!("early key")).unwrap();
            if stopped {
                decoder.stop();
            }
            let at = decoder.deadline().unwrap();
            assert_eq!(decoder.expire(at), (!stopped).then(|| InputEvent::fresh(Event::Key(KeyCode::Esc.into()))));
            assert_eq!(decoder.expire(at), None);
            assert!(decoder.at_boundary());
        }
        assert!(decode_split(b"\x1b]11;rgb:0/0/0\x1b\\", 15).is_empty());
    }

    #[test]
    fn late_colour_tail_cannot_answer_a_prompt() {
        for end in [b"11\x07".as_slice(), b"11\x1b\\"] {
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            decoder.feed(b"\x1b]11;rgb:00/00/", false, &mut |_| panic!("early key")).unwrap();
            if let Some(at) = decoder.deadline() {
                assert_eq!(decoder.expire(at), None);
            }
            for byte in end.iter().chain(b"3") {
                decoder.feed(&[*byte], false, &mut |event| { events.push(event); Ok(()) }).unwrap();
            }
            assert_eq!(events, [InputEvent::fresh(Event::Key(KeyCode::Char('3').into()))]);
        }
    }

    #[test]
    fn delayed_colour_digits_stay_in_the_reply_across_every_gap() {
        for reply in [b"\x1b]10;rgb:11/22/33\x07".as_slice(), b"\x1b]4;1;rgb:abcd/a111/21ff\x1b\\"] {
            for stopped in [false, true] {
                let mut decoder = Decoder::default();
                let mut events = Vec::new();
                for (index, byte) in reply.iter().chain(b"3").enumerate() {
                    decoder.feed(&[*byte], index == 0, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
                    if index == 0 {
                        if !stopped {
                            continue;
                        }
                        decoder.stop();
                    }
                    if let Some(at) = decoder.deadline() {
                        assert_eq!(decoder.expire(at), None);
                    }
                    if index < reply.len() {
                        assert!(!events.iter().any(|event| matches!(event, Event::Key(key) if matches!(key.code, KeyCode::Char('0'..='9') | KeyCode::Enter))), "byte {index}, {events:?}");
                    }
                }
                assert_eq!(events.last(), Some(&Event::Key(KeyCode::Char('3').into())));
            }
        }
    }

    #[test]
    fn stopped_escape_does_not_modify_the_next_independent_key() {
        for key in ["\r", "1", "한", "\u{3}"] {
            let mut decoder = Decoder::default();
            decoder.feed(b"\x1b", true, &mut |_| panic!("early key")).unwrap();
            decoder.stop();
            let mut events = Vec::new();
            decoder.feed(key.as_bytes(), false, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
            assert_eq!(events, decode_split(key.as_bytes(), 0), "{key:?}");
        }
    }

    #[test]
    fn stopped_paste_start_survives_expiry_without_exposing_enter() {
        for split in 1..PASTE_START.len() {
            let mut decoder = Decoder::default();
            decoder.feed(&PASTE_START[..split], split == 1, &mut |_| panic!("early key")).unwrap();
            decoder.stop();
            if let Some(at) = decoder.deadline() {
                assert_eq!(decoder.expire(at), None);
            }
            let mut events = Vec::new();
            for byte in PASTE_START[split..].iter().chain(b"1\r\x1b[201~3") {
                decoder.feed(&[*byte], false, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
            }
            assert_eq!(events, [Event::Paste("1\r".into()), Event::Key(KeyCode::Char('3').into())], "{split}");
        }
    }

    #[test]
    fn stopped_csi_releases_new_digits_only_after_disambiguation() {
        for (tail, expected) in [
            (";2R3", vec![InputEvent::fresh(Event::Key(KeyCode::Char('3').into()))]),
            (";1:3u2", vec![InputEvent::fresh(Event::Key(KeyCode::Char('2').into()))]),
            ("한;1R2", vec![InputEvent::fresh(Event::Key(KeyCode::Char('2').into()))]),
        ] {
            let mut decoder = Decoder::default();
            decoder.feed(b"\x1b[4", false, &mut |_| panic!("early key")).unwrap();
            decoder.stop();
            if let Some(at) = decoder.deadline() {
                assert_eq!(decoder.expire(at), None);
            }
            decoder.feed(b"1", false, &mut |_| panic!("ambiguous digit")).unwrap();
            let mut events = Vec::new();
            for byte in tail.bytes() {
                if let Some(at) = decoder.deadline() {
                    assert_eq!(decoder.expire(at), None);
                }
                decoder.feed(&[byte], false, &mut |event| { events.push(event); Ok(()) }).unwrap();
            }
            assert_eq!(events, expected, "{tail:?}");
        }
    }

    #[test]
    fn stopped_coordinate_cannot_submit_with_enter() {
        for head in [b"\x1b[".as_slice(), b"\x1b[4", b"\x1b[4;"] {
            for tail in [b"1\r\r;1R".as_slice(), b"2\r\r;1R", b"1;1R"] {
                let mut decoder = Decoder::default();
                decoder.feed(head, false, &mut |_| panic!("early key")).unwrap();
                decoder.stop();
                for &byte in tail {
                    decoder.feed(&[byte], false, &mut |_| panic!("answer from cursor reply")).unwrap();
                }
                let mut keys = Vec::new();
                decoder.feed(b"2", false, &mut |event| { keys.push(event.event); Ok(()) }).unwrap();
                assert_eq!(keys, [Event::Key(KeyCode::Char('2').into())], "{head:?} {tail:?}");
            }
        }
    }

    // Matches 1.1.211: digits and Enter inside an unfinished CSI are discarded
    // with no events while the sequence remains open.
    #[test]
    fn truncated_csi_enter_is_ambiguous_and_cannot_accept_a_default() {
        for tail in [b"2\r".as_slice(), b"3\r", b"\r", b"2\r\r;1R", b"3\r\r;1R"] {
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            decoder.feed(b"\x1b[1", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
            for &byte in tail {
                decoder.feed(&[byte], false, &mut |e| { events.push(e); Ok(()) }).unwrap();
            }
            assert!(events.is_empty(), "{tail:?} -> {events:?}");
        }
    }

    #[test]
    fn overlong_truncated_csi_drains_until_final_byte_without_ending_the_session() {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        decoder.feed(b"\x1b[1", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        let filler = "한".repeat(100);
        decoder.feed(filler.as_bytes(), false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert!(!decoder.at_boundary());
        decoder.feed(b"R2", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert!(decoder.at_boundary());
        assert_eq!(events, [InputEvent::fresh(Event::Key(KeyCode::Char('2').into()))]);
    }

    #[test]
    fn csi_ctrl_c_and_esc_cancel_without_leaking_remainder() {
        // Ctrl-C emits immediately while keeping the unfinished CSI intact.
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        decoder.feed(b"\x1b[1\x03;1R2", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [
            InputEvent::fresh(Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))),
            InputEvent::fresh(Event::Key(KeyCode::Char('2').into())),
        ]);

        // Timed-out Esc inside CSI emits Esc without leaking late `;1R`.
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        decoder.feed(b"\x1b[1\x1b", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        events.extend(decoder.expire(decoder.deadline().unwrap()));
        decoder.feed(b";1R2", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [
            InputEvent::fresh(Event::Key(KeyCode::Esc.into())),
            InputEvent::fresh(Event::Key(KeyCode::Char('2').into())),
        ]);
    }

    #[test]
    fn unpaired_control_header_preserves_following_escape_keys_and_paste() {
        let keys: &[(&str, &[u8], Event)] = &[
            ("shift-up", b"\x1b[1;2A", Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))),
            ("home", b"\x1b[1~", Event::Key(KeyCode::Home.into())),
            ("f5", b"\x1b[15~", Event::Key(KeyCode::F(5).into())),
            ("insert", b"\x1b[2~", Event::Key(KeyCode::Insert.into())),
            ("up", b"\x1b[A", Event::Key(KeyCode::Up.into())),
            ("paste", b"\x1b[200~a\r\x1b[201~", Event::Paste("a\r".into())),
        ];
        for entry in ["alt_bracket", "stopped_esc_more_bracket", "csi_ctrl_c", "csi_alt_bracket", "csi_alt_o", "overlong_csi"] {
            for (kname, seq, expected) in keys {
                let mut dec = Decoder::default();
                let mut sink = |_: InputEvent| Ok(());
                match entry {
                    "alt_bracket" => {
                        dec.feed(b"\x1b[", false, &mut sink).unwrap();
                    }
                    "stopped_esc_more_bracket" => {
                        dec.feed(b"\x1b", true, &mut sink).unwrap();
                        dec.stop();
                        dec.feed(b"[", false, &mut sink).unwrap();
                    }
                    "csi_ctrl_c" => {
                        dec.feed(b"\x1b[\x03", false, &mut sink).unwrap();
                    }
                    "csi_alt_bracket" => {
                        dec.feed(b"\x1b[1\x1b[", false, &mut sink).unwrap();
                    }
                    "csi_alt_o" => {
                        dec.feed(b"\x1b[1\x1bO", false, &mut sink).unwrap();
                    }
                    "overlong_csi" => {
                        dec.feed(b"\x1b[1", false, &mut sink).unwrap();
                        dec.feed("한".repeat(100).as_bytes(), false, &mut sink).unwrap();
                    }
                    _ => unreachable!(),
                }
                let mut events = Vec::new();
                dec.feed(seq, false, &mut |e| { events.push(e); Ok(()) }).unwrap();
                assert_eq!(
                    events,
                    [InputEvent::fresh(expected.clone())],
                    "{entry} + {kname}",
                );
            }
        }
    }

    #[test]
    fn private_csi_decrqm_and_ambiguous_key_preservation() {
        // DECRQM terminates on `y` instead of hanging, marking only the next key ambiguous.
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b[?2026;2$y\r2", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [
            InputEvent::ambiguous(Event::Key(KeyCode::Enter.into())),
            InputEvent::fresh(Event::Key(KeyCode::Char('2').into())),
        ]);

        // Unfinished `?` / `<` CSIs ignore unrelated letters and discard DA/mouse remainders.
        for seq in [b"\x1b[?6n2;22c".as_slice(), b"\x1b[<0;1n\r"] {
            let mut dec = Decoder::default();
            let mut events = Vec::new();
            dec.feed(seq, false, &mut |e| { events.push(e); Ok(()) }).unwrap();
            assert!(events.is_empty(), "{seq:?} -> {events:?}");
        }

        // Ambiguous flag from an aborted colour prefix survives a non-key Paste event.
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b]11;2\x1b[200~hi\x1b[201~\r", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [
            InputEvent::fresh(Event::Paste("hi".into())),
            InputEvent::ambiguous(Event::Key(KeyCode::Enter.into())),
        ]);

        // Overlong truncated colour reply discards without terminating the session.
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        let long = format!("\x1b]11;rgb:{}000", "0000/".repeat(49));
        dec.feed(long.as_bytes(), false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed(b"\r", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [InputEvent::ambiguous(Event::Key(KeyCode::Enter.into()))]);
    }

    #[test]
    fn truncated_colour_prefix_enter_is_never_fresh_before_or_after_expiry() {
        let enter = InputEvent::ambiguous(Event::Key(KeyCode::Enter.into()));
        let fresh_two = InputEvent::fresh(Event::Key(KeyCode::Char('2').into()));
        let amb_two = InputEvent::ambiguous(Event::Key(KeyCode::Char('2').into()));
        let fresh_enter = InputEvent::fresh(Event::Key(KeyCode::Enter.into()));
        for (prefix, swallows_two) in [
            (b"\x1b]".as_slice(), false),
            (b"\x1b]1", false),
            (b"\x1b]11", false),
            (b"\x1b]11;", true),
            (b"\x1b]11;rgb", true),
            (b"\x1b]4;", true),
            (b"\x1b]4;1;", true),
        ] {
            for expire in [false, true] {
                for tail in [b"2\r".as_slice(), b"\r"] {
                    let mut decoder = Decoder::default();
                    let mut events = Vec::new();
                    decoder.feed(prefix, false, &mut |e| { events.push(e); Ok(()) }).unwrap();
                    if expire {
                        if let Some(at) = decoder.deadline() {
                            assert_eq!(decoder.expire(at), None, "{prefix:?}");
                        }
                    }
                    for &byte in tail {
                        decoder.feed(&[byte], false, &mut |e| { events.push(e); Ok(()) }).unwrap();
                    }
                    let expected = if tail == b"2\r" && !swallows_two {
                        let first = if prefix.len() > 2 { amb_two.clone() } else { fresh_two.clone() };
                        vec![first, fresh_enter.clone()]
                    } else {
                        vec![enter.clone()]
                    };
                    assert_eq!(events, expected, "{prefix:?} {expire} {tail:?}");
                }
            }
        }
    }

    fn ascii_first_byte_inputs(extra: &[&[u8]]) -> Vec<Vec<u8>> {
        let tails: &[&[u8]] = &[
            b"",
            b"\x1b[1;2A",
            b"\x1b[1~",
            b"\x1b[15~",
            b"\x1b[21~",
            b"\x1b[2~",
            b"\x1b[200~a\r\x1b[201~",
            b"\r",
        ];
        let mut inputs: Vec<Vec<u8>> = extra.iter().map(|s| s.to_vec()).collect();
        for first in 0u8..=0x7f {
            for &tail in tails {
                let mut v = Vec::with_capacity(1 + tail.len());
                v.push(first);
                v.extend_from_slice(tail);
                if !inputs.contains(&v) {
                    inputs.push(v);
                }
            }
        }
        inputs
    }

    #[test]
    fn emitted_escape_timeout_returns_decoder_to_ground_state() {
        let inputs = ascii_first_byte_inputs(&[
            b"[WIP] hello\r",
            b"[2026-12-14]\r",
            b"[1 2 3\r",
            b"[M\x1b[1;2A",
            b"[MERGE] ok\r",
            b"[?] what is this\r",
            b"[<draft>] send\r",
            b"OK",
            b"O2\r",
            "한\r".as_bytes(),
        ]);
        for input in &inputs {
            let mut after_esc = Decoder::default();
            let mut got = Vec::new();
            after_esc.feed(b"\x1b", false, &mut |e| { got.push(e); Ok(()) }).unwrap();
            assert_eq!(after_esc.deadline(), None);
            after_esc.feed(input, false, &mut |e| { got.push(e); Ok(()) }).unwrap();

            let mut fresh = Decoder::default();
            let mut expected = vec![InputEvent::fresh(Event::Key(KeyCode::Esc.into()))];
            fresh.feed(input, false, &mut |e| { expected.push(e); Ok(()) }).unwrap();

            assert_eq!(got, expected, "ground-state mismatch for {input:?}");
            assert_eq!(after_esc.at_boundary(), fresh.at_boundary(), "boundary mismatch for {input:?}");
        }
    }

    #[test]
    fn incomplete_x10_mouse_header_restarts_on_escape_without_leaking_digits() {
        let keys: &[(&str, &[u8], Event)] = &[
            ("shift-up", b"\x1b[1;2A", Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))),
            ("home", b"\x1b[1~", Event::Key(KeyCode::Home.into())),
            ("f10", b"\x1b[21~", Event::Key(KeyCode::F(10).into())),
            ("paste", b"\x1b[200~a\r\x1b[201~", Event::Paste("a\r".into())),
        ];
        for entry in ["alt_bracket", "stopped_esc_more_bracket", "csi_ctrl_c", "csi_alt_bracket", "overlong_csi"] {
            for mouse_tail in [b"M".as_slice(), b"Ma", b"Mab"] {
                for (kname, seq, expected) in keys {
                    let mut dec = Decoder::default();
                    let mut sink = |_: InputEvent| Ok(());
                    match entry {
                        "alt_bracket" => {
                            dec.feed(b"\x1b[", false, &mut sink).unwrap();
                        }
                        "stopped_esc_more_bracket" => {
                            dec.feed(b"\x1b", true, &mut sink).unwrap();
                            dec.stop();
                            dec.feed(b"[", false, &mut sink).unwrap();
                        }
                        "csi_ctrl_c" => {
                            dec.feed(b"\x1b[\x03", false, &mut sink).unwrap();
                        }
                        "csi_alt_bracket" => {
                            dec.feed(b"\x1b[1\x1b[", false, &mut sink).unwrap();
                        }
                        "overlong_csi" => {
                            dec.feed(b"\x1b[1", false, &mut sink).unwrap();
                            dec.feed("한".repeat(100).as_bytes(), false, &mut sink).unwrap();
                            dec.feed(b"\x1b[", false, &mut sink).unwrap();
                        }
                        _ => unreachable!(),
                    }
                    dec.feed(mouse_tail, false, &mut sink).unwrap();
                    let mut events = Vec::new();
                    dec.feed(seq, false, &mut |e| { events.push(e); Ok(()) }).unwrap();
                    assert_eq!(
                        events,
                        [InputEvent::fresh(expected.clone())],
                        "{entry} + {mouse_tail:?} + {kname}",
                    );
                }
            }
        }
        // Non-ESC control bytes (< 0x20) inside `ESC [ M` remain consumed like crossterm.
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b[M\rxy", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert!(events.is_empty(), "ESC[M + CR must stay discarded: {events:?}");
    }

    #[test]
    fn stopped_overlong_csi_discard_still_emits_user_escape() {
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        // `protected == Some(1)` before entering `discard_csi` must not hide a later user Esc.
        dec.feed(b"\x1b", true, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.stop();
        dec.feed(b"[1", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed("한".repeat(100).as_bytes(), false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed(b"\x1b", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        events.extend(dec.expire(dec.deadline().unwrap()));
        assert_eq!(events, [InputEvent::fresh(Event::Key(KeyCode::Esc.into()))]);
        assert!(!dec.at_boundary(), "discard_csi stays active until final byte");
        dec.feed(b";1R2", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert!(dec.at_boundary());
        assert_eq!(events, [
            InputEvent::fresh(Event::Key(KeyCode::Esc.into())),
            InputEvent::fresh(Event::Key(KeyCode::Char('2').into())),
        ]);
    }

    #[test]
    fn feed_publishes_expired_escape_instead_of_dropping_it() {
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b[1\x1b", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        // Simulate a deadline already in the past while `protected` is set.
        dec.protected = Some(2);
        dec.deadline = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("subtract 1s from Instant::now"),
        );
        dec.feed(b";1R", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert!(dec.at_boundary());
        assert_eq!(events, [InputEvent::fresh(Event::Key(KeyCode::Esc.into()))]);
    }

    #[test]
    fn emitted_escape_clears_interrupted_colour_state() {
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b]11;rgb:12\x1b[", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed(b"\x1b", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        if let Some(at) = dec.deadline() {
            events.extend(dec.expire(at));
        }
        dec.feed(b"x", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed(b"2", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [
            InputEvent::fresh(Event::Key(KeyCode::Esc.into())),
            InputEvent::fresh(Event::Key(KeyCode::Char('x').into())),
            InputEvent::fresh(Event::Key(KeyCode::Char('2').into())),
        ]);
    }

    #[test]
    fn discard_csi_escape_timeout_keeps_discard_active_for_late_remainder() {
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b[4", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed("한".repeat(100).as_bytes(), false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed(b"\x1b", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        events.extend(dec.expire(dec.deadline().unwrap()));
        assert!(!dec.at_boundary(), "discard_csi must stay active after lone Esc timeout");
        dec.feed(b";1R2", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert!(dec.at_boundary());
        assert_eq!(events, [
            InputEvent::fresh(Event::Key(KeyCode::Esc.into())),
            InputEvent::fresh(Event::Key(KeyCode::Char('2').into())),
        ]);
    }

    #[test]
    fn short_kitty_flags_waits_for_five_bytes_and_cancel_clears_ambiguous_mark() {
        // Matches crossterm parse_csi_keyboard_enhancement_flags: < 5 bytes waits.
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b[?", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed(b"u", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        dec.feed(b"1u", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert!(events.is_empty(), "ESC[?u must not end before 5 bytes: {events:?}");

        // Esc / Ctrl-C consumes a pending ambiguous mark so the next prompt's key is fresh.
        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b[?2026;2$y\x1b", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(dec.deadline(), None);
        dec.feed(b"1", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [
            InputEvent::fresh(Event::Key(KeyCode::Esc.into())),
            InputEvent::fresh(Event::Key(KeyCode::Char('1').into())),
        ]);

        let mut dec = Decoder::default();
        let mut events = Vec::new();
        dec.feed(b"\x1b[?2026;2$y\x1b[1\x03;1R1", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
        assert_eq!(events, [
            InputEvent::fresh(Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))),
            InputEvent::fresh(Event::Key(KeyCode::Char('1').into())),
        ]);
    }

    #[test]
    fn expired_escape_does_not_swallow_following_o_keys() {
        for (tail, expected) in [
            (b"OK".as_slice(), vec![
                InputEvent::fresh(Event::Key(KeyCode::Esc.into())),
                InputEvent::fresh(Event::Key(KeyCode::Char('O').into())),
                InputEvent::fresh(Event::Key(KeyCode::Char('K').into())),
            ]),
            (b"O2\r", vec![
                InputEvent::fresh(Event::Key(KeyCode::Esc.into())),
                InputEvent::fresh(Event::Key(KeyCode::Char('O').into())),
                InputEvent::fresh(Event::Key(KeyCode::Char('2').into())),
                InputEvent::fresh(Event::Key(KeyCode::Enter.into())),
            ]),
        ] {
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            decoder.feed(b"\x1b", false, &mut |e| { events.push(e); Ok(()) }).unwrap();
            assert_eq!(decoder.deadline(), None);
            decoder.feed(tail, false, &mut |e| { events.push(e); Ok(()) }).unwrap();
            assert_eq!(events, expected, "{tail:?}");
        }
    }

    fn named_fresh_key_exception(prefix: &[u8], state: &str, tail: &[u8], first_events: &[InputEvent]) -> Option<&'static str> {
        if prefix == b"\x1bO" || prefix == b"\x1b[[" {
            // Matches 1.1.211: fixed-length SS3 / ESC [[ consumes one unknown byte before CR.
            return Some("fixed_len_prefix_matches_1_1_211");
        }
        let starts_digit = tail.first().copied().is_some_and(|b| matches!(b, b'1'..=b'3'));
        let cannot_continue_osc = (matches!(prefix, b"\x1b]" | b"\x1b]1") && matches!(tail.first(), Some(b'2' | b'3')))
            || (matches!(prefix, b"\x1b]10" | b"\x1b]11" | b"\x1b]4") && starts_digit);
        if cannot_continue_osc {
            // Byte cannot continue any OSC 10;/11;/4;...; reply zo queries, so it must be a fresh user key.
            return Some("cannot_continue_any_queried_colour_reply");
        }
        let full_rgb = prefix.starts_with(b"\x1b]")
            && prefix.contains(&b':')
            && prefix.rsplit(|&b| matches!(b, b':' | b'/')).next().is_some_and(|c| c.len() == 4);
        if full_rgb && starts_digit && (state != "raw" || (tail.len() == 2 && first_events.iter().all(|e| e.ambiguous) && !first_events.is_empty())) {
            // 5th hex digit after a full 4-digit RGB channel cannot belong to the channel (raw emits ambiguous digit first, clearing prompt defaults).
            return Some("fifth_hex_digit_after_full_colour_component");
        }
        None
    }

    #[test]
    fn truncated_control_sequences_never_emit_unexpected_fresh_approval_keys() {
        let mut prefixes: Vec<Vec<u8>> = Vec::new();
        for seq in [
            b"\x1b[12;34R".as_slice(),
            b"\x1b]10;rgb:1234/5678/9abc\x07",
            b"\x1b]11;rgb:1234/5678/9abc\x07",
            b"\x1b]4;1;rgb:1234/5678/9abc\x07",
            b"\x1bO",
            b"\x1b[[",
            b"\x1b[200~",
        ] {
            let end = if seq == b"\x1bO" || seq == b"\x1b[[" { seq.len() } else { seq.len() - 1 };
            for len in 1..=end {
                if !prefixes.iter().any(|p| p.as_slice() == &seq[..len]) {
                    prefixes.push(seq[..len].to_vec());
                }
            }
        }
        for prefix in &prefixes {
            for state in ["raw", "stop", "expire", "stopped_esc_expired"] {
                if state == "stopped_esc_expired" && prefix.len() < 2 {
                    continue;
                }
                for tail in [b"1".as_slice(), b"2", b"3", b"\r", b"1\r", b"2\r", b"3\r"] {
                    let mut dec = Decoder::default();
                    if state == "stopped_esc_expired" {
                        dec.feed(b"\x1b", true, &mut |_| Ok(())).unwrap();
                        dec.stop();
                        if let Some(at) = dec.deadline() {
                            let _ = dec.expire(at);
                        }
                        dec.feed(&prefix[1..], false, &mut |_| Ok(())).unwrap();
                    } else {
                        dec.feed(prefix, false, &mut |_| Ok(())).unwrap();
                        if state == "stop" {
                            dec.stop();
                        } else if state == "expire" {
                            if let Some(at) = dec.deadline() {
                                let _ = dec.expire(at);
                            }
                        }
                    }
                    let mut steps = Vec::new();
                    for &byte in tail {
                        let mut evs = Vec::new();
                        dec.feed(&[byte], false, &mut |e| { evs.push(e); Ok(()) }).unwrap();
                        steps.push(evs);
                    }
                    let is_fresh_enter = |evs: &[InputEvent]| evs.iter().any(|e| !e.ambiguous && matches!(e.event, Event::Key(k) if k.code == KeyCode::Enter));
                    let is_fresh_key = |evs: &[InputEvent]| evs.iter().any(|e| !e.ambiguous && matches!(e.event, Event::Key(k) if k.code == KeyCode::Enter || matches!(k.code, KeyCode::Char('0'..='9'))));
                    let exc = named_fresh_key_exception(prefix, state, tail, &steps[0]);
                    if tail.len() == 2 && steps[0].is_empty() && is_fresh_enter(&steps[1]) {
                        assert_eq!(exc, Some("fixed_len_prefix_matches_1_1_211"), "cond1: {prefix:?} {state} {tail:?} -> {steps:?}");
                    }
                    if prefix.len() > 1 && steps.iter().any(|evs| is_fresh_key(evs)) {
                        assert!(exc.is_some(), "cond2: {prefix:?} {state} {tail:?} -> {steps:?}");
                    }
                }
            }
        }
    }

    fn ref_crossterm_approval_keys(chunks: &[&[u8]]) -> Vec<KeyCode> {
        let mut parser = crossterm_ref::Parser::default();
        let mut keys = Vec::new();
        for chunk in chunks {
            parser.advance(chunk, false);
            for ev in parser.drain_events() {
                if let Event::Key(k) = ev {
                    if k.modifiers == KeyModifiers::NONE
                        && k.kind == KeyEventKind::Press
                        && (k.code == KeyCode::Enter || matches!(k.code, KeyCode::Char('0'..='9')))
                    {
                        keys.push(k.code);
                    }
                }
            }
        }
        keys
    }

    fn is_subsequence(needle: &[KeyCode], hay: &[KeyCode]) -> bool {
        let mut i = 0;
        for h in hay {
            if i < needle.len() && needle[i] == *h {
                i += 1;
            }
        }
        i == needle.len()
    }

    fn named_crossterm_parity_exception(
        prefix: &[u8],
        user: &[u8],
        second_cr: bool,
    ) -> Option<&'static str> {
        // 1. DECRQM `$y`: crossterm hangs forever on `ESC [ ? ... $y` without closing;
        //    our decoder closes on `$y` and marks the first key ambiguous (clearing defaults).
        if prefix.starts_with(b"\x1b[?") && user == b"$y\r" {
            return Some("decrqm_dollar_y_terminates_and_marks_first_key_ambiguous");
        }
        // 2. Unpaired `ESC [ M` (3..=5 bytes) + `Esc`/`Alt+x`/`Alt+CR` + separate fresh CR:
        //    crossterm eats raw bytes (including the separate CR) as invalid mouse; our decoder
        //    restarts on ESC (preventing Shift+Up/Home/F10/Paste digit leaks) and keeps the later CR.
        if prefix.starts_with(b"\x1b[M")
            && prefix.len() < 6
            && second_cr
            && matches!(user, b"\x1b" | b"\x1bx" | b"\x1b\r")
        {
            return Some("unpaired_x10_mouse_escape_restart_preserves_later_enter");
        }
        None
    }

    fn cand_approval_keys(chunks: &[&[u8]], state: &str) -> Vec<KeyCode> {
        let mut dec = Decoder::default();
        let mut cand_keys = Vec::new();
        let mut push = |e: InputEvent| {
            if !e.ambiguous {
                if let Event::Key(k) = e.event {
                    if k.modifiers == KeyModifiers::NONE
                        && k.kind == KeyEventKind::Press
                        && (k.code == KeyCode::Enter || matches!(k.code, KeyCode::Char('0'..='9')))
                    {
                        cand_keys.push(k.code);
                    }
                }
            }
            Ok(())
        };
        for (idx, chunk) in chunks.iter().enumerate() {
            dec.feed(chunk, idx == 0 && state == "stopped_esc_expired", &mut push).unwrap();
            if idx == 0 {
                match state {
                    "esc_expired" => {
                        if let Some(at) = dec.deadline() {
                            let _ = dec.expire(at);
                        }
                    }
                    "stopped_esc_expired" => {
                        dec.stop();
                        if let Some(at) = dec.deadline() {
                            let _ = dec.expire(at);
                        }
                    }
                    "stop" => dec.stop(),
                    _ => {}
                }
            }
        }
        cand_keys
    }

    #[test]
    fn csi_and_ss3_never_emit_fresh_approval_keys_that_crossterm_drops() {
        let mut splits: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for seq in [
            b"\x1b[12;34R".as_slice(),
            b"\x1b[49;1:3u",
            b"\x1b[200~",
            b"\x1b[?1u",
            b"\x1b[;2A",
            b"\x1b[<0;1;1M",
            b"\x1bO",
            b"\x1b[[",
            b"\x1b[M !!",
        ] {
            let max = if seq == b"\x1bO" || seq == b"\x1b[[" { seq.len() } else { seq.len() - 1 };
            for i in 1..=max {
                let pair = (seq[..i].to_vec(), seq[i..].to_vec());
                if !splits.contains(&pair) {
                    splits.push(pair);
                }
            }
        }
        let inputs = ascii_first_byte_inputs(&[
            b"1", b"2", b"3", b"\r", b"1\r", b"2\r", b"3\r",
            "한".as_bytes(), "1한".as_bytes(),
            b"2n", b"2n\r", b"y\r", b"$y\r",
            b"\x1b[\x1b[1;2A", b"\x03\x1b[1;2A", b"\x1bx",
        ]);
        let mut checked = 0usize;
        let mut named_exceptions = 0usize;
        for (prefix, rem) in &splits {
            for state in ["raw", "stop", "esc_expired", "stopped_esc_expired", "esc_before_timeout"] {
                let split_esc = matches!(state, "esc_expired" | "stopped_esc_expired" | "esc_before_timeout");
                if split_esc && prefix.len() < 2 {
                    continue;
                }
                for user in &inputs {
                    for use_rem in [false, true] {
                        if use_rem && rem.is_empty() {
                            continue;
                        }
                        for second_cr in [false, true] {
                            checked += 1;
                            let mut chunks: Vec<&[u8]> = if split_esc {
                                vec![b"\x1b", &prefix[1..], user.as_slice()]
                            } else {
                                vec![prefix.as_slice(), user.as_slice()]
                            };
                            if use_rem {
                                chunks.push(rem.as_slice());
                            }
                            if second_cr {
                                chunks.push(b"\r");
                            }
                            let ref_keys = ref_crossterm_approval_keys(&chunks);
                            let cand_keys = cand_approval_keys(&chunks, state);
                            if !is_subsequence(&cand_keys, &ref_keys) {
                                let exc = named_crossterm_parity_exception(prefix, user, second_cr);
                                assert!(
                                    exc.is_some(),
                                    "{prefix:?} {state} {user:?} rem={use_rem} cr2={second_cr}: cand={cand_keys:?} ref={ref_keys:?}",
                                );
                                named_exceptions += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 816_552);
        assert_eq!(named_exceptions, 16);
    }

    #[test]
    fn shifted_alternate_glyph_retains_its_modifiers() {
        for split in 0..=10 {
            let keys = decode_split(b"\x1b[38:49;2u", split);
            assert_eq!(keys, [Event::Key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::SHIFT))]);
        }
    }

    #[test]
    fn expired_palette_fragment_releases_the_first_hex_letters() {
        let mut decoder = Decoder::default();
        decoder.feed(b"\x1b]11;rgb:11", false, &mut |_| panic!("reply became a key")).unwrap();
        assert_eq!(decoder.expire(decoder.deadline().unwrap()), None);
        assert!(decoder.at_boundary());
        let mut events = Vec::new();
        decoder.feed(b"abc", false, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
        assert_eq!(events, ['a', 'b', 'c'].map(|ch| Event::Key(KeyCode::Char(ch).into())));
    }

    #[test]
    fn paste_prefix_across_independent_reads_never_submits() {
        let bytes = "\x1b[200~한\r\x1b[201~\r".as_bytes();
        // Splits from `ESC [` onwards (`split >= 2`) keep paste intact across reads;
        // a lone `ESC` read alone (`split == 1`) immediately emits Esc like 1.1.211.
        for split in 2..bytes.len() {
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            for part in [&bytes[..split], &bytes[split..]] {
                decoder.feed(part, false, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
            }
            assert_eq!(events, [Event::Paste("한\r".into()), Event::Key(KeyCode::Enter.into())], "{split}");
        }
    }

    #[test]
    fn broken_utf8_does_not_consume_the_next_character() {
        for (text, key) in [("x", KeyCode::Char('x')), ("한", KeyCode::Char('한')), ("\r", KeyCode::Enter)] {
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            for part in [b"\xed".as_slice(), text.as_bytes()] {
                decoder.feed(part, false, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
            }
            assert_eq!(events, [Event::Key(key.into())]);
        }
    }

    #[test]
    fn cursor_report_keeps_surrounding_keys_and_partial_utf8() {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        for bytes in [b"b\x1b[7;8Rc\xed".as_slice(), b"\x95\x9c\r!"] {
            decoder.feed(bytes, false, &mut |event| {
                events.push(event.event);
                Ok(())
            }).unwrap();
        }
        assert_eq!(decoder.cursor_row, Some(6));
        let expected = [KeyCode::Char('b'), KeyCode::Char('c'), KeyCode::Char('한'), KeyCode::Enter, KeyCode::Char('!')];
        assert_eq!(events, expected.map(|key| Event::Key(key.into())));
    }

    #[test]
    fn late_palette_replies_are_not_keys_even_after_collection_ends() {
        let reply = b"\x1b]10;rgb:11/22/33\x07";
        for split in 0..=reply.len() {
            let mut decoder = Decoder { palette: Some(Vec::new()), ..Decoder::default() };
            let mut events = Vec::new();
            let mut publish = |event: InputEvent| { events.push(event.event); Ok(()) };
            decoder.feed(&reply[..split], split == 1, &mut publish).unwrap();
            let collected = decoder.palette.take().unwrap();
            assert_eq!(collected, if split == reply.len() { &reply[..] } else { &[] });
            decoder.feed(&reply[split..], false, &mut publish).unwrap();
            decoder.feed(b"\x1b]4;3;rgb:ab/cd/ef\x1b\\c\r", false, &mut publish).unwrap();
            assert_eq!(events, [KeyCode::Char('c'), KeyCode::Enter].map(|key| Event::Key(key.into())), "split {split}");
        }
    }

    #[test]
    fn truncated_palette_replies_yield_to_user_input() {
        for key in ["\r", "한", "\u{3}", "\x1b[D", "\x1b[200~한\r\x1b[201~"] {
            let mut decoder = Decoder { palette: Some(Vec::new()), ..Decoder::default() };
            let mut events = Vec::new();
            let mut publish = |event: InputEvent| { events.push(event); Ok(()) };
            decoder.feed(b"\x1b]11;rgb:11", false, &mut publish).unwrap();
            decoder.feed(key.as_bytes(), false, &mut publish).unwrap();
            let expected = decode_split(key.as_bytes(), 0);
            assert_eq!(events.iter().map(|e| e.event.clone()).collect::<Vec<_>>(), expected, "{key:?}");
            assert_eq!(events.iter().any(|e| e.ambiguous), matches!(key, "\r" | "한"), "{key:?}");
            assert_eq!(decoder.palette, Some(Vec::new()));
            assert!(decoder.at_boundary());
        }
    }

    #[test]
    fn every_read_boundary_keeps_utf8_paste_and_key_order() {
        let bytes = "한\r\x1b[200~a\r글\x1b[201~\x1b[D\r".as_bytes();
        let expected = [Event::Key(KeyCode::Char('한').into()), Event::Key(KeyCode::Enter.into()),
            Event::Paste("a\r글".into()), Event::Key(KeyCode::Left.into()), Event::Key(KeyCode::Enter.into())];
        for split in 0..=bytes.len() {
            assert_eq!(decode_split(bytes, split), expected, "split at {split}");
        }
    }

    #[test]
    fn snapshots_publish_complete_keys_without_waiting_for_paste_or_utf8() {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        for (chunk, count) in [(b"\r\xed".as_slice(), 1), (b"\x95\x9c\x1b[200~a\r", 2), (b"\x1b[20", 2), (b"1~\r", 4)] {
            decoder.feed(chunk, false, &mut |event| { events.push(event.event); Ok(()) }).unwrap();
            assert_eq!(events.len(), count);
        }
        assert_eq!(events[1], Event::Key(KeyCode::Char('한').into()));
        assert_eq!(events[2], Event::Paste("a\r".into()));
        assert_eq!(events[3], Event::Key(KeyCode::Enter.into()));
    }

    #[test]
    fn modifiers_releases_and_keypad_are_not_plain_approval_keys() {
        let input = b"\x1b[49;3u\x1b[1;5D\x1b[13;1:3u\x1b[57414u\x1b[9;2u";
        let expected = [KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release),
            KeyEvent::new_with_kind_and_state(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Press, KeyEventState::KEYPAD),
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)];
        assert_eq!(decode_split(input, 3), expected.map(Event::Key));
    }

    #[test]
    fn modify_other_keys_reads_only_a_key_held_with_a_modifier() {
        let shift_enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        let bytes = b"\x1b[27;2;13~";
        for split in 0..=bytes.len() {
            assert_eq!(decode_split(bytes, split), std::slice::from_ref(&shift_enter), "split at {split}");
        }
        let line_feed = Event::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        assert_eq!(decode_split(b"\x1b[27;5;106~", 0), [line_feed]);
        for bytes in [
            b"\x1b[27;1;13~".as_slice(), b"\x1b[27;0;13~", b"\x1b[27;65;13~", b"\x1b[27;2;~",
            b"\x1b[27;2;13;9~",
        ] {
            assert!(decode_split(bytes, 0).is_empty(), "{bytes:?}");
        }
    }

    #[test]
    fn mouse_protocols_use_zero_based_positions_and_ignore_invalid_coordinates() {
        let data = b"\x1b[M !!\x1b[<8;3;2m\x1b[32;1;1M\x1b[<0;0;1M\x1b[M \0\0";
        let down = Event::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: 0, row: 0, modifiers: KeyModifiers::NONE });
        let up = Event::Mouse(MouseEvent { kind: MouseEventKind::Up(MouseButton::Left), column: 2, row: 1, modifiers: KeyModifiers::ALT });
        assert_eq!(decode_split(data, 4), [down.clone(), up, down]);
    }
}
