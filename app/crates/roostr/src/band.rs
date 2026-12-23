//! Which row of a table a point is on, and picking rows by dragging a box over them.

use std::cell::RefCell;
use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{PointerType, TouchEvent, TouchPhase};

use crate::rows::Picked;
use crate::table::{ROW, Shown};

/// How far the pointer goes before a press is a drag.
const SLOP: f32 = 6.0;

/// The rows drawn, each by the first of its cells: the table says no other way where its rows are.
#[derive(Clone, Default)]
pub(crate) struct Places(Rc<RefCell<Vec<(usize, ElementRef)>>>);

impl Places {
    /// Marks the cell being drawn as one of the row `row`.
    pub(crate) fn mark(&self, row: usize) -> ElementRef {
        let at = element_ref();
        self.0.borrow_mut().push((row, at));
        let places = self.0.clone();
        cleanup(move || places.borrow_mut().retain(|p| p.1 != at));
        at
    }

    /// Where the first row starts in the window, scrolled out of sight or not.
    async fn top(&self) -> Option<f32> {
        let drawn = self.0.borrow().clone();
        for (row, at) in drawn {
            if let Some(m) = at.measure().await {
                return Some(m.page.y.0 - row as f32 * ROW);
            }
        }
        None
    }

    /// The row at `y` in the window; past the last one, a number no row has.
    pub(crate) async fn row(&self, y: Points) -> Option<usize> {
        let at = (y.0 - self.top().await?) / ROW;
        (at >= 0.0).then_some(at as usize)
    }
}

/// Where a drag began: in the window, and under the first row's start.
#[derive(Clone, Copy, PartialEq)]
struct Start {
    at: Point<Points>,
    depth: f32,
    /// The table in the window.
    table: Point<Points>,
    moving: bool,
}

/// The box dragged over a table's rows.
#[derive(Clone)]
pub(crate) struct Band {
    places: Places,
    picked: Picked,
    shown: Signal<Shown>,
    /// The row whose cell is being changed: a drag there selects its text.
    busy: Memo<Option<String>>,
    /// The table's own view.
    pub over: ElementRef,
    start: Signal<Option<Start>>,
    /// What to draw, in the table.
    drawn: Signal<Option<Bounds<Points>>>,
}

impl Band {
    pub(crate) fn new(places: Places, picked: Picked, shown: Signal<Shown>, busy: Memo<Option<String>>) -> Self {
        Self { places, picked, shown, busy, over: element_ref(), start: signal(None), drawn: signal(None) }
    }

    /// Follows the mouse. A finger scrolls instead.
    pub(crate) fn follow(&self, e: &TouchEvent) {
        let Some(point) = e.points.iter().find(|p| p.changed && p.pointer_type == PointerType::Mouse) else { return };
        let keys = e.modifiers;
        let band = self.clone();
        match e.phase {
            TouchPhase::Start if !(keys.shift || keys.cmd || keys.ctrl) => {
                self.start.set(None);
                let at = point.page;
                spawn(async move {
                    let _ = band.begin(at).await;
                });
            }
            TouchPhase::Move => {
                let to = point.page;
                spawn(async move {
                    let _ = band.sweep(to).await;
                });
            }
            TouchPhase::End | TouchPhase::Cancel => {
                self.start.set(None);
                self.drawn.set(None);
            }
            _ => {}
        }
    }

    async fn begin(self, at: Point<Points>) -> Option<()> {
        let table = self.over.measure().await?.page;
        // Its titles are dragged to move and to widen the columns.
        if at.y.0 < table.y.0 + ROW {
            return None;
        }
        let depth = at.y.0 - self.places.top().await?;
        let row = (depth / ROW) as usize;
        let (id, end) = self.shown.with_untracked(|s| {
            let rows = &s.0.loaded.rows;
            (rows.get(row).map(|r| r.id.clone()), rows.len())
        });
        if id.is_some() && id == self.busy.get_untracked() {
            return None;
        }
        // Under the rows and the line that adds one.
        if row > end {
            self.picked.none();
        }
        self.start.set(Some(Start { at, depth, table, moving: false }));
        Some(())
    }

    async fn sweep(self, to: Point<Points>) -> Option<()> {
        let mut start = self.start.get_untracked()?;
        if !start.moving {
            if (to.x.0 - start.at.x.0).abs() + (to.y.0 - start.at.y.0).abs() < SLOP {
                return None;
            }
            // Letting go must not press the row it began on.
            self.over.cancel_press();
            start.moving = true;
            self.start.set(Some(start));
        }
        let top = self.places.top().await?;
        // Let go meanwhile.
        self.start.get_untracked()?;
        let depth = to.y.0 - top;
        let (above, under) = (start.depth.min(depth), start.depth.max(depth));
        let ids = self.shown.with_untracked(|s| {
            let rows = &s.0.loaded.rows;
            let end = ((under / ROW).ceil().max(0.0) as usize).min(rows.len());
            let first = ((above / ROW).floor().max(0.0) as usize).min(end);
            rows[first..end].iter().map(|r| r.id.clone()).collect()
        });
        self.picked.boxed(ids);
        let left = start.at.x.0.min(to.x.0) - start.table.x.0;
        let origin = point(px(left), px(top + above - start.table.y.0));
        let size = Size { width: px((to.x.0 - start.at.x.0).abs()), height: px(under - above) };
        self.drawn.set(Some(Bounds { origin, size }));
        Some(())
    }

    /// The box itself, under the titles.
    pub(crate) fn shown(&self) -> impl IntoElement + use<> {
        let drawn = self.drawn;
        view().absolute().left_0().right_0().bottom_0().top(px(ROW)).overflow_hidden().pointer_events(PointerEvents::None).child(
            dynamic(move || {
                let b = drawn.get()?;
                Some(
                    view()
                        .absolute()
                        .left(b.origin.x)
                        .top(px(b.origin.y.0 - ROW))
                        .w(b.size.width)
                        .h(b.size.height)
                        .rounded(px(2.0))
                        .border_1()
                        .border_color(|| theme().primary)
                        .bg(|| theme().primary.opacity(0.12)),
                )
            }),
        )
    }
}
