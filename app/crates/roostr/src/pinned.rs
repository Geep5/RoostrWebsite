//! What stays at the top of a page as the page scrolls.

use std::time::Duration;

use nsh_core::prelude::*;
use nsh_core::{TouchEvent, TouchPhase};

/// How long a page has to rest before what is pinned is laid out again.
const REST: Duration = Duration::from_millis(120);

/// A page that scrolls, for what stays at its top.
#[derive(Clone, Copy)]
pub(crate) struct Page {
    pub view: ElementRef,
    /// How far it is scrolled.
    pub moved: Signal<f32>,
    /// How tall it is in the window, and all that is on it.
    pub tall: Signal<f32>,
    pub long: Signal<f32>,
}

impl Page {
    pub(crate) fn new() -> Self {
        Self { view: element_ref(), moved: signal(0.0), tall: signal(0.0), long: signal(0.0) }
    }

    /// Scrolls it by `by`.
    pub(crate) fn scroll_by(self, by: f32) {
        let end = (self.long.get_untracked() - self.tall.get_untracked()).max(0.0);
        let to = (self.moved.get_untracked() + by).clamp(0.0, end);
        // At once, for the next of a run of them.
        self.moved.set(to);
        self.view.scroll_to(point(Points::ZERO, px(to)), false);
    }

    /// `row`, which stays `under` points from the page's top once it gets there; `over` points of
    /// it cover what follows.
    ///
    /// NSH only draws it there: it measures it, and so opens its menus and hints, where it would
    /// be had it not stayed. So once a pointer or a finger is on it, it is laid out where it is
    /// drawn, until the page scrolls on.
    pub(crate) fn pin(self, row: View, under: impl Fn() -> f32 + Copy + 'static, over: f32) -> View {
        let (at, by, on) = (element_ref(), signal(0.0_f32), signal(false));
        let settle = move || {
            let seen = self.moved.get_untracked();
            spawn(async move {
                let (Some(row), Some(page)) = (at.measure().await, self.view.measure().await) else { return };
                let short = page.page.y.0 + untracked(under) - row.page.y.0;
                if short > 0.5 && by.get_untracked() == 0.0 && self.moved.get_untracked() == seen {
                    by.set(short);
                }
            });
        };
        effect(move || {
            let seen = self.moved.get();
            by.set(0.0);
            if on.get_untracked() {
                spawn(async move {
                    timer(REST).await;
                    if on.get_untracked() && self.moved.get_untracked() == seen {
                        settle();
                    }
                });
            }
        });
        row.sticky()
            .top(move || px(under()))
            .mt(move || px(by.get()))
            .mb(move || px(-by.get() - over))
            .element_ref(&at)
            .on_mouse_enter(move |_: &MouseEvent| {
                on.set(true);
                settle();
            })
            .on_mouse_leave(move |_: &MouseEvent| on.set(false))
            .on_touch(move |e: &TouchEvent| {
                if e.phase == TouchPhase::Start {
                    settle();
                }
            })
    }
}
