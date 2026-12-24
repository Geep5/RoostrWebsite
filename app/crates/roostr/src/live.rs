//! The app's [`State`] on NSH's engine thread.
//!
//! One `State` lives in this thread. [`read`] looks at it and subscribes the reader to every
//! change; readers wrap it in `computed`, whose result only passes on when it differs, so a
//! change redraws what shows it. [`act`] changes it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt as _;
use futures::future::{Either, select};
use nsh_core::element::create_root;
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

/// NSH's `computed`, for use everywhere in its place: a memo that what it is in can't take away
/// while it runs.
///
/// NSH updates the owners of a stale memo another one reads, and an owner that is made again
/// takes what it made away, the reader too, half way through. The reader's next read then unwinds
/// (`disposed_handle` in nsh-core), which a browser can't: the app ended there. This memo has no
/// owner to update. It still goes with what it is in, and sees the same context.
pub(crate) fn computed<T: PartialEq + 'static>(f: impl Fn() -> T + 'static) -> Memo<T> {
    #[cfg(test)]
    let f = move || {
        let _whole = tests::Whole;
        f()
    };
    // A root keeps the context of the owner it was made under when that goes, and no way to it.
    let (between, (root, memo)) = create_root(|| create_root(|| nsh_core::element::computed(f)));
    between.dispose();
    // An owner lets go of what it made last first: this goes before what the memo reads.
    nsh_core::element::computed(move || cleanup(move || root.dispose()));
    memo
}

/// What is typed in a field and not saved yet. It is saved when the field is left or its page
/// closes; the field's own signals are gone by then, so it is held here.
#[derive(Clone)]
pub struct Typed {
    shown: Signal<Option<String>>,
    held: Rc<RefCell<Option<String>>>,
    save: Rc<dyn Fn(String) -> bool>,
}

impl Typed {
    /// `save` runs once for what was typed, also after the field is gone: it must not use
    /// signals made with the field. It says whether it wrote anything. What was typed shows
    /// until `stored` changes: a write takes a moment to come back.
    pub fn new(stored: Memo<String>, save: impl Fn(String) -> bool + 'static) -> Self {
        let typed = Self { shown: signal(None), held: Rc::default(), save: Rc::new(save) };
        let (shown, waiting) = (typed.shown, typed.held.clone());
        effect(move || {
            stored.with(|_| ());
            let waiting = waiting.clone();
            spawn(async move {
                if waiting.borrow().is_none() {
                    shown.set(None);
                }
            });
        });
        let (held, save) = (typed.held.clone(), typed.save.clone());
        cleanup(move || {
            if let Some(text) = held.take() {
                save(text);
            }
        });
        typed
    }

    pub fn get(&self) -> Option<String> {
        self.shown.get()
    }

    pub fn set(&self, text: String) {
        *self.held.borrow_mut() = Some(text.clone());
        self.shown.set(Some(text));
    }

    /// Saves now: the field was left, or Return pressed.
    pub fn done(&self) {
        if let Some(text) = self.held.take() {
            if !(self.save)(text) {
                self.shown.set(None);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static STOPPED: AtomicUsize = AtomicUsize::new(0);

    /// Counts the memos that unwound: natively NSH swallows that, in a browser it ends the app.
    pub(super) struct Whole;

    impl Drop for Whole {
        fn drop(&mut self) {
            if std::thread::panicking() {
                STOPPED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn stopped() -> usize {
        STOPPED.load(Ordering::Relaxed)
    }
}
