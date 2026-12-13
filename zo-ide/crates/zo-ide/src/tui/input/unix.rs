//! Incremental raw-mode input. No reads here: a snapshot may stop in the middle
//! of a character, a control sequence or a bracketed paste.

use std::io;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MediaKeyCode, ModifierKeyCode, MouseButton, MouseEvent, MouseEventKind};

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const MAX_SEQUENCE: usize = 256;
const MAX_PASTE: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
    pasting: bool,
    pub(super) cursor_row: Option<u16>,
    pub(super) palette: Option<Vec<u8>>,
}

impl Decoder {
    pub(super) fn at_boundary(&self) -> bool {
        !self.pasting && self.pending.is_empty()
    }

    // The probe deadline stops colour collection, not recognition of a reply.
    // On a truncated reply, let the caller decode the interrupting byte once.
    fn consume_palette_byte(&mut self, byte: u8) -> bool {
        let payload = &self.pending[2..];
        if byte == 7 || (payload.ends_with(b"\x1b") && byte == b'\\') {
            if let Some(replies) = &mut self.palette {
                if replies.len() + self.pending.len() < 4_096 {
                    replies.extend_from_slice(&self.pending);
                    replies.push(byte);
                }
            }
            self.pending.clear();
            return true;
        }
        if payload.ends_with(b"\x1b") {
            // The apparent terminator was the start of another escape sequence.
            self.pending.truncate(1);
            return false;
        }
        let continues = match payload {
            b"" => matches!(byte, b'1' | b'4'),
            b"1" => matches!(byte, b'0' | b'1'),
            b"10" | b"11" | b"4" => byte == b';',
            _ => matches!(byte.to_ascii_lowercase(), b'0'..=b'9' | b'a'..=b'f' | b'r' | b'g' | b':' | b'/' | b';' | b' ' | 0x1b),
        };
        if continues && self.pending.len() < MAX_SEQUENCE {
            self.pending.push(byte);
            true
        } else {
            self.pending.clear();
            false
        }
    }

    // Each consumed byte completes at most one event, including when the
    // preceding bytes were consumed under a different reservation.
    pub(super) fn feed(
        &mut self,
        bytes: &[u8],
        more: bool,
        publish: &mut impl FnMut(Event) -> io::Result<()>,
    ) -> io::Result<()> {
        for (index, &byte) in bytes.iter().enumerate() {
            if !self.pasting && self.pending.starts_with(b"\x1b]") && self.consume_palette_byte(byte) {
                continue;
            }
            self.pending.push(byte);
            if self.pasting {
                if self.pending.ends_with(PASTE_END) {
                    self.pending.truncate(self.pending.len() - PASTE_END.len());
                    let raw = std::mem::take(&mut self.pending);
                    self.pasting = false;
                    let text = String::from_utf8(raw).unwrap_or_else(|bad| {
                        String::from_utf8_lossy(bad.as_bytes()).into_owned()
                    });
                    publish(Event::Paste(text))?;
                } else if self.pending.len() >= MAX_PASTE + PASTE_END.len() {
                    return Err(io::Error::other("terminal paste exceeds input limit"));
                }
                continue;
            }
            if self.pending.len() > MAX_SEQUENCE {
                return Err(io::Error::other("unterminated terminal sequence"));
            }
            let input_follows = more || index + 1 < bytes.len();
            let event = match self.pending.as_slice() {
                b"\x1b" if input_follows => continue,
                b"\x1b" | b"\x1b\x1b" => Some(Event::Key(KeyCode::Esc.into())),
                b"\x1b]" | b"\x1bO" | b"\x1b[" | b"\x1b[[" => continue,
                [0x1b, b'O', last] => navigation(*last).map(|code| Event::Key(code.into())),
                [0x1b, b'[', b'[', key @ b'A'..=b'E'] => {
                    Some(Event::Key(KeyCode::F(key - b'A' + 1).into()))
                }
                [0x1b, b'[', b'M', ..] if self.pending.len() < 6 => continue,
                [0x1b, b'[', b'M', button, x, y] => mouse(*button, *x, *y),
                [0x1b, b'[', ..] => {
                    if !(0x40..=0x7e).contains(&byte) {
                        continue;
                    }
                    if self.pending == PASTE_START {
                        self.pasting = true;
                        None
                    } else {
                        csi(&self.pending[2..self.pending.len() - 1], byte, &mut self.cursor_row)
                    }
                }
                raw => {
                    let (data, alt) = raw.strip_prefix(b"\x1b").map_or((raw, false), |v| (v, true));
                    let text = match std::str::from_utf8(data) {
                        Ok(text) => text,
                        Err(err) if err.error_len().is_none() => continue,
                        Err(_) => {
                            self.pending.clear();
                            continue;
                        }
                    };
                    text.chars().next().map(|ch| Event::Key(raw_key(ch, alt)))
                }
            };
            self.pending.clear();
            if let Some(event) = event {
                publish(event)?;
            }
        }
        Ok(())
    }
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
            modifiers.remove(KeyModifiers::SHIFT);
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
mod tests {
    use super::*;

    fn decode_split(bytes: &[u8], split: usize) -> Vec<Event> {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        let mut publish = |e| { events.push(e); Ok(()) };
        decoder.feed(&bytes[..split], split < bytes.len(), &mut publish).unwrap();
        decoder.feed(&bytes[split..], false, &mut publish).unwrap();
        events
    }

    #[test]
    fn cursor_report_keeps_surrounding_keys_and_partial_utf8() {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        for bytes in [b"b\x1b[7;8Rc\xed".as_slice(), b"\x95\x9c\r!"] {
            decoder.feed(bytes, false, &mut |event| {
                events.push(event);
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
            let mut publish = |event| { events.push(event); Ok(()) };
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
            let mut publish = |event| { events.push(event); Ok(()) };
            decoder.feed(b"\x1b]11;rgb:11", false, &mut publish).unwrap();
            decoder.feed(key.as_bytes(), false, &mut publish).unwrap();
            assert_eq!(events, decode_split(key.as_bytes(), 0), "{key:?}");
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
            decoder.feed(chunk, false, &mut |event| { events.push(event); Ok(()) }).unwrap();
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
    fn mouse_protocols_use_zero_based_positions_and_ignore_invalid_coordinates() {
        let data = b"\x1b[M !!\x1b[<8;3;2m\x1b[32;1;1M\x1b[<0;0;1M\x1b[M \0\0";
        let down = Event::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: 0, row: 0, modifiers: KeyModifiers::NONE });
        let up = Event::Mouse(MouseEvent { kind: MouseEventKind::Up(MouseButton::Left), column: 2, row: 1, modifiers: KeyModifiers::ALT });
        assert_eq!(decode_split(data, 4), [down.clone(), up, down]);
    }
}
