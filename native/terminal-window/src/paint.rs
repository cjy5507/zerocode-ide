//! How a row of cells is painted: stage 0's painter (`phase0-gpui/grid.rs` in
//! `refs/evidence/t-115196-phase0`), split so one row paints alone.
//!
//! Its shape is sheprd's terminal painter (`sheprd-gpui/src/terminal_painter.rs`
//! and `glyphs.rs`, Apache-2.0, read at fae8e9fed754; nothing copied): a glyph
//! is shaped once per text and face and kept, colour is applied when it is
//! painted, and each glyph is placed by the grid rather than by a shaped
//! line's advance — so a wide glyph lands on its two columns and nothing after
//! it drifts. Grounds are painted as runs of one colour.
//!
//! What a paint did is kept a row at a time (`Record`), because a row that did
//! not change is not painted again: its last record still says what is on it.

use gpui::{
    Bounds, Font, FontFeatures, FontStyle, FontWeight, Hsla, Pixels, Point, Rgba, ShapedLine,
    SharedString, StrikethroughStyle, TextRun, UnderlineStyle, Window, fill, point, px, size,
};
use std::collections::HashMap;
use zerocode_pty::{Cell, CellStyle};

use crate::model::Screen;
use crate::theme::{Theme, hex, hsla};

/// Kept shapes; past this, a glyph is shaped for the one paint that needs it.
const CACHE_LIMIT: usize = 8192;
/// Bold and italic change a glyph's shape; colour does not.
const FACES: usize = 4;

fn face(style: &CellStyle) -> usize {
    usize::from(style.bold) | (usize::from(style.italic) << 1)
}

/// One glyph as painted: what a capture writes beside its picture.
#[derive(Debug, Clone)]
pub struct PaintedGlyph {
    pub row: usize,
    pub col: usize,
    pub cells: usize,
    pub text: String,
    pub fg: Rgba,
    pub lifted: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub emoji: bool,
    pub glyphs: usize,
    pub advance: f32,
}

/// A run of one ground colour on one row.
#[derive(Debug, Clone)]
pub struct PaintedGround {
    pub row: usize,
    pub col: usize,
    pub cells: usize,
    pub color: Rgba,
}

/// What the last paint of one row put on it.
#[derive(Debug, Clone, Default)]
pub struct RowRecord {
    pub glyphs: Vec<PaintedGlyph>,
    pub grounds: Vec<PaintedGround>,
    pub errors: usize,
}

/// What is on the screen, a row at a time, and where the caret was painted.
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub rows: Vec<RowRecord>,
    pub cursor: Option<(usize, usize, usize)>,
}

/// What the paints of one frame did, for the timing pass.
#[derive(Debug, Clone, Copy, Default)]
pub struct PaintCount {
    pub rows: usize,
    pub glyphs: usize,
    pub shaped: usize,
    pub grounds: usize,
    pub errors: usize,
}

pub struct Painter {
    pub theme: Theme,
    family: SharedString,
    shaped: Vec<ShapedLine>,
    /// `ascii[face * 128 + byte]`: most of any grid, found without hashing.
    ascii: Vec<Option<u32>>,
    other: [HashMap<String, u32>; FACES],
    /// Glyphs wider than their columns (an emoji is 19 px at 14 px, two
    /// columns are 16.9), shaped again at the size that fits them.
    fitted: [HashMap<String, u32>; FACES],
    scratch: String,
    /// Off for a capture's first picture (the page's capture hides its own
    /// caret too) and on for its second and on screen.
    pub draw_cursor: bool,
    pub record: Option<Record>,
    /// What the last frame painted (reset as the view renders).
    pub count: PaintCount,
    /// Rows painted since the painter was made, never reset. GPUI may draw a
    /// hidden window on its own between two draws by hand, so what changed
    /// between two readings is the difference of this, not `count`.
    pub rows_ever: usize,
}

impl Painter {
    pub fn new(theme: Theme, family: impl Into<SharedString>, draw_cursor: bool) -> Self {
        Self {
            theme,
            family: family.into(),
            shaped: Vec::new(),
            ascii: vec![None; FACES * 128],
            other: Default::default(),
            fitted: Default::default(),
            scratch: String::new(),
            draw_cursor,
            record: None,
            count: PaintCount::default(),
            rows_ever: 0,
        }
    }

    pub fn cell_size(&self) -> (f32, f32) {
        (self.theme.cell_width, self.theme.cell_height)
    }

    fn font(&self, face: usize) -> Font {
        Font {
            family: self.family.clone(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight(if face & 1 != 0 {
                self.theme.bold_weight
            } else {
                self.theme.weight
            }),
            style: if face & 2 != 0 {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        }
    }

    fn shape(&self, face: usize, text: &str, window: &Window) -> ShapedLine {
        self.shape_at(face, text, self.theme.font_size, window)
    }

    fn shape_at(&self, face: usize, text: &str, font_size: f32, window: &Window) -> ShapedLine {
        window.text_system().shape_line(
            SharedString::from(text.to_owned()),
            px(font_size),
            &[TextRun {
                len: text.len(),
                font: self.font(face),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        )
    }

    /// The kept shape of this cell's glyph, shaping it the first time; `None`
    /// once the cache is full, when the caller shapes for this paint alone.
    fn kept(&mut self, cell: &Cell, window: &Window) -> Option<usize> {
        let face = face(&cell.style);
        if cell.zw.is_empty() && cell.ch.is_ascii() {
            let slot = face * 128 + cell.ch as usize;
            if let Some(id) = self.ascii[slot] {
                return Some(id as usize);
            }
            if self.shaped.len() >= CACHE_LIMIT {
                return None;
            }
            let line = self.shape(face, cell.ch.encode_utf8(&mut [0; 4]), window);
            self.count.shaped += 1;
            self.shaped.push(line);
            let id = self.shaped.len() - 1;
            self.ascii[slot] = Some(id as u32);
            return Some(id);
        }
        self.scratch.clear();
        self.scratch.push(cell.ch);
        self.scratch.extend(cell.zw.scalars());
        if let Some(id) = self.other[face].get(self.scratch.as_str()) {
            return Some(*id as usize);
        }
        if self.shaped.len() >= CACHE_LIMIT {
            return None;
        }
        let text = std::mem::take(&mut self.scratch);
        let line = self.shape(face, &text, window);
        self.count.shaped += 1;
        self.shaped.push(line);
        let id = self.shaped.len() - 1;
        self.other[face].insert(text, id as u32);
        Some(id)
    }

    /// This cell's glyph shaped at `ratio` of the face's size, kept like the
    /// rest; `None` once the cache is full.
    fn fitted(&mut self, cell: &Cell, ratio: f32, window: &Window) -> Option<usize> {
        let face = face(&cell.style);
        self.scratch.clear();
        self.scratch.push(cell.ch);
        self.scratch.extend(cell.zw.scalars());
        if let Some(id) = self.fitted[face].get(self.scratch.as_str()) {
            return Some(*id as usize);
        }
        if self.shaped.len() >= CACHE_LIMIT {
            return None;
        }
        let text = std::mem::take(&mut self.scratch);
        let line = self.shape_at(face, &text, self.theme.font_size * ratio, window);
        self.count.shaped += 1;
        self.shaped.push(line);
        let id = self.shaped.len() - 1;
        self.fitted[face].insert(text, id as u32);
        Some(id)
    }

    /// The ground a cell shows: a wide glyph's second column shows the glyph's.
    fn ground(&mut self, row: &[Cell], col: usize) -> Option<Rgba> {
        let at = if col > 0 && row[col].is_continuation() {
            col - 1
        } else {
            col
        };
        self.theme.paint(&row[at].style).1
    }

    /// Row `r` of the screen, its top-left corner at `origin`: its grounds as
    /// runs, then its glyphs and their lines.
    pub fn paint_row(
        &mut self,
        screen: &Screen,
        r: usize,
        origin: Point<Pixels>,
        window: &mut Window,
    ) {
        let Some(row) = screen.cells.get(r) else {
            return;
        };
        self.count.rows += 1;
        self.rows_ever += 1;
        if let Some(record) = &mut self.record {
            record.rows.resize_with(screen.rows, RowRecord::default);
            if let Some(kept) = record.rows.get_mut(r) {
                *kept = RowRecord::default();
            }
        }
        let (cw, ch) = self.cell_size();
        let mut col = 0;
        while col < row.len() {
            let ground = self.ground(row, col);
            let start = col;
            col += 1;
            while col < row.len() && self.ground(row, col) == ground {
                col += 1;
            }
            let Some(color) = ground else { continue };
            let bounds = Bounds::new(
                origin + point(px(start as f32 * cw), px(0.0)),
                size(px((col - start) as f32 * cw), px(ch)),
            );
            window.paint_quad(fill(bounds, hsla(color)));
            self.count.grounds += 1;
            if let Some(kept) = self.kept_row(r) {
                kept.grounds.push(PaintedGround {
                    row: r,
                    col: start,
                    cells: col - start,
                    color,
                });
            }
        }
        for (c, cell) in row.iter().enumerate() {
            if cell.is_continuation() {
                continue;
            }
            let cells = if row.get(c + 1).is_some_and(Cell::is_continuation) {
                2
            } else {
                1
            };
            let (fg, _, lifted) = self.theme.paint(&cell.style);
            let top_left = origin + point(px(c as f32 * cw), px(0.0));
            self.cell(r, c, cells, cell, fg, lifted, top_left, true, window);
        }
    }

    /// The caret over the grid whose top-left corner is `origin`: a block in
    /// the cursor colour, and the glyph under it in the ground's.
    pub fn paint_cursor(&mut self, screen: &Screen, origin: Point<Pixels>, window: &mut Window) {
        if !self.draw_cursor || !screen.cursor_visible {
            return;
        }
        let (r, c) = screen.cursor;
        let Some(row) = screen.cells.get(r) else {
            return;
        };
        if c >= row.len() {
            return;
        }
        let cells = if row.get(c + 1).is_some_and(Cell::is_continuation) {
            2
        } else {
            1
        };
        let (cw, ch) = self.cell_size();
        let top_left = origin + point(px(c as f32 * cw), px(r as f32 * ch));
        let bounds = Bounds::new(top_left, size(px(cells as f32 * cw), px(ch)));
        window.paint_quad(fill(bounds, hsla(self.theme.cursor)));
        let cell = row[c];
        let bg = self.theme.bg;
        self.cell(r, c, cells, &cell, bg, false, top_left, false, window);
        if let Some(record) = &mut self.record {
            record.cursor = Some((r, c, cells));
        }
    }

    fn kept_row(&mut self, r: usize) -> Option<&mut RowRecord> {
        self.record
            .as_mut()
            .and_then(|record| record.rows.get_mut(r))
    }

    /// One cell's glyph and decorations at its own columns, its top-left
    /// corner at `top_left`; written to the row's record when `keep`.
    #[allow(clippy::too_many_arguments)]
    fn cell(
        &mut self,
        r: usize,
        c: usize,
        cells: usize,
        cell: &Cell,
        fg: Rgba,
        lifted: bool,
        top_left: Point<Pixels>,
        keep: bool,
        window: &mut Window,
    ) {
        let ch = self.theme.cell_height;
        let span = cells as f32 * self.theme.cell_width;
        let style = cell.style;
        let blank = cell.ch == ' ' && cell.zw.is_empty();
        let mut painted = None;
        if !blank {
            let once;
            // A glyph wider than its columns is shaped again at the size that
            // fits them (the page fits a wide run the same way); a narrower
            // one keeps its size. Nothing is scaled up: a taller glyph would
            // cross into the rows above and below.
            let kept = self.kept(cell, window).map(|id| {
                let width = self.shaped[id].width.as_f32();
                if cells == 2 && width > span + 0.5 {
                    self.fitted(cell, span / width, window).unwrap_or(id)
                } else {
                    id
                }
            });
            let line = match kept {
                Some(id) => &self.shaped[id],
                None => {
                    self.scratch.clear();
                    self.scratch.push(cell.ch);
                    self.scratch.extend(cell.zw.scalars());
                    once = self.shape(face(&style), &self.scratch.clone(), window);
                    self.count.shaped += 1;
                    &once
                }
            };
            let width = line.width.as_f32();
            // A wide glyph is centred on its two columns, as the page seats
            // its wide runs; a narrow one starts at its column's left edge.
            let lead = if cells == 2 {
                ((span - width) / 2.0).max(0.0)
            } else {
                0.0
            };
            let ascent = line.ascent.as_f32();
            let descent = line.descent.as_f32();
            let baseline = top_left + point(px(lead), px((ch - ascent - descent) / 2.0 + ascent));
            let mut glyphs = 0;
            let mut emoji = false;
            let mut errors = 0;
            for run in &line.runs {
                for glyph in &run.glyphs {
                    let at = baseline + point(glyph.position.x, px(0.0));
                    let result = if glyph.is_emoji {
                        emoji = true;
                        window.paint_emoji(at, run.font_id, glyph.id, line.font_size)
                    } else {
                        window.paint_glyph(at, run.font_id, glyph.id, line.font_size, hsla(fg))
                    };
                    glyphs += 1;
                    errors += usize::from(result.is_err());
                }
            }
            painted = Some((glyphs, emoji, width, ascent, descent));
            self.count.glyphs += glyphs;
            self.count.errors += errors;
            if keep && let Some(kept) = self.kept_row(r) {
                kept.errors += errors;
            }
        }
        let (ascent, descent) = painted.map_or((ch * 0.8, ch * 0.2), |(_, _, _, a, d)| (a, d));
        let baseline_y = (ch - ascent - descent) / 2.0 + ascent;
        if style.underline {
            window.paint_underline(
                top_left + point(px(0.0), px(baseline_y + (descent / 2.0).max(1.0))),
                px(span),
                &UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(hsla(fg)),
                    wavy: false,
                },
            );
        }
        if style.strike {
            window.paint_strikethrough(
                top_left + point(px(0.0), px(ch / 2.0)),
                px(span),
                &StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(hsla(fg)),
                },
            );
        }
        if keep
            && (painted.is_some() || style.underline || style.strike)
            && let Some(kept) = self.kept_row(r)
        {
            let mut text = String::new();
            text.push(cell.ch);
            text.extend(cell.zw.scalars());
            let (glyphs, emoji, advance) =
                painted.map_or((0, false, 0.0), |(g, e, w, _, _)| (g, e, w));
            kept.glyphs.push(PaintedGlyph {
                row: r,
                col: c,
                cells,
                text,
                fg,
                lifted,
                bold: style.bold,
                italic: style.italic,
                underline: style.underline,
                strike: style.strike,
                emoji,
                glyphs,
                advance,
            });
        }
    }
}

impl Record {
    /// The text on each row as last painted, a glyph's text at its column and
    /// blanks between.
    pub fn row_texts(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|row| {
                let mut text = String::new();
                let mut at = 0;
                for glyph in &row.glyphs {
                    while at < glyph.col {
                        text.push(' ');
                        at += 1;
                    }
                    text.push_str(&glyph.text);
                    at += glyph.cells;
                }
                text.trim_end().to_string()
            })
            .collect()
    }

    /// Stage 0's capture record: every ground, then every glyph, row by row.
    pub fn to_json(&self) -> serde_json::Value {
        let glyphs: Vec<_> = self
            .rows
            .iter()
            .flat_map(|row| &row.glyphs)
            .map(|glyph| {
                serde_json::json!({
                    "row": glyph.row, "col": glyph.col, "cells": glyph.cells, "text": glyph.text,
                    "fg": hex(glyph.fg), "lifted": glyph.lifted, "bold": glyph.bold, "italic": glyph.italic,
                    "underline": glyph.underline, "strike": glyph.strike, "emoji": glyph.emoji,
                    "glyphs": glyph.glyphs, "advance": glyph.advance,
                })
            })
            .collect();
        let grounds: Vec<_> = self
            .rows
            .iter()
            .flat_map(|row| &row.grounds)
            .map(|ground| {
                serde_json::json!({
                    "row": ground.row, "col": ground.col, "cells": ground.cells, "color": hex(ground.color),
                })
            })
            .collect();
        serde_json::json!({
            "glyphs": glyphs,
            "grounds": grounds,
            "cursor": self.cursor,
            "errors": self.rows.iter().map(|row| row.errors).sum::<usize>(),
        })
    }
}
