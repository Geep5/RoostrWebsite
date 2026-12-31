//! Picking a table's or a list's rows by dragging a box over them.

use std::cell::RefCell;
use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{PointerType, TouchEvent, TouchPhase};

use crate::rows::Picked;
use crate::table::Shown;

/// How far the pointer goes before a press is a drag.
const SLOP: f32 = 6.0;

/// The rows drawn, each by its own view: rows are as tall as what they say.
#[derive(Clone, Default)]
pub(crate) struct Places(Rc<RefCell<Vec<(usize, ElementRef)>>>);

/// A row and where it stands in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placed {
    row: usize,
    top: f32,
    bottom: f32,
}

impl Places {
    /// Marks the view being made as the row `row`.
    pub(crate) fn mark(&self, row: usize) -> ElementRef {
        let at = element_ref();
        self.0.borrow_mut().push((row, at));
        let places = self.0.clone();
        cleanup(move || places.borrow_mut().retain(|p| p.1 != at));
        at
    }

    /// The rows drawn, from the top.
    async fn drawn(&self) -> Vec<Placed> {
        let drawn = self.0.borrow().clone();
        let mut out = Vec::with_capacity(drawn.len());
        for (row, at) in drawn {
            if let Some(m) = at.measure().await {
                let top = m.page.y.0;
                out.push(Placed { row, top, bottom: top + m.frame.size.height.0 });
            }
        }
        out.sort_by_key(|p| p.row);
        out
    }
}

/// Where a drag began: in the window, and in the table's rows.
#[derive(Clone, Copy, PartialEq)]
struct Start {
    at: Point<Points>,
    /// The row it began on, none under the last, and how far under that row's top or the last
    /// one's end.
    row: Option<usize>,
    into: f32,
    moving: bool,
}

impl Start {
    /// Where it is now that the rows may have scrolled: a row out of sight is past the edge.
    fn y(&self, rows: &[Placed]) -> f32 {
        const FAR: f32 = 100_000.0;
        let (Some(first), Some(last)) = (rows.first(), rows.last()) else { return self.at.y.0 };
        match self.row {
            None => last.bottom + self.into,
            Some(row) => match rows.iter().find(|p| p.row == row) {
                Some(place) => place.top + self.into,
                None if row < first.row => -FAR,
                None => FAR,
            },
        }
    }

    /// The rows from where it began to `y`.
    fn over(&self, y: f32, rows: &[Placed]) -> Option<(usize, usize)> {
        let from = self.y(rows);
        let (above, under) = (from.min(y), from.max(y));
        let mut hit = rows.iter().filter(|p| p.top < under && p.bottom > above).map(|p| p.row);
        let first = hit.next().or(self.row)?;
        let last = hit.last().unwrap_or(first);
        let own = self.row.unwrap_or(first);
        Some((first.min(own), last.max(own)))
    }
}

/// The box dragged over a table's rows.
#[derive(Clone)]
pub(crate) struct Band {
    places: Places,
    picked: Picked,
    shown: Signal<Shown>,
    /// How tall the titles are, at the top of the table's own view.
    head: f32,
    /// The table's own view.
    pub over: ElementRef,
    start: Signal<Option<Start>>,
    /// The press under way is on the titles.
    skipped: Signal<bool>,
    /// What to draw, in the table.
    drawn: Signal<Option<Bounds<Points>>>,
}

impl Band {
    pub(crate) fn new(places: Places, picked: Picked, shown: Signal<Shown>, head: f32) -> Self {
        Self { places, picked, shown, head, over: element_ref(), start: signal(None), skipped: signal(false), drawn: signal(None) }
    }

    /// Leaves the press `e` begins alone; heard before [`Self::follow`] hears it.
    pub(crate) fn skip(&self, e: &TouchEvent) {
        if e.phase == TouchPhase::Start {
            self.skipped.set(true);
        }
    }

    /// Follows the mouse. A finger scrolls instead.
    pub(crate) fn follow(&self, e: &TouchEvent) {
        let Some(point) = e.points.iter().find(|p| p.changed && p.pointer_type == PointerType::Mouse) else { return };
        let keys = e.modifiers;
        let band = self.clone();
        if e.phase == TouchPhase::Start && self.skipped.get_untracked() {
            self.skipped.set(false);
            return self.start.set(None);
        }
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
        let rows = self.places.drawn().await;
        let on = rows.iter().find(|p| p.top <= at.y.0 && at.y.0 < p.bottom);
        let into = at.y.0 - on.map_or_else(|| rows.last().map_or(at.y.0, |p| p.bottom), |p| p.top);
        if on.is_none() {
            self.picked.none();
        }
        self.start.set(Some(Start { at, row: on.map(|p| p.row), into, moving: false }));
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
        let rows = self.places.drawn().await;
        // It moves with the page.
        let table = self.over.measure().await?.page;
        // Let go meanwhile.
        self.start.get_untracked()?;
        let ids = self.shown.with_untracked(|s| match start.over(to.y.0, &rows) {
            Some((first, last)) => {
                let all = &s.0.loaded.rows;
                let end = (last + 1).min(all.len());
                all[first.min(end)..end].iter().map(|r| r.id.clone()).collect()
            }
            None => Vec::new(),
        });
        self.picked.boxed(ids);
        let from = start.y(&rows);
        let origin = point(px(start.at.x.0.min(to.x.0) - table.x.0), px(from.min(to.y.0) - table.y.0));
        let size = Size { width: px((to.x.0 - start.at.x.0).abs()), height: px((from - to.y.0).abs()) };
        self.drawn.set(Some(Bounds { origin, size }));
        Some(())
    }

    /// The box itself, under the titles.
    pub(crate) fn shown(&self) -> impl IntoElement + use<> {
        let (drawn, head) = (self.drawn, self.head);
        view().absolute().left_0().right_0().bottom_0().top(px(head)).overflow_hidden().pointer_events(PointerEvents::None).child(
            dynamic(move || {
                let b = drawn.get()?;
                Some(boxed(Bounds { origin: point(b.origin.x, px(b.origin.y.0 - head)), size: b.size }))
            }),
        )
    }
}

/// A box dragged over things, at `b` in the view it is in.
pub(crate) fn boxed(b: Bounds<Points>) -> View {
    view()
        .absolute()
        .left(b.origin.x)
        .top(b.origin.y)
        .w(b.size.width)
        .h(b.size.height)
        .rounded(px(2.0))
        .border_1()
        .border_color(|| theme().primary)
        .bg(|| theme().primary.opacity(0.12))
        .pointer_events(PointerEvents::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows are not all as tall, and some are out of sight.
    #[test]
    fn a_box_takes_the_rows_it_touches() {
        let rows = [(3, 0.0, 48.0), (4, 48.0, 150.0), (5, 150.0, 198.0)];
        let rows = rows.map(|(row, top, bottom)| Placed { row, top, bottom });
        let start = |row, into| Start { at: Point::default(), row, into, moving: true };
        assert_eq!(start(Some(4), 80.0).over(160.0, &rows), Some((4, 5)));
        assert_eq!(start(Some(4), 80.0).over(10.0, &rows), Some((3, 4)));
        // Scrolled away since: everything between is taken too.
        assert_eq!(start(Some(1), 10.0).over(60.0, &rows), Some((1, 4)));
        assert_eq!(start(Some(9), 10.0).over(60.0, &rows), Some((4, 9)));
        // From under the rows, up into them; and staying there.
        assert_eq!(start(None, 30.0).over(100.0, &rows), Some((4, 5)));
        assert_eq!(start(None, 30.0).over(260.0, &rows), None);
    }
}
