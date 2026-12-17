//! The compact spelling of a pull's answer ([`PulledScreens`]) — the bytes a
//! webview's `term_pull` is answered with.
//!
//! The same answer as JSON was 113 KB for one 60×220 screen whose colour
//! changes every four columns, and the window's main thread decoded it as text
//! and parsed it as source-like data every frame. Here a row is its text once
//! as UTF-8, then its style runs as `(at, len, style)` with the style as a
//! bit-flag word and the colour bytes it names, then its zero-width riders —
//! written in one walk of the cells, with nothing built in between
//! (t-193402). The window reads it into the very objects `JSON.parse` makes
//! (`decodePulledFrames`, ui/shell-term.js), so nothing after the decode can
//! tell the two apart.
//!
//! ```text
//! answer = "ZCBT" u8:version(1) list{u32:term list{frame}} list{u32:missing}
//! frame  = u16:flags u8:mouse u32:scrolled_lines i32:view_shift
//!          u32:cursor_row u32:cursor_col u32:size_rows u32:size_cols
//!          u32:view_offset u32:scrollback_len u32:scrollback_trimmed
//!          [str:title, when flags has TITLE] list{u32:row_line}
//!          list{u32:id str:uri} list{u32:id u8:collapsed str:summary} list{row}
//! row    = u16:index u8:(1 wrap · 2 fold) [u16:wrap] [u32:fold_id u8:role]
//!          str:text list{u16:at u16:len style} list{u16:col str:riders}
//! style  = u16:flags [colour:fg] [colour:bg] [u32:link, when flags has LINK]
//! colour = u8 (indexed) · u8 u8 u8 (rgb), its kind in the style's flags
//! list   = u32:count, then the items · str = u32:byte length, then UTF-8
//! ```
//!
//! Little-endian throughout. A number its field cannot hold — a row past
//! `u16::MAX`, a history past `u32::MAX` lines — makes [`encode`] answer
//! `None`, and the host answers JSON instead: the window reads both.

use crate::grid::{
    Cell, CellStyle, Color, FoldMeta, FoldRole, GridDelta, GridRow, MouseTracking, RowFold,
    ZeroWidth,
};
use crate::screens::{PulledScreen, PulledScreens};

/// The first four bytes of every answer in this spelling. JSON opens with `{`,
/// so the first byte alone tells a reader which one it holds.
pub const MAGIC: [u8; 4] = *b"ZCBT";
/// The layout above. A reader that meets another one refuses the answer.
pub const VERSION: u8 = 1;

const FULL: u16 = 1;
const ALT_SCREEN: u16 = 1 << 1;
const CURSOR_VISIBLE: u16 = 1 << 2;
const MOUSE_SGR: u16 = 1 << 3;
const FOCUS_REPORTING: u16 = 1 << 4;
const BELL: u16 = 1 << 5;
const TITLE: u16 = 1 << 6;

const ROW_WRAP: u8 = 1;
const ROW_FOLD: u8 = 1 << 1;

const LINK: u16 = 1 << 7;
const FG_SHIFT: u16 = 8;
const BG_SHIFT: u16 = 10;

/// `answer` in the spelling above, or `None` when a number in it does not fit
/// its field.
#[must_use]
pub fn encode(answer: &PulledScreens) -> Option<Vec<u8>> {
    let PulledScreens { screens, missing } = answer;
    let mut wire = Wire::default();
    wire.out.extend_from_slice(&MAGIC);
    wire.u8(VERSION);
    wire.count(screens.len())?;
    for PulledScreen { term, frames } in screens {
        wire.u32(*term);
        wire.count(frames.len())?;
        for frame in frames {
            wire.frame(frame)?;
        }
    }
    wire.count(missing.len())?;
    for term in missing {
        wire.u32(*term);
    }
    Some(wire.out)
}

/// The answer being written, and the two lists a row's walk collects while its
/// text goes out — kept across rows, so a frame allocates them once.
#[derive(Default)]
struct Wire {
    out: Vec<u8>,
    runs: Vec<(usize, usize, CellStyle)>,
    riders: Vec<(usize, ZeroWidth)>,
}

impl Wire {
    fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    fn u16(&mut self, value: u16) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn short(&mut self, value: usize) -> Option<()> {
        self.u16(u16::try_from(value).ok()?);
        Some(())
    }

    fn long(&mut self, value: usize) -> Option<()> {
        self.u32(u32::try_from(value).ok()?);
        Some(())
    }

    fn count(&mut self, len: usize) -> Option<()> {
        self.long(len)
    }

    fn str(&mut self, text: &str) -> Option<()> {
        self.long(text.len())?;
        self.out.extend_from_slice(text.as_bytes());
        Some(())
    }

    /// A length written before the bytes it counts are: its place, to be
    /// filled by [`Self::close_len`].
    fn open_len(&mut self) -> usize {
        let at = self.out.len();
        self.u32(0);
        at
    }

    fn close_len(&mut self, at: usize) -> Option<()> {
        let len = u32::try_from(self.out.len() - at - 4).ok()?;
        self.out[at..at + 4].copy_from_slice(&len.to_le_bytes());
        Some(())
    }

    fn frame(&mut self, frame: &GridDelta) -> Option<()> {
        // Every field named, so one added to the frame cannot be left off the
        // wire without this failing to build.
        let GridDelta {
            rows,
            row_lines,
            scrolled_lines,
            view_shift,
            cursor,
            title,
            alt_screen,
            size,
            full,
            links,
            folds,
            cursor_visible,
            mouse_tracking,
            mouse_sgr,
            focus_reporting,
            bell,
            view_offset,
            scrollback_len,
            scrollback_trimmed,
        } = frame;
        let mut flags = 0;
        for (on, bit) in [
            (*full, FULL),
            (*alt_screen, ALT_SCREEN),
            (*cursor_visible, CURSOR_VISIBLE),
            (*mouse_sgr, MOUSE_SGR),
            (*focus_reporting, FOCUS_REPORTING),
            (*bell, BELL),
            (title.is_some(), TITLE),
        ] {
            if on {
                flags |= bit;
            }
        }
        self.u16(flags);
        self.u8(match mouse_tracking {
            MouseTracking::Off => 0,
            MouseTracking::Click => 1,
            MouseTracking::Drag => 2,
            MouseTracking::Motion => 3,
        });
        self.long(*scrolled_lines)?;
        self.out
            .extend_from_slice(&i32::try_from(*view_shift).ok()?.to_le_bytes());
        for value in [
            cursor.0,
            cursor.1,
            size.0,
            size.1,
            *view_offset,
            *scrollback_len,
            *scrollback_trimmed,
        ] {
            self.long(value)?;
        }
        if let Some(title) = title {
            self.str(title)?;
        }
        self.count(row_lines.len())?;
        for line in row_lines {
            self.long(*line)?;
        }
        self.count(links.len())?;
        for (id, uri) in links {
            self.u32(*id);
            self.str(uri)?;
        }
        self.count(folds.len())?;
        for FoldMeta {
            id,
            collapsed,
            summary,
        } in folds
        {
            self.u32(*id);
            self.u8(u8::from(*collapsed));
            self.str(summary)?;
        }
        self.count(rows.len())?;
        for row in rows {
            self.row(row)?;
        }
        Some(())
    }

    /// One row, in one walk of its cells: the text goes straight out, and the
    /// runs and riders are gathered beside it the way the JSON row gathers
    /// them (`WireRow`) — a cell that is not plain extends the run in front of
    /// it when it wears the same style and ends where it starts.
    fn row(&mut self, row: &GridRow) -> Option<()> {
        let GridRow {
            index,
            cells,
            wrap,
            fold,
        } = row;
        self.short(*index)?;
        let mut flags = 0;
        if wrap.is_some() {
            flags |= ROW_WRAP;
        }
        if fold.is_some() {
            flags |= ROW_FOLD;
        }
        self.u8(flags);
        if let Some(wrap) = wrap {
            self.u16(*wrap);
        }
        if let Some(RowFold { id, role }) = fold {
            self.u32(*id);
            self.u8(match role {
                FoldRole::Header => 0,
                FoldRole::Teaser => 1,
                FoldRole::Body => 2,
            });
        }
        self.runs.clear();
        self.riders.clear();
        let text = self.open_len();
        self.out.reserve(cells.len());
        let mut utf8 = [0; 4];
        for (col, Cell { ch, style, zw }) in cells.iter().enumerate() {
            if ch.is_ascii() {
                self.out.push(*ch as u8);
            } else {
                self.out
                    .extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
            }
            if !zw.is_empty() {
                self.riders.push((col, *zw));
            }
            if style.is_plain() {
                continue;
            }
            match self.runs.last_mut() {
                Some((at, len, held)) if *at + *len == col && *held == *style => *len += 1,
                _ => self.runs.push((col, 1, *style)),
            }
        }
        self.close_len(text)?;
        let runs = std::mem::take(&mut self.runs);
        self.count(runs.len())?;
        for (at, len, style) in &runs {
            self.short(*at)?;
            self.short(*len)?;
            self.style(style);
        }
        self.runs = runs;
        let riders = std::mem::take(&mut self.riders);
        self.count(riders.len())?;
        for (col, zw) in &riders {
            self.short(*col)?;
            let at = self.open_len();
            for scalar in zw.scalars() {
                self.out
                    .extend_from_slice(scalar.encode_utf8(&mut utf8).as_bytes());
            }
            self.close_len(at)?;
        }
        self.riders = riders;
        Some(())
    }

    fn style(&mut self, style: &CellStyle) {
        let CellStyle {
            fg,
            bg,
            bold,
            dim,
            italic,
            underline,
            reverse,
            strike,
            blink,
            link,
        } = style;
        let kind = |color: &Color| -> u16 {
            match color {
                Color::Default => 0,
                Color::Indexed(_) => 1,
                Color::Rgb(..) => 2,
            }
        };
        // Bits 0–6 the flags in this order, 7 the link, 8–9 and 10–11 the
        // colours' kinds.
        let mut flags = (kind(fg) << FG_SHIFT) | (kind(bg) << BG_SHIFT);
        for (bit, on) in [*bold, *dim, *italic, *underline, *reverse, *strike, *blink]
            .into_iter()
            .enumerate()
        {
            if on {
                flags |= 1 << bit;
            }
        }
        if link.is_some() {
            flags |= LINK;
        }
        self.u16(flags);
        for color in [fg, bg] {
            match color {
                Color::Default => {}
                Color::Indexed(index) => self.u8(*index),
                Color::Rgb(r, g, b) => self.out.extend_from_slice(&[*r, *g, *b]),
            }
        }
        if let Some(link) = link {
            self.u32(link.get());
        }
    }
}
