//! The screen the window draws: the rows a consumer of `GridDelta` holds,
//! moved and overwritten by the shift contract on `GridDelta`
//! (crates/zerocode-pty/src/grid.rs) — stage 0's model
//! (`tools/native-terminal-probe/src/bin/phase0-gpui/model.rs` in
//! `refs/evidence/t-115196-phase0`), and beside it which rows changed since the
//! view last took them, so only those are drawn again.

use zerocode_pty::{Cell, GridDelta};

#[derive(Debug, Clone)]
pub struct Screen {
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<Vec<Cell>>,
    pub cursor: (usize, usize),
    pub cursor_visible: bool,
    pub frames: usize,
    changed: Changed,
}

/// Which rows changed since the view last took them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    /// Every row: a full frame, a shift (every row moved) or a new size.
    All,
    /// These rows, each once, in the order they first changed.
    Rows(Vec<usize>),
}

impl Changed {
    fn none() -> Self {
        Self::Rows(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Rows(rows) if rows.is_empty())
    }

    fn add(&mut self, row: usize) {
        if let Self::Rows(rows) = self
            && !rows.contains(&row)
        {
            rows.push(row);
        }
    }
}

/// Upper bounds on a grid this window will allocate: comfortably above the
/// page's own clamp (`gridFor`, 200×400 in `ui/shell-term.js`) while capping
/// memory against a malformed frame.
pub const MAX_ROWS: usize = 512;
pub const MAX_COLS: usize = 1024;

/// A frame field this window does not draw, named so a run can say so rather
/// than draw something else and call it equal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported(pub String);

/// Checks that `(rows, cols)` is non-empty and within the window's allocation cap.
pub fn validate_size(rows: usize, cols: usize) -> Result<(), Unsupported> {
    if rows == 0 || cols == 0 {
        return Err(Unsupported(format!("empty grid size {rows}×{cols}")));
    }
    if rows > MAX_ROWS || cols > MAX_COLS {
        return Err(Unsupported(format!(
            "grid size {rows}×{cols} exceeds the {MAX_ROWS}×{MAX_COLS} cap"
        )));
    }
    Ok(())
}

impl Screen {
    pub fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            cells: vec![vec![Cell::default(); cols]; rows],
            cursor: (0, 0),
            cursor_visible: true,
            frames: 0,
            changed: Changed::All,
        }
    }

    pub fn try_new(rows: usize, cols: usize) -> Result<Self, Unsupported> {
        validate_size(rows, cols)?;
        Ok(Self::new(rows, cols))
    }

    /// One frame, in the contract's order: a full frame replaces everything;
    /// otherwise the rows move by `scrolled_lines` (up) or `view_shift` (up when
    /// positive, down when negative) with blanks over what they exposed; then
    /// the named rows are overwritten. A frame refused leaves the screen as it
    /// was.
    ///
    /// Frames carrying OSC 7788 fold metadata (`delta.folds` / `row.fold`) are
    /// applied as sent by `zerocode-pty` rather than refused: refusing them
    /// leaves stale rows on screen and blocks resync snapshots while the fold
    /// table is non-empty.
    pub fn apply(&mut self, delta: &GridDelta) -> Result<(), Unsupported> {
        let (rows, cols) = delta.size;
        if delta.full {
            validate_size(rows, cols)?;
            self.rows = rows;
            self.cols = cols;
            self.cells = vec![vec![Cell::default(); cols]; rows];
            self.changed = Changed::All;
        } else {
            if (rows, cols) != (self.rows, self.cols) {
                return Err(Unsupported(format!(
                    "the size changed to {rows}×{cols} on a frame that is not full"
                )));
            }
            let shift = delta.scrolled_lines > 0 || delta.view_shift != 0;
            self.shift_up(delta.scrolled_lines);
            match delta.view_shift.signum() {
                1 => self.shift_up(delta.view_shift.unsigned_abs()),
                -1 => self.shift_down(delta.view_shift.unsigned_abs()),
                _ => {}
            }
            if shift {
                self.changed = Changed::All;
            }
        }
        for row in &delta.rows {
            let Some(held) = self.cells.get_mut(row.index) else {
                continue;
            };
            held.clear();
            held.extend(row.cells.iter().copied().take(self.cols));
            held.resize(self.cols, Cell::default());
            self.changed.add(row.index);
        }
        self.cursor = delta.cursor;
        self.cursor_visible = delta.cursor_visible;
        self.frames += 1;
        Ok(())
    }

    /// The rows changed since the last call, forgotten here.
    pub fn take_changed(&mut self) -> Changed {
        std::mem::replace(&mut self.changed, Changed::none())
    }

    fn shift_up(&mut self, lines: usize) {
        let lines = lines.min(self.rows);
        if lines == 0 {
            return;
        }
        self.cells.drain(..lines);
        self.cells
            .extend((0..lines).map(|_| vec![Cell::default(); self.cols]));
    }

    fn shift_down(&mut self, lines: usize) {
        let lines = lines.min(self.rows);
        if lines == 0 {
            return;
        }
        self.cells.truncate(self.rows - lines);
        for _ in 0..lines {
            self.cells.insert(0, vec![Cell::default(); self.cols]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_pty::Terminal;

    /// One thing done to a terminal before a pull.
    type Step = Box<dyn Fn(&mut Terminal)>;

    fn pull(terminal: &mut Terminal) -> Vec<GridDelta> {
        let (readers, grid) = terminal.readers_mut();
        readers.pull("test", grid, std::time::Instant::now())
    }

    /// Every frame a terminal hands one reader, applied here, leaves the screen
    /// the grid itself holds — through scrolling, a scroll region and a view
    /// moved into history (stage 0's test, kept).
    #[test]
    fn frames_applied_in_order_leave_the_grids_own_screen() {
        let mut terminal = Terminal::new(6, 20);
        let mut screen = Screen::new(6, 20);
        let mut steps: Vec<Step> = Vec::new();
        for line in 0..14 {
            steps.push(Box::new(move |terminal: &mut Terminal| {
                terminal.feed(format!("line {line}\r\n").as_bytes());
            }));
        }
        steps.push(Box::new(|terminal: &mut Terminal| {
            terminal.feed(b"\x1b[2;5r\x1b[5;1H\nin region\n")
        }));
        steps.push(Box::new(|terminal: &mut Terminal| {
            terminal.grid_mut().scroll_view(3)
        }));
        steps.push(Box::new(|terminal: &mut Terminal| {
            terminal.grid_mut().scroll_view(-2)
        }));
        steps.push(Box::new(|terminal: &mut Terminal| {
            terminal.grid_mut().view_to_bottom()
        }));
        for step in steps {
            step(&mut terminal);
            for frame in &pull(&mut terminal) {
                screen.apply(frame).unwrap();
            }
            let truth = terminal.grid().snapshot();
            for row in &truth.rows {
                assert_eq!(screen.cells[row.index], row.cells, "row {}", row.index);
            }
            assert_eq!(screen.cursor, truth.cursor);
        }
    }

    #[test]
    fn a_size_change_without_a_full_frame_is_refused() {
        let mut screen = Screen::new(4, 10);
        let mut terminal = Terminal::new(5, 10);
        terminal.feed(b"x");
        let mut delta = terminal.grid().snapshot();
        delta.full = false;
        assert!(screen.apply(&delta).is_err());
    }

    /// What the view draws again: the rows a frame wrote, and every row when
    /// they all moved. A row that only kept its place is not drawn again.
    #[test]
    fn only_the_rows_a_frame_wrote_are_taken_as_changed() {
        let mut terminal = Terminal::new(6, 20);
        let mut screen = Screen::new(6, 20);
        for frame in &pull(&mut terminal) {
            screen.apply(frame).unwrap();
        }
        assert_eq!(screen.take_changed(), Changed::All);
        assert!(screen.take_changed().is_empty());

        terminal.feed(b"\x1b[3;1Hthird");
        for frame in &pull(&mut terminal) {
            screen.apply(frame).unwrap();
        }
        let Changed::Rows(rows) = screen.take_changed() else {
            panic!("a write on one row moved every row");
        };
        assert!(rows.contains(&2), "the row written: {rows:?}");
        assert!(rows.len() < 6, "not every row: {rows:?}");

        // A scroll moves every row.
        terminal.feed(b"\x1b[6;1H\r\n\r\n");
        for frame in &pull(&mut terminal) {
            screen.apply(frame).unwrap();
        }
        assert_eq!(screen.take_changed(), Changed::All);
    }

    #[test]
    fn grid_allocation_rejects_empty_and_oversized_frames() {
        let mut screen = Screen::new(4, 10);
        let base = Terminal::new(1, 1).grid().snapshot();
        for bad_size in [(0, 10), (4, 0), (600, 10), (4, 1200)] {
            let mut delta = base.clone();
            delta.size = bad_size;
            delta.rows.clear();
            assert!(
                screen.apply(&delta).is_err(),
                "grid size {bad_size:?} must be refused"
            );
        }
        assert_eq!((screen.rows, screen.cols), (4, 10));
    }

    #[test]
    fn frames_with_fold_metadata_and_resync_snapshots_apply_without_leaving_stale_rows() {
        let mut terminal = Terminal::new(6, 20);
        let mut screen = Screen::new(6, 20);
        terminal.feed(b"old 0\r\nold 1\r\nold 2");
        for frame in &pull(&mut terminal) {
            screen.apply(frame).unwrap();
        }

        terminal.feed(
            b"\x1b[2J\x1b[1;1H\x1b]7788;begin;7;;summary\x1b\\head\r\nbody1\r\n\x1b]7788;end;7\x1b\\after",
        );
        let deltas = pull(&mut terminal);
        let has_fold = deltas
            .iter()
            .any(|d| !d.folds.is_empty() || d.rows.iter().any(|r| r.fold.is_some()));
        assert!(has_fold, "terminal must emit fold metadata");
        for frame in &deltas {
            screen
                .apply(frame)
                .expect("normal fold-carrying frame must apply");
        }
        let truth = terminal.grid().snapshot();
        assert!(!truth.folds.is_empty(), "resync snapshot keeps fold table");
        for row in &truth.rows {
            assert_eq!(screen.cells[row.index], row.cells, "row {}", row.index);
        }
        screen
            .apply(&truth)
            .expect("resync snapshot with folds must apply");
    }
}
