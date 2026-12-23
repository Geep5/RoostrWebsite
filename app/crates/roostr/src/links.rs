//! Pressing in a page's text: a link or a mention opens, and whole blocks are picked.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use nsh_base::rich_editor::model::Mark;
use nsh_base::rich_editor::state::{ClickEvent, EditorState, Plugin, PluginSpec, Transaction};
use nsh_core::prelude::*;
use nsh_core::{TouchEvent, TouchPhase};
use roostr_core::nav::{Route, navigate, open_tab};
use roostr_page::insert::Pasted;
use roostr_page::picks;

use crate::editor::Paper;
use crate::live::act;
use crate::shell::is_phone;

/// What the page's plugins ask of the page.
pub(crate) enum Ask {
    /// A link was pasted by itself.
    Pasted(Pasted),
    /// A press began on something that opens.
    Pressed(Goal),
}

/// What a mark leads to, and whether it opens beside this page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Goal {
    to: To,
    aside: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum To {
    Object(String),
    Web(String),
}

/// Where `mark` leads. An address without a scheme is a website's; only addresses that are safe
/// to hand to the system are.
fn goal_of(mark: &Mark) -> Option<To> {
    let param = mark.attrs().get("param")?.as_str()?.trim();
    match mark.ty().name() {
        "mention" | "object" => Some(To::Object(param.to_owned())),
        "link" => {
            let scheme = param.split_once(':').map(|(s, _)| s.to_lowercase());
            let is_scheme = |s: &String| s.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) && !s.contains('.');
            let url = match scheme.filter(is_scheme) {
                Some(scheme) => matches!(&*scheme, "http" | "https" | "mailto" | "tel").then(|| param.to_owned())?,
                None => format!("https://{param}"),
            };
            // A copied link to an object is that object's.
            match url.strip_prefix("https://roostr.space").map(Route::parse) {
                Some(Route::Object(id)) => Some(To::Object(id)),
                _ => Some(To::Web(url)),
            }
        }
        _ => None,
    }
}

/// What the text around `pos` leads to: on it, not only beside it.
fn goal_at(state: &EditorState, pos: usize) -> Option<To> {
    let at = state.doc().resolve(pos).ok()?;
    let (before, after) = (at.node_before()?, at.node_after()?);
    let both = |m: &&Mark| after.marks().contains(m);
    before.marks().iter().filter(both).find_map(goal_of)
}

fn open(goal: Goal) {
    match goal.to {
        To::Object(id) if goal.aside => act(|s| open_tab(Route::Object(id), true, s)),
        To::Object(id) => act(|s| navigate(Route::Object(id), s)),
        To::Web(url) => {
            let _ = open_url(url);
        }
    }
}

/// The goal a mouse button went down on. It opens when the button comes up and nothing was
/// selected in between.
#[derive(Clone, Default)]
pub(crate) struct Pressed {
    goal: Arc<Mutex<Option<Goal>>>,
    /// A held line is being picked: the finger's lift is no press.
    pub held: Arc<AtomicBool>,
}

pub(crate) fn plugin(pressed: Pressed, asks: UnboundedSender<Ask>) -> Plugin {
    Arc::new(Press { pressed, asks })
}

struct Press {
    pressed: Pressed,
    asks: UnboundedSender<Ask>,
}

impl PluginSpec for Press {
    fn handle_click(
        &self,
        state: &EditorState,
        pos: usize,
        event: &ClickEvent,
        dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        if self.pressed.held.load(Ordering::Relaxed) {
            return true;
        }
        let goal = goal_at(state, pos).map(|to| Goal { to, aside: event.mod_key });
        *self.pressed.goal.lock().expect("no panic holds this") = goal.clone();
        let starts = picks::picked(state);
        let touch = untracked(is_phone);
        if let Some(goal) = goal.filter(|_| starts.is_empty() || !touch) {
            // A finger's tap is over by now; a mouse may still go on to select.
            return touch && self.asks.unbounded_send(Ask::Pressed(goal)).is_ok();
        }
        if event.read_only {
            return false;
        }
        let Some(at) = block_at(state, pos) else { return false };
        if event.mod_key || (touch && !starts.is_empty()) {
            dispatch(picks::toggle(state, at));
            return true;
        }
        let Some(first) = starts.first().filter(|_| event.shift) else { return false };
        dispatch(picks::pick(state, &picks::between(state.doc(), *first, at)));
        true
    }

    fn handle_double_click(
        &self,
        state: &EditorState,
        pos: usize,
        event: &ClickEvent,
        dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        // While lines are picked, quick taps are taps: they select no words.
        let picking = untracked(is_phone) && !picks::picked(state).is_empty();
        picking && self.handle_click(state, pos, event, dispatch)
    }

    fn handle_triple_click(
        &self,
        state: &EditorState,
        pos: usize,
        event: &ClickEvent,
        dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        self.handle_double_click(state, pos, event, dispatch)
    }
}

/// The start of the innermost block around `pos`.
pub(crate) fn block_at(state: &EditorState, pos: usize) -> Option<usize> {
    let at = state.doc().resolve(pos).ok()?;
    let depth = (1..=at.depth).rev().find(|d| at.node(*d).ty().name() == "block");
    match depth {
        Some(depth) => Some(at.before(depth)),
        // Between two blocks: the one after.
        None => state.doc().node_at(pos).filter(|n| n.ty().name() == "block").map(|_| pos),
    }
}

/// Does what the plugins ask, while the page is shown.
pub(crate) fn follow(mut asked: UnboundedReceiver<Ask>, pasted: Signal<Option<Pasted>>) {
    spawn(async move {
        while let Some(ask) = asked.next().await {
            match ask {
                Ask::Pasted(link) => pasted.set(Some(link)),
                Ask::Pressed(goal) => open(goal),
            }
        }
    });
}

/// Hears the mouse button come up over the page.
pub(crate) fn released(page: View, paper: Paper) -> View {
    page.on_touch(move |e: &TouchEvent| {
        if e.phase == TouchPhase::End
            && let Some(goal) = paper.pressed.goal.lock().expect("no panic holds this").take()
            && !untracked(is_phone)
            && paper.session.state().selection().empty()
        {
            open(goal);
        }
    })
}
