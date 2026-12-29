//! The objects whose chat tags this person: a red number on their space, a red dot on their line
//! in the sidebar and on their tab, a sound as one comes. Having the chat in front of them takes
//! the mark away.

use std::cell::Cell;
use std::rc::Rc;

use nsh_base::theme;
use nsh_core::platform::Lifecycle;
use nsh_core::prelude::*;
use nsh_core::{TouchEvent, TouchPhase};
use roostr_core::PaneTab;
use roostr_core::nav::{Route, navigate};

use crate::live::{act, computed, later, peek, read};
use crate::motion::{Moves, button};
use crate::shell::{is_phone, make_room};
use crate::sound::{self, Cue};

/// How many objects of a space tag this person.
pub(crate) fn count(space: &str) -> Memo<usize> {
    let space = space.to_owned();
    computed(move || read(|s| s.store.tags_in(&space).count()))
}

pub(crate) fn said(count: usize) -> String {
    if count == 1 { "1 tag".to_owned() } else { format!("{count} tags") }
}

/// The number on a space, `size` points tall; nothing for none. A press opens the newest.
pub(crate) fn number(space: String, size: f32) -> impl IntoElement {
    let count = count(&space);
    when(move || count.get() > 0, move || {
        let space = space.clone();
        // A finger needs more than what is drawn.
        let around = px(if crate::shell::touch() { 11.0 } else { 2.0 });
        button()
            .h(px(size))
            .min_w(px(size))
            .px(px(size / 4.0))
            .items_center()
            .justify_center()
            .rounded(px(size / 2.0))
            .bg(|| theme().destructive)
            .hit_slop(EdgeInsets { top: around, right: around, bottom: around, left: around })
            .gives()
            .accessibility_label(move || Some(SharedString::from(said(count.get()))))
            .on_press(move || open(&space))
            .child(
                text(move || SharedString::from(crate::chat::badge(count.get())))
                    .text_size(px(size * 0.65))
                    .font_weight(FontWeight::BOLD)
                    .text_color(white()),
            )
    })
}

/// The dot on the line of the object `id`, while it tags this person.
pub(crate) fn dot(id: &str) -> impl IntoElement + use<> {
    let id = id.to_owned();
    dot_of(move || Some(id.clone()))
}

/// The dot of whichever object `id` says is shown there.
pub(crate) fn dot_of(id: impl Fn() -> Option<String> + 'static) -> impl IntoElement {
    let tagged = computed(move || id().is_some_and(|id| read(|s| s.store.is_tagged(&id))));
    when(move || tagged.get(), || mark("Tags you"))
}

pub(crate) fn mark(said: &'static str) -> View {
    view().size(px(8.0)).flex_shrink(0.0).rounded(px(4.0)).bg(|| theme().destructive).label(said)
}

/// Opens the object of `space` that tagged this person last, with its chat.
fn open(space: &str) {
    let Some(id) = peek(|s| s.store.tags_in(space).next().map(|t| t.id.clone())) else { return };
    sound::play(Cue::Go);
    let phone = untracked(is_phone);
    act(|s| {
        // An agent's space isn't known to the navigator.
        s.nav.use_space(space, &mut s.ui);
        if phone {
            navigate(Route::Chat(id), s);
        } else {
            s.pane.set_open(PaneTab::Chat, true, &mut s.ui);
            navigate(Route::Object(id), s);
        }
    });
    if !phone {
        make_room();
    }
}

/// Counts the presses and keys that may mean a tag was seen.
#[derive(Clone, Default)]
struct Touched(u64);

/// The person pressed something or typed.
pub(crate) fn touched() {
    if peek(|s| !s.store.tags.is_empty()) {
        global::<Touched>().update(|t| t.0 += 1);
    }
}

/// `window`, all that the app shows, noticing that the person is there.
pub(crate) fn noticing(window: View) -> View {
    window
        .on_touch(|e: &TouchEvent| {
            if e.phase == TouchPhase::Start {
                touched();
            }
        })
        .on_key_down(|_: &KeyEvent| touched())
}

/// Takes the mark off the object `id` while its chat, which is being made, is in front of the
/// person: as it opens, as the window gets the focus, and as they press or type something. A tag
/// that comes while the chat is open waits for one of these.
pub(crate) fn seen_with(id: &str) {
    let (id, of, on) = (id.to_owned(), id.to_owned(), id.to_owned());
    // A phone keeps the chats under the page shown.
    let seen = computed(move || {
        lifecycle() == Lifecycle::Active
            && read(|s| s.nav.route().object_id() == Some(of.as_str()) && s.store.object(&of).is_some())
    });
    // With nothing focused, no view hears what is typed. This takes the key, so only while needed.
    let waits = computed(move || seen.get() && read(|s| s.store.is_tagged(&on)));
    effect(move || {
        if waits.get() {
            on_key_char(KeyOptions::default(), |_| touched());
        }
    });
    effect(move || {
        global::<Touched>().with(|_| ());
        if seen.get() && peek(|s| s.store.is_tagged(&id)) {
            let id = id.clone();
            later(move |s| s.store.read_tag(&id));
        }
    });
}

/// Sounds as a new tag comes.
pub(crate) fn sounds() {
    let arrived = computed(|| read(|s| s.store.tags_arrived));
    let heard = Rc::new(Cell::new(arrived.get_untracked()));
    effect(move || {
        let now = arrived.get();
        if now > heard.replace(now) {
            untracked(|| sound::play(Cue::Reply));
        }
    });
}
