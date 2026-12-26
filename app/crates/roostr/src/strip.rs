//! Names in a line that are dragged among each other: the one held follows the pointer and the
//! others make room for it, so what is seen is what it will be. A finger holds a name first, as
//! it scrolls the line, and drags a copy of it.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;
use std::time::Duration;

use nsh_core::prelude::*;

use crate::live::computed;

/// How long a name takes to make room, in milliseconds.
const ASIDE: f32 = 180.0;
/// How far a pointer goes before a press is a drag.
const SLOP: f32 = 5.0;
/// How long a drop waits for the order it asked for.
const KEPT: Duration = Duration::from_millis(1500);

/// Where a name stands in its line: its left, and how wide it is.
type Place = (f32, f32);

/// What a drag of a line's name carries.
#[derive(Clone)]
struct Carried<K> {
    line: ElementRef,
    key: K,
}

/// The name held over the line.
#[derive(Clone, PartialEq)]
struct Held<K> {
    key: K,
    /// The order it was taken from, and where in it it would go.
    from: Vec<K>,
    to: usize,
    /// How far into it the finger is; less than nothing for a pointer.
    into: f32,
    /// How far a pointer has it from its place; none once it is let go.
    pulled: Option<f32>,
    dropped: bool,
}

pub(crate) struct Strip<K: 'static> {
    line: ElementRef,
    all: Memo<Vec<K>>,
    /// How many at the start stay where they are.
    fixed: usize,
    gap: f32,
    /// Behind the name held, over the others.
    under: fn() -> AdaptiveColor,
    places: Signal<HashMap<K, Place>>,
    held: Signal<Option<Held<K>>>,
}

impl<K> Clone for Strip<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> Copy for Strip<K> {}

impl<K: Clone + Eq + Hash + Send + Sync + 'static> Strip<K> {
    pub(crate) fn new(all: Memo<Vec<K>>, fixed: usize, gap: f32, under: fn() -> AdaptiveColor) -> Self {
        Self { line: element_ref(), all, fixed, gap, under, places: signal(HashMap::new()), held: signal(None) }
    }

    /// `line`, whose children are the names; `put` hears which one goes where.
    pub(crate) fn line(self, line: View, put: impl Fn(K, usize) + 'static) -> View {
        line.element_ref(&self.line)
            .can_drop(move |v: &DragValue| v.downcast_ref::<Carried<K>>().is_some_and(|c| c.line == self.line))
            .on_drag_over(move |e: &DragEvent| {
                if let Some(carried) = e.value.downcast_ref::<Carried<K>>() {
                    self.over(&carried.key, e.position.x.0);
                }
            })
            .on_drag_leave(move |_: &DragEvent| self.held.set(None))
            .on_drop(move |_: &DragEvent| self.drop(&put))
    }

    /// Gives the name held to `put`, and keeps it where it is until that is so.
    fn drop(self, put: &impl Fn(K, usize)) {
        let Some(mut held) = self.held.get_untracked() else { return };
        if held.from.get(held.to) == Some(&held.key) || self.all.with_untracked(|all| *all != held.from) {
            return self.held.set(None);
        }
        held.dropped = true;
        put(held.key.clone(), held.to);
        self.held.set(Some(held));
        spawn(async move {
            timer(KEPT).await;
            if self.held.try_get().flatten().is_some_and(|h| h.dropped) {
                self.held.set(None);
            }
        });
    }

    /// `item`, the name `key`, which a pointer pulls along the line; `put` hears where to.
    pub(crate) fn pulled(self, key: K, item: View, put: impl Fn(K, usize) + 'static) -> View {
        let lead = Rc::new(Cell::new(0.0));
        let (begun, put) = (lead.clone(), Rc::new(put));
        let (of, back) = (key.clone(), put.clone());
        // It goes to its place first, and has it then.
        let settle = move |put: Rc<dyn Fn(K, usize)>| {
            self.held.update(|h| {
                if let Some(h) = h {
                    h.pulled = None;
                }
            });
            spawn(async move {
                timer(Duration::from_millis(ASIDE as u64)).await;
                if self.held.try_get().flatten().is_some_and(|h| h.pulled.is_none() && !h.dropped) {
                    self.drop(&|key, to| put(key, to));
                }
            });
        };
        item.claim_touches(TouchClaim::on_move().capture().ask(move |r: &ClaimRequest| {
            let by = r.event.gesture.delta.x.0;
            if by.abs() > SLOP {
                begun.set(by);
                r.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_move(move |e: &ResponderEvent| self.pull(&of, lead.get() + e.gesture.delta.x.0))
        .on_responder_release(move |_: &ResponderEvent| settle(put.clone()))
        .on_responder_terminate(move |_: &ResponderEvent| {
            self.held.update(|h| {
                if let Some(h) = h {
                    h.to = h.from.iter().position(|k| *k == h.key).unwrap_or(h.to);
                }
            });
            settle(back.clone());
        })
    }

    /// The name `key`: it makes room, and `item` can be taken by it.
    pub(crate) fn name(self, key: K, item: impl IntoElement) -> View {
        let (of, placed, gone) = (key.clone(), key.clone(), key.clone());
        let shift = computed(move || self.shift(&of));
        let holds = computed(move || self.now().filter(|h| h.key == key).map(|h| (h.pulled.is_some(), h.into)));
        // A copy of it is under the finger.
        let copied = computed(move || holds.get().is_some_and(|h| h.1 >= 0.0));
        let follows = computed(move || holds.get().is_some_and(|h| h.0));
        let lifted = computed(move || holds.get().is_some_and(|h| h.1 < 0.0));
        cleanup(move || {
            if self.places.try_get().is_some() {
                self.places.update(|p| {
                    p.remove(&gone);
                });
            }
        });
        view()
            .on_layout(move |b: &Bounds<Points>| {
                let place = (b.origin.x.0, b.size.width.0);
                if self.places.with_untracked(|p| p.get(&placed) != Some(&place)) {
                    self.places.update(|p| {
                        p.insert(placed.clone(), place);
                    });
                }
            })
            .transition()
            // Once it has its place, it is there at once: it already looks so.
            .duration(move || if shift.with(Option::is_some) && !follows.get() { ASIDE } else { 0.0 })
            .ease_out()
            .translate_x(move || px(shift.get().unwrap_or(0.0)))
            .opacity(move || if copied.get() { 0.35_f32 } else { 1.0 })
            .z_index(move || i32::from(lifted.get()))
            .rounded(px(8.0))
            .bg(move || if lifted.get() { (self.under)() } else { (self.under)().opacity(0.0) })
            .child(item)
    }

    /// What a drag of `key` carries.
    pub(crate) fn carried(self, key: K) -> DragValue {
        DragValue::new(Carried { line: self.line, key })
    }

    /// Whether a name is held over it.
    pub(crate) fn moving(self) -> bool {
        self.now().is_some()
    }

    /// Whether `key` is held by a pointer.
    pub(crate) fn lifted(self, key: &K) -> bool {
        self.now().is_some_and(|h| h.key == *key && h.into < 0.0)
    }

    /// Where `key` stands.
    pub(crate) fn place(self, key: &K) -> Option<Place> {
        self.places.with(|p| p.get(key).copied())
    }

    /// The name held, until the line has the order it asked for.
    fn now(self) -> Option<Held<K>> {
        self.held.get().filter(|h| self.all.with(|all| *all == h.from))
    }

    /// How far `key` makes room; none while nothing is held.
    fn shift(self, key: &K) -> Option<f32> {
        let held = self.now()?;
        let at = held.from.iter().position(|k| *k == held.key)?;
        let mine = held.from.iter().position(|k| k == key)?;
        let wide = |k: &K| self.places.with(|p| p.get(k).map_or(0.0, |p| p.1)) + self.gap;
        Some(if mine == at && let Some(by) = held.pulled {
            by
        } else if mine == at {
            let past = if held.to > at { &held.from[at + 1..=held.to] } else { &held.from[held.to..at] };
            let way: f32 = past.iter().map(wide).sum();
            if held.to > at { way } else { -way }
        } else if mine > at && mine <= held.to {
            -wide(&held.key)
        } else if mine < at && mine >= held.to {
            wide(&held.key)
        } else {
            0.0
        })
    }

    /// The finger is at `x` of the line, holding `key`.
    fn over(self, key: &K, x: f32) {
        let Some(own) = self.places.with_untracked(|p| p.get(key).copied()) else { return };
        let into = match self.held.get_untracked().filter(|h| h.key == *key && !h.dropped) {
            Some(held) => held.into,
            None => (x - own.0).clamp(0.0, own.1),
        };
        self.hold(key, x - into, into, None);
    }

    /// A pointer has `key` `by` from its place: never past the line's ends.
    fn pull(self, key: &K, by: f32) {
        let (own, first, end) = self.places.with_untracked(|p| {
            let first = self.all.with_untracked(|all| all.get(self.fixed).and_then(|k| p.get(k)).map_or(0.0, |p| p.0));
            (p.get(key).copied().unwrap_or_default(), first, p.values().map(|p| p.0 + p.1).fold(0.0, f32::max))
        });
        let left = (own.0 + by).clamp(first.min(own.0), (end - own.1).max(own.0));
        self.hold(key, left, -1.0, Some(left - own.0));
    }

    fn hold(self, key: &K, left: f32, into: f32, pulled: Option<f32>) {
        let from = self.all.get_untracked();
        let places = self.places.get_untracked();
        if from.iter().position(|k| k == key).is_none_or(|at| at < self.fixed) {
            return;
        }
        let start = from.iter().filter_map(|k| places.get(k)).map(|p| p.0).fold(f32::MAX, f32::min);
        let others: Vec<f32> = from.iter().filter(|k| *k != key).map(|k| places.get(k).map_or(0.0, |p| p.1)).collect();
        let to = slot(&others, self.gap, left - start).max(self.fixed);
        let next = Some(Held { key: key.clone(), from, to, into, pulled, dropped: false });
        if self.held.with_untracked(|h| *h != next) {
            self.held.set(next);
        }
    }
}

/// Where among the `others`, by their widths, a name goes whose left is at `left`: past each one
/// whose middle it is past.
fn slot(others: &[f32], gap: f32, left: f32) -> usize {
    let mut start = 0.0;
    others
        .iter()
        .take_while(|wide| {
            let middle = start + **wide / 2.0;
            start += **wide + gap;
            left > middle
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_goes_past_those_whose_middle_it_is_past() {
        // It is the second of four, 100 wide: it starts at 54, after one of 50.
        let others = [50.0, 80.0, 30.0];
        assert_eq!(slot(&others, 4.0, 54.0), 1, "where it was taken");
        assert_eq!(slot(&others, 4.0, 54.0 + 39.0), 1);
        assert_eq!(slot(&others, 4.0, 54.0 + 41.0), 2, "half the next one's width on");
        assert_eq!(slot(&others, 4.0, 26.0), 1);
        assert_eq!(slot(&others, 4.0, 24.0), 0);
        assert_eq!(slot(&others, 4.0, 900.0), 3);
        assert_eq!(slot(&others, 4.0, -50.0), 0);
    }
}
