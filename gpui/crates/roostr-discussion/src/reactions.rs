//! Emoji reactions on chat messages (iMessage / Discord style). A reaction is a chat line
//! (`chat_post` with `reaction`, meta `kind` "reaction") that [`crate::chat`] folds onto the
//! message it answers; the harness wakes an agent for each. Holding a message (touch), a
//! right click or the row's 🙂 button opens the reaction bar: the space's Reaction objects'
//! emoji first, then the ones you used last, then [`DEFAULTS`].

use std::time::Duration;

use roostr_core::State;
use roostr_rt::Task;

pub(crate) use roostr_chat::reactions::*;

use crate::chat::{ChatMessage, DISCUSSION};
use crate::discussion::{Disc, with};

/// A finger held still this long on a message opens its bar (the platform's long press).
pub(crate) const HOLD: Duration = Duration::from_millis(500);
/// How far (points) the list may move under a held finger before the hold is a pan.
const HOLD_SLOP: f32 = 8.;

/// Where the reaction bar opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BarAt {
    /// A held message: above its row's start.
    Row,
    /// The row's 🙂 button: above its row's end, by the button.
    Button,
    /// A right click, at this window point.
    Point(f32, f32),
}

/// The reaction bar open on a message; `picker` shows the full emoji picker instead.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReactBar {
    pub message_id: String,
    pub at: BarAt,
    pub picker: bool,
}

/// A finger down on a message: where the message list was drawn then, and the timer that
/// opens the bar.
pub(crate) struct Hold {
    message_id: String,
    list_y: f32,
    _timer: Task<()>,
}



/// A touch screen: holding a message opens its bar (a mouse right-clicks it).
#[cfg(not(test))]
pub(crate) fn touch_screen(_: &State) -> bool {
    roostr_core::layout::is_touch()
}

/// Tests stand in for a touch screen with [`TouchScreen`] in the state.
#[cfg(test)]
pub(crate) fn touch_screen(s: &State) -> bool {
    s.get::<TouchScreen>().is_some()
}

#[cfg(test)]
pub(crate) struct TouchScreen;





impl Disc {
    /// Reactions go on the human thread's lines (not exchanges, not read-only history), once
    /// you are known.
    pub(crate) fn can_react(&self) -> bool {
        !self.read_only && !self.is_exchange && !self.me.is_empty()
    }

    /// You reacted to message `message_id` with `emoji` (as shown, pending ones included).
    pub(crate) fn reacted(&self, message_id: &str, emoji: &str) -> bool {
        self.message(message_id).is_some_and(|m| {
            m.reactions
                .iter()
                .any(|r| r.emoji == emoji && r.authors.contains(&self.me))
        })
    }

    pub(crate) fn open_react_bar(&mut self, message_id: &str, at: BarAt, s: &mut State) {
        self.hold = None;
        // A line still sending has no id to react to yet.
        if !self.can_react() || self.outgoing.as_ref().is_some_and(|o| o.id == message_id) {
            return;
        }
        self.react_bar = Some(ReactBar {
            message_id: message_id.to_string(),
            at,
            picker: false,
        });
        load_space_reactions(s);
    }

    pub(crate) fn close_react_bar(&mut self) {
        self.react_bar = None;
    }

    /// Puts your `emoji` on message `message_id`, or takes it back when it is there: shown at
    /// once, posted as a reaction line.
    pub(crate) fn toggle_reaction(&mut self, message_id: &str, emoji: &str, s: &mut State) {
        if !self.can_react() || emoji.is_empty() || self.message(message_id).is_none() {
            return;
        }
        let removed = self.reacted(message_id, emoji);
        if !removed {
            remember(s, emoji);
        }
        let pending = PendingReaction {
            message_id: message_id.to_string(),
            emoji: emoji.to_string(),
            removed,
        };
        self.pending_reactions
            .retain(|p| !(p.message_id == message_id && p.emoji == emoji));
        self.pending_reactions.push(pending.clone());
        let thread = if self.thread_id == DISCUSSION {
            ""
        } else {
            self.thread_id.as_str()
        };
        let task =
            roostr_core::api::chat::react(&self.object_id, thread, message_id, emoji, removed, s);
        self.derive(s);
        let key = self.key.clone();
        s.rt.spawn(async move |cx| {
            let result = task.await;
            cx.update(|s| {
                with(s, &key, |d, s| {
                    if let Err(error) = result {
                        // Not sent: the chip goes back to what the object says.
                        d.pending_reactions.retain(|p| *p != pending);
                        d.send_error = error.to_string();
                        d.derive(s);
                    }
                })
            });
        })
        .detach();
    }

    /// Shows your pending reactions on `messages`; each goes once the object carries it.
    pub(crate) fn show_pending_reactions(&mut self, messages: &mut [ChatMessage]) {
        show_pending(&mut self.pending_reactions, messages, &self.me);
    }

    /// A finger went down on message `message_id`: held still for [`HOLD`] it opens the bar.
    pub(crate) fn hold_start(&mut self, message_id: &str, s: &mut State) {
        if !self.can_react() || self.react_bar.is_some() {
            return;
        }
        let timer = s.rt.timer(HOLD);
        let (key, id) = (self.key.clone(), message_id.to_string());
        let task = s.rt.spawn(async move |cx| {
            timer.await;
            cx.update(|s| {
                with(s, &key, |d, s| d.held(&id, s));
            });
        });
        self.hold = Some(Hold {
            message_id: message_id.to_string(),
            list_y: self.list_rect.get()[1],
            _timer: task,
        });
    }

    /// The finger left message `message_id` (lifted, or the press ended) before the hold.
    pub(crate) fn hold_end(&mut self, message_id: &str) {
        if self
            .hold
            .as_ref()
            .is_some_and(|h| h.message_id == message_id)
        {
            self.hold = None;
        }
    }

    /// The hold's time passed: the bar opens unless the list moved under the finger (a pan).
    fn held(&mut self, message_id: &str, s: &mut State) {
        let Some(hold) = self.hold.take() else {
            return;
        };
        let still = (self.list_rect.get()[1] - hold.list_y).abs() <= HOLD_SLOP;
        if hold.message_id == message_id && still {
            self.open_react_bar(message_id, BarAt::Row, s);
        }
    }
}
