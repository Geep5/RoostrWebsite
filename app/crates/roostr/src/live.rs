//! The app's [`State`] on NSH's engine thread.
//!
//! One `State` lives in this thread. [`read`] looks at it and subscribes the reader to every
//! change; readers wrap it in `computed`, whose result only passes on when it differs, so a
//! change redraws what shows it. [`act`] changes it.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt as _;
use futures::future::{Either, select};
use nsh_core::prelude::*;
use roostr_core::State;

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Counts the state's changes.
#[derive(Clone, Default)]
struct Changes(u64);

fn changed() {
    global::<Changes>().update(|c| c.0 += 1);
}

/// Runs `state` until the calling component goes.
pub fn start(state: State) {
    let (woken, mut wakes) = futures::channel::mpsc::unbounded::<()>();
    let asked = Arc::new(AtomicBool::new(false));
    let ask = asked.clone();
    state.rt.set_waker(Arc::new(move || {
        if !ask.swap(true, Ordering::AcqRel) {
            let _ = woken.unbounded_send(());
        }
    }));
    STATE.set(Some(state));
    spawn(async move {
        loop {
            asked.store(false, Ordering::Release);
            let ran = with(State::poll);
            if ran.updated {
                changed();
            }
            match ran.next_timer {
                Some(wait) => {
                    if let Either::Left((None, _)) = select(wakes.next(), Box::pin(timer(wait))).await {
                        return;
                    }
                }
                None => {
                    if wakes.next().await.is_none() {
                        return;
                    }
                }
            }
        }
    });
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with_borrow_mut(|s| f(s.as_mut().expect("the state is running")))
}

/// Reads the state; what reads it runs again when the state changes.
pub fn read<R>(f: impl FnOnce(&State) -> R) -> R {
    global::<Changes>().with(|_| ());
    peek(f)
}

/// Reads the state without following it.
pub fn peek<R>(f: impl FnOnce(&State) -> R) -> R {
    STATE.with_borrow(|s| f(s.as_ref().expect("the state is running")))
}

/// Changes the state.
pub fn act<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let out = with(|s| {
        let out = f(s);
        // The events it queued go out with the next poll.
        s.rt.spawn(async |_| {}).detach();
        out
    });
    changed();
    out
}

/// [`act`], once what is running now is done: for a view being made or an effect.
pub fn later(f: impl FnOnce(&mut State) + 'static) {
    spawn(async move { act(f) });
}
