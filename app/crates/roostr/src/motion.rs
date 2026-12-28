//! How things move: quick, and the same everywhere. NSH leaves all of it out where the device
//! asks for less motion.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::{ButtonElement, CheckboxElement, theme};
use nsh_core::element::{
    Easing, Keyframe, KeyframeTiming, LayoutAnimation, LayoutTransition, MotionChannel, MotionSpec, Spring, animate_layout, haptic, motion,
};
use nsh_core::prelude::*;
use nsh_core::{Haptic, HapticImpact, KeyframeAnimation, Keyframes};

use crate::signs::{Sign, sign};
use crate::sound::{self, Cue};

/// A colour or a size changing under the pointer.
const QUICK: f32 = 120.0;
/// A tick coming in or going. Over before a row is drawn again with what was saved.
const TICK: f32 = 200.0;
/// Past where it ends, and back.
const OVER: [f32; 4] = [0.34, 1.56, 0.64, 1.0];

/// The classes of a menu that opens at what was pressed, and of one coming in or going.
pub(crate) const MENU: &str = "min-w-40 rounded-lg border border-border bg-popover p-1 shadow-lg transition duration-150 ease-out";
pub(crate) const AWAY: &str = "opacity-0 scale-95";

/// A button, under the pointing hand while it can be pressed.
pub(crate) fn button() -> ButtonElement {
    nsh_base::button().cursor_pointer().disabled_style(|s| s.cursor(Cursor::Default))
}

/// What is pressed.
pub(crate) trait Moves: Styled + Sized {
    /// `scale` of its size while it is pressed.
    fn while_pressed(self, scale: f32) -> Self;

    /// Its colours change softly.
    fn soft(self) -> Self {
        self.transition().duration(QUICK).ease_out()
    }

    /// [`Moves::soft`], and it gives way while it is pressed.
    fn gives(self) -> Self {
        self.gives_to(0.95)
    }

    /// [`Moves::gives`] for something wide, which moves less.
    fn yields(self) -> Self {
        self.gives_to(0.985)
    }

    fn gives_to(self, scale: f32) -> Self {
        self.soft().while_pressed(scale)
    }
}

impl Moves for View {
    fn while_pressed(self, scale: f32) -> Self {
        self.active(|s| s.scale(scale))
    }
}

impl Moves for ButtonElement {
    fn while_pressed(self, scale: f32) -> Self {
        self.active(|s| s.scale(scale))
    }
}

impl Moves for CheckboxElement {
    fn while_pressed(self, scale: f32) -> Self {
        self.active(|s| s.scale(scale))
    }
}

/// A box `size` points big, filled and ticked while `on`: the tick springs in.
pub(crate) fn tick_mark(size: f32, on: impl Fn() -> bool + Copy + 'static) -> View {
    let [x1, y1, x2, y2] = OVER;
    view()
        .size(px(size))
        .flex_shrink(0.0)
        .rounded(px(size / 4.0))
        .border_1()
        .items_center()
        .justify_center()
        .transition_colors()
        .duration(QUICK)
        .border_color(move || if on() { theme().primary } else { theme().muted_foreground })
        .bg(move || if on() { theme().primary } else { theme().primary.opacity(0.0) })
        .child(
            view()
                .transition()
                .duration(TICK)
                .ease_bezier(x1, y1, x2, y2)
                .opacity(move || if on() { 1.0_f32 } else { 0.0 })
                .scale(move || if on() { 1.0_f32 } else { 0.3 })
                .child(sign(Sign::Check, size, || theme().primary_foreground)),
        )
}

/// What holds a [`tick_mark`] and is pressed: it gives way, and springs back.
pub(crate) fn springs<E: Moves>(held: E) -> E {
    let [x1, y1, x2, y2] = OVER;
    held.cursor_pointer().transition_transform().duration(TICK).ease_bezier(x1, y1, x2, y2).while_pressed(0.85)
}

/// `cue` sounds when something is ticked, and a phone taps back.
pub(crate) fn tap(on: bool, cue: Cue) {
    if on {
        haptic(Haptic::Impact(HapticImpact::Light));
        sound::play(cue);
    }
}

/// A `›` that points down while `open`. `was` is how it stood until now, when what it is on is
/// made again as it is pressed.
pub(crate) fn arrow(size: f32, was: Option<bool>, open: impl Fn() -> bool + 'static) -> impl IntoElement {
    let before = signal(was);
    if was.is_some() {
        spawn(async move {
            // Once it is drawn as it was.
            timer(Duration::from_millis(16)).await;
            before.try_set(None);
        });
    }
    view()
        .transition_transform()
        .duration(TICK)
        .ease_out()
        .rotate(move || Radians(if before.get().unwrap_or_else(&open) { std::f32::consts::FRAC_PI_2 } else { 0.0 }))
        .child(sign(Sign::Right, size, || theme().muted_foreground))
}

/// What follows slides off what the next change adds, or over what it takes away.
pub(crate) fn curtain() {
    let update = Some(glide());
    animate_layout(LayoutAnimation { create: None, update, delete: None });
}

/// What is picked moves to the next one.
pub(crate) fn glide() -> LayoutTransition {
    LayoutTransition::spring(Spring::new(180.0))
}

/// Stands in for the `tall` points of a card just folded, under what slides over them, then goes.
/// It hangs from the line that stays, `inset` points in at either side.
pub(crate) fn folded(tall: f32, inset: f32) -> impl IntoElement {
    let there = signal(true);
    spawn(async move {
        timer(Duration::from_millis(400)).await;
        there.try_set(false);
    });
    when(move || there.get(), move || {
        view().absolute().left(px(inset)).right(px(inset)).top(relative(1.0)).h(px(tall)).pointer_events(PointerEvents::None).bg(|| theme().background)
    })
}

/// What the next change adds fades in, and what follows it slides to its place.
pub(crate) fn unfold() {
    let slide = glide();
    animate_layout(LayoutAnimation { create: Some(LayoutTransition { delay_ms: 40.0, ..LayoutTransition::new(slide.curve, 160.0) }), update: Some(slide), delete: None });
}

/// Fast at first, then slowly to where it ends.
const OUT: Easing = Easing::Bezier(0.16, 1.0, 0.3, 1.0);

/// Something that shows over the page grows into place.
pub(crate) fn grown(el: View) -> View {
    let line = |a, b| [Keyframe::new(a), Keyframe::new(b)];
    let grow = MotionSpec::new(KeyframeTiming::new(160.0).easing(OUT));
    el.bind_motion(&motion().entering(grow.track(MotionChannel::Opacity, line(0.0, 1.0)).track(MotionChannel::Scale, line(0.95, 1.0))))
}

/// How long a line of a chat takes to rise, in milliseconds.
const RISE: f32 = 280.0;

/// A new line of a chat rises into place; it began `since` milliseconds ago.
pub(crate) fn risen(el: View, since: i64) -> View {
    let gone = (since as f32 / RISE).clamp(0.0, 1.0);
    // What is left of the way then, near enough.
    let left = (1.0 - gone).powi(4);
    let timing = KeyframeTiming::new(RISE * (1.0 - gone)).easing(OUT);
    let line = |a, b| [Keyframe::new(a), Keyframe::new(b)];
    let rise = MotionSpec::new(timing).track(MotionChannel::Opacity, line(1.0 - left, 1.0)).track(MotionChannel::TranslateY, line(14.0 * left, 0.0));
    el.bind_motion(&motion().entering(rise))
}

/// Three dots that jump one after the other, for as long as someone types.
pub(crate) fn dots() -> impl IntoElement {
    let dot = |n: usize| {
        let jump = KeyframeAnimation::new(Keyframes::Bounce).duration(900.0).delay(n as f32 * 140.0);
        // It jumps by a quarter of its height, which is more than the dot's.
        view().h(px(14.0)).justify_center().animation(jump).child(view().size(px(5.0)).rounded(px(3.0)).bg(|| theme().muted_foreground))
    };
    view().flex_row().items_center().gap(px(3.0)).child(dot(0)).child(dot(1)).child(dot(2))
}

/// The lines a chat has shown, so that only one that comes while it is open moves.
#[derive(Clone, Default)]
pub(crate) struct Met {
    /// When each came; those it opened with, never.
    ids: Rc<RefCell<Option<HashMap<String, Option<i64>>>>>,
    /// When your last line was sent.
    sent: Rc<Cell<i64>>,
}

impl Met {
    /// The chat opened with these lines.
    pub(crate) fn with(&self, ids: impl IntoIterator<Item = String>) {
        self.ids.borrow_mut().get_or_insert_with(|| ids.into_iter().map(|id| (id, None)).collect());
    }

    /// `ids` are there now: those not met yet came `at` then, or with what was asked for.
    pub(crate) fn come<'a>(&self, ids: impl Iterator<Item = &'a String>, at: Option<i64>) {
        let mut met = self.ids.borrow_mut();
        let met = met.get_or_insert_default();
        for id in ids {
            met.entry(id.clone()).or_insert(at);
        }
    }

    /// `ids` went: one that comes back is new.
    pub(crate) fn gone<'a>(&self, ids: impl Iterator<Item = &'a String>) {
        if let Some(met) = self.ids.borrow_mut().as_mut() {
            ids.for_each(|id| {
                met.remove(id);
            });
        }
    }

    /// How long ago the line `id` began to come in, for one that still does. Yours comes in as it
    /// is `sending`; once it landed it is another, which goes on from there.
    pub(crate) fn since(&self, id: &str, yours: bool, sending: bool, now: i64) -> Option<i64> {
        let mut ids = self.ids.borrow_mut();
        let began = *ids.as_mut()?.entry(id.to_owned()).or_insert_with(|| {
            if sending {
                self.sent.set(now);
            }
            Some(if yours { self.sent.get() } else { now })
        });
        began.map(|at| now - at).filter(|since| *since < RISE as i64)
    }
}

/// Something small that is new pops in; it began `since` milliseconds ago.
pub(crate) fn pops(el: View, since: Option<i64>) -> View {
    let Some(since) = since else { return el };
    let gone = (since as f32 / RISE).clamp(0.0, 1.0);
    let [x1, y1, x2, y2] = OVER;
    let timing = KeyframeTiming::new(RISE * (1.0 - gone)).easing(Easing::Bezier(x1, y1, x2, y2));
    let pop = MotionSpec::new(timing).track(MotionChannel::Scale, [Keyframe::new(1.0 - 0.6 * (1.0 - gone).powi(3)), Keyframe::new(1.0)]);
    el.bind_motion(&motion().entering(pop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_line_that_comes_while_the_chat_is_open_moves() {
        let met = Met::default();
        assert_eq!(met.since("a", false, false, 1_000), None, "still opening");
        met.with(["a".to_owned(), "b".to_owned()]);
        assert_eq!(met.since("b", false, false, 1_000), None);
        assert_eq!(met.since("c", false, false, 1_000), Some(0));
        assert_eq!(met.since("c", false, false, 1_050), Some(50), "drawn again, it goes on");
        assert_eq!(met.since("c", false, false, 2_000), None);
        // Yours, then the same one landed; and one you wrote on another device.
        assert_eq!(met.since("mine", true, true, 2_000), Some(0));
        assert_eq!(met.since("landed", true, false, 2_040), Some(40));
        assert_eq!(met.since("elsewhere", true, false, 9_000), None);
    }
}
