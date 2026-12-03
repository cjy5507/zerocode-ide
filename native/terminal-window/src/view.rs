//! The screen as GPUI views: one cached view a row, and the caret drawn over
//! them (design §5.1, STAGE2-DESIGN.md).
//!
//! A cached view (`Entity::cached`) is painted again only when it was
//! notified (or the window refreshes everything); otherwise the window reuses
//! what it painted last time (gpui `view.rs`, `prepaint_view` · `paint_view`).
//! So a frame notifies the rows it wrote and nothing else, and a frame that
//! moved every row notifies them all. The caret is not part of any row: a
//! frame that only moved the caret paints no row at all.
//!
//! Stage 0 painted every cell of the screen every frame (`phase0-gpui/grid.rs`).
//! `TerminalView::cache_rows` off is that again, for the measurement's
//! "before".

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, LayoutId, Length, Pixels, Position, Style, StyleRefinement, Window, div,
    px,
};

use crate::model::{Changed, Screen};
use crate::paint::Painter;
use crate::theme::hsla;

/// The screen and its painter, shared by the views that draw them.
#[derive(Clone)]
pub struct Shared {
    pub screen: Rc<RefCell<Screen>>,
    pub painter: Rc<RefCell<Painter>>,
}

/// One row of the screen.
pub struct RowView {
    shared: Shared,
    row: usize,
}

impl Render for RowView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Layer {
            shared: self.shared.clone(),
            what: What::Row(self.row),
        }
    }
}

/// The whole screen: its ground, its rows, and the caret over them.
pub struct TerminalView {
    shared: Shared,
    rows: Vec<Entity<RowView>>,
    /// Rows drawn as cached views (on) or painted every frame (off).
    pub cache_rows: bool,
}

impl TerminalView {
    pub fn new(shared: Shared, cache_rows: bool) -> Self {
        Self {
            shared,
            rows: Vec::new(),
            cache_rows,
        }
    }

    /// One view a row of the screen as it is now.
    fn fit_rows(&mut self, cx: &mut App) {
        let rows = self.shared.screen.borrow().rows;
        self.rows.truncate(rows);
        while self.rows.len() < rows {
            let row = self.rows.len();
            let shared = self.shared.clone();
            self.rows.push(cx.new(|_| RowView { shared, row }));
        }
    }

    /// After frames were applied: the rows they changed are told to paint
    /// again, and this view (the caret may have moved). Returns how many rows.
    pub fn take_changes(&mut self, cx: &mut Context<Self>) -> usize {
        let changed = self.shared.screen.borrow_mut().take_changed();
        self.fit_rows(cx);
        let told = match changed {
            Changed::All => {
                for row in &self.rows {
                    row.update(cx, |_, cx| cx.notify());
                }
                self.rows.len()
            }
            Changed::Rows(rows) => {
                for &index in &rows {
                    if let Some(row) = self.rows.get(index) {
                        row.update(cx, |_, cx| cx.notify());
                    }
                }
                rows.len()
            }
        };
        cx.notify();
        told
    }

    fn row_style(&self) -> StyleRefinement {
        let (cols, (cw, ch)) = (
            self.shared.screen.borrow().cols,
            self.shared.painter.borrow().cell_size(),
        );
        StyleRefinement::default()
            .w(px(cols as f32 * cw))
            .h(px(ch))
            .flex_shrink_0()
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit_rows(cx);
        // A frame's paints are counted from here: every row painted in it is
        // painted after the view that holds them renders.
        self.shared.painter.borrow_mut().count = Default::default();
        let (rows, cols) = {
            let screen = self.shared.screen.borrow();
            (screen.rows, screen.cols)
        };
        let ((cw, ch), ground) = {
            let painter = self.shared.painter.borrow();
            (painter.cell_size(), painter.theme.bg)
        };
        let style = self.row_style();
        let children: Vec<AnyElement> = self
            .rows
            .iter()
            .map(|row| {
                if self.cache_rows {
                    row.clone().cached(style.clone()).into_any_element()
                } else {
                    row.clone().into_any_element()
                }
            })
            .collect();
        div()
            .relative()
            .flex()
            .flex_col()
            .w(px(cols as f32 * cw))
            .h(px(rows as f32 * ch))
            .bg(hsla(ground))
            .children(children)
            .child(Layer {
                shared: self.shared.clone(),
                what: What::Cursor,
            })
    }
}

/// What a layer paints.
#[derive(Clone, Copy)]
enum What {
    /// One row, at its own place.
    Row(usize),
    /// The caret, over the whole grid.
    Cursor,
}

/// An element that hands its bounds to the painter.
struct Layer {
    shared: Shared,
    what: What,
}

impl IntoElement for Layer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Layer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (rows, cols) = {
            let screen = self.shared.screen.borrow();
            (screen.rows, screen.cols)
        };
        let (cw, ch) = self.shared.painter.borrow().cell_size();
        let mut style = Style::default();
        style.size.width = px(cols as f32 * cw).into();
        style.flex_shrink = 0.0;
        match self.what {
            What::Row(_) => style.size.height = px(ch).into(),
            What::Cursor => {
                style.size.height = px(rows as f32 * ch).into();
                style.position = Position::Absolute;
                style.inset.top = Length::from(px(0.0));
                style.inset.left = Length::from(px(0.0));
            }
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let screen = self.shared.screen.borrow();
        let mut painter = self.shared.painter.borrow_mut();
        match self.what {
            What::Row(row) => painter.paint_row(&screen, row, bounds.origin, window),
            What::Cursor => painter.paint_cursor(&screen, bounds.origin, window),
        }
    }
}
