//! An object's chat: its messages, the agents at work on an answer, and the composer. An
//! exchange with other objects opens in its place, as a thread of its own.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nsh_base::text_view::text_view;
use nsh_base::{MarkdownOptions, TextViewLinkPressEvent, theme};
use nsh_core::prelude::*;
use roostr_chat::chat::{ChatMessage, DISCUSSION, chat_messages, object_chat_messages};
use roostr_chat::compose::{initials_of, origin_label};
use roostr_chat::exchange::{self, Standing, Thread};
use roostr_chat::live::{self, Entry, LiveRuns, Run, Thought};
use roostr_chat::presence::{AgentPresence, StatusBody, presence_belongs, presence_failure};
use roostr_chat::reactions::{self, PendingReaction, show_pending};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, object_icon};
use roostr_core::store::ObjectSlot;
use roostr_core::types::{AgentMessage, Object};
use roostr_core::{State, StoreEvent, api, guest_agents};

use crate::motion::{button, Met, Moves, arrow, dots, grown, pops, risen, unfold};
use crate::composer::composer;
use crate::live::{act, computed, later, peek, read};
use crate::props::{menu_row, plain, popped};
use crate::{files, shell::token};

/// How often this computer's harness is asked what its agents are doing.
const ASK_EVERY: Duration = Duration::from_millis(2500);
/// An addressed agent shows typing this long without an answer.
const ANSWER_WITHIN: i64 = 10 * 60_000;
/// One author's messages this close together share a header.
const TOGETHER: i64 = 5 * 60_000;
const FACE: f32 = 32.0;

/// Agents' live progress reaches the runs the chats show.
pub(crate) fn register(s: &mut State) {
    s.on_store(|s, event| {
        if let StoreEvent::Live(event) = event {
            live::on_event(s, event);
        }
    });
}

/// An object, the same while the store holds the same one.
#[derive(Clone)]
struct Held(Option<Arc<Object>>);

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

/// Which of an object's threads shows: its one chat, or an exchange with other objects.
#[derive(Clone, PartialEq)]
pub(crate) struct Place {
    pub thread: String,
    /// The message an answer is begun to, and the one object that hears it.
    private: Option<(String, String)>,
}

impl Place {
    pub(crate) fn thread(id: impl Into<String>) -> Self {
        Self { thread: id.into(), private: None }
    }
}

/// One thread of an object on screen.
#[derive(Clone)]
pub(crate) struct Chat {
    pub id: Rc<str>,
    pub thread: Rc<str>,
    /// Set to show another thread.
    pub place: Signal<Place>,
    object: Memo<Held>,
    /// What the thread is: the object's one chat, or an exchange and who is in it.
    pub about: Memo<Thread>,
    pub messages: Memo<Vec<ChatMessage>>,
    /// The one object that hears the answer, empty for everyone in the exchange.
    pub private: Signal<String>,
    /// An answer in an exchange that couldn't be sent.
    pub unsent: Rc<RefCell<Option<AgentMessage>>>,
    /// The line on its way to the object, shown until the object has it.
    pub sending: Signal<Option<ChatMessage>>,
    /// Your reactions on their way.
    pending: Signal<Vec<PendingReaction>>,
    /// The agent just addressed, and since when: it shows typing until it answers.
    pub awaited: Signal<Option<(String, i64)>>,
    pub replying: Signal<Option<String>>,
    /// What went wrong last, shown over the composer.
    pub error: Signal<String>,
    presence: Signal<Vec<AgentPresence>>,
    /// This person's own name, which stands out where a line tags them.
    me: Memo<String>,
    /// The lines shown so far.
    met: Met,
}

impl Chat {
    fn open(id: String, at: Place, place: Signal<Place>) -> Self {
        let asked = id.clone();
        later(move |s| {
            s.store.ensure_object(&asked);
            reactions::load_space_reactions(s);
        });
        let id: Rc<str> = id.into();
        let of = id.clone();
        let object = computed(move || Held(read(|s| s.store.object(&of))));
        let sending = signal(None::<ChatMessage>);
        let pending = signal(Vec::<PendingReaction>::new());
        let thread: Rc<str> = at.thread.into();
        let root = thread.clone();
        let messages = computed(move || {
            let Held(Some(object)) = object.get() else { return Vec::new() };
            let mut messages = messages_of(&object, &root);
            let me = read(|s| s.store.author_id().to_owned());
            // A reaction landed is dropped from the list when the next one is made.
            pending.with(|p| show_pending(&mut p.clone(), &mut messages, &me));
            sending.with(|line| {
                if let Some(line) = line.as_ref().filter(|line| !landed(line, &messages)) {
                    messages.push(line.clone());
                }
            });
            messages
        });
        let root = thread.clone();
        let about = computed(move || match object.get() {
            Held(Some(object)) => messages.with(|m| Thread::of(&object, &root, m)),
            Held(None) => Thread::default(),
        });
        let (replying, private) = at.private.unzip();
        Chat {
            id,
            thread,
            place,
            object,
            about,
            messages,
            private: signal(private.unwrap_or_default()),
            unsent: Rc::default(),
            sending,
            pending,
            awaited: signal(None),
            replying: signal(replying),
            error: signal(String::new()),
            presence: signal(Vec::new()),
            me: computed(|| read(|s| s.profile.name().to_owned())),
            met: Met::default(),
        }
    }

    pub(crate) fn object(&self) -> Option<Arc<Object>> {
        self.object.get().0
    }

    /// The thread as the store takes it: its one chat has no name.
    pub(crate) fn thread_id(&self) -> &str {
        if *self.thread == *DISCUSSION { "" } else { &self.thread }
    }

    /// The message an answer in this exchange goes to: the one picked, else the newest.
    pub(crate) fn answers(&self) -> Option<AgentMessage> {
        let picked = self.replying.get();
        self.messages.with(|m| {
            let found = match &picked {
                Some(id) => m.iter().find(|m| m.id == *id),
                None => m.iter().rev().find(|m| m.mailbox.is_some()),
            };
            found.and_then(|m| m.mailbox.as_ref()).map(|e| e.message.clone())
        })
    }

    /// Begins an answer to `message` that only its sender hears, in its exchange.
    fn answer_privately(&self, message: &ChatMessage) {
        let Some(entry) = &message.mailbox else { return };
        let Some(to) = exchange::private_to(&entry.message, &self.id).map(str::to_owned) else { return };
        if entry.thread_id == *self.thread {
            self.replying.set(Some(message.id.clone()));
            self.private.set(to);
        } else {
            self.place.set(Place { thread: entry.thread_id.clone(), private: Some((message.id.clone(), to)) });
        }
    }

    /// Puts your `emoji` on a message, or takes it back.
    fn react(&self, message: &str, emoji: &str) {
        let me = peek(|s| s.store.author_id().to_owned());
        let removed = self.messages.with_untracked(|m| {
            m.iter().filter(|m| m.id == message).flat_map(|m| &m.reactions).any(|r| r.emoji == emoji && r.authors.contains(&me))
        });
        let mine = PendingReaction { message_id: message.to_owned(), emoji: emoji.to_owned(), removed };
        self.pending.update(|p| {
            p.retain(|p| p.message_id != mine.message_id || p.emoji != mine.emoji);
            p.push(mine.clone());
        });
        let sent = act(|s| {
            if !removed {
                reactions::remember(s, emoji);
            }
            api::chat::react(&self.id, "", message, emoji, removed, s)
        });
        let chat = self.clone();
        spawn(async move {
            if let Err(error) = sent.await {
                chat.pending.update(|p| p.retain(|p| *p != mine));
                chat.error.set(error.to_string());
            }
        });
    }
}

fn messages_of(object: &Object, thread: &str) -> Vec<ChatMessage> {
    match thread {
        DISCUSSION => object_chat_messages(object),
        exchange => chat_messages(object, exchange),
    }
}

/// How many messages the chat of the object `id` shows, as the object is loaded so far.
pub(crate) fn count(id: &str) -> Memo<usize> {
    let id = id.to_owned();
    let object = computed(move || Held(read(|s| s.store.object(&id))));
    computed(move || object.with(|o| o.0.as_ref().map_or(0, |o| object_chat_messages(o).len())))
}

/// The count on a button that opens a chat: nothing for none, `99+` past that.
pub(crate) fn badge(count: usize) -> String {
    match count {
        0 => String::new(),
        1..=99 => count.to_string(),
        _ => "99+".to_owned(),
    }
}

/// Whether the object `id` is a chat: its page is its chat.
pub(crate) fn is_chat(id: &str, s: &State) -> bool {
    let kind = s.store.summary(id).map(|o| o.type_key.as_str());
    kind == Some("chat") || s.store.object(id).is_some_and(|o| o.type_key == "chat")
}

/// The name over a chat that fills the screen: the object's icon and name, and how many
/// messages it has.
pub(crate) fn heading(id: String) -> impl IntoElement {
    let count = count(&id);
    let head = computed(move || read(|s| crate::shell::listed(&id, s)));
    view()
        .items_center()
        .max_w(relative(1.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .max_w(relative(1.0))
                .child(crate::shell::icon(move || head.get(), 16.0))
                .child(
                    text(move || SharedString::from(head.with(|h| h.1.clone())))
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                ),
        )
        .child(quiet(move || match count.get() {
            1 => SharedString::from("1 message"),
            n => SharedString::from(format!("{n} messages")),
        }))
}

/// An object's chat filling the page (`/app/chat/<id>`); its name goes to the object.
pub(crate) fn chat_page(id: String) -> impl IntoElement {
    let open = id.clone();
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(
            button()
                .accessibility_label("Open its page")
                .tooltip(crate::tips::tip("Open its page"))
                .self_center()
                .max_w(relative(1.0))
                .px(px(12.0))
                .py(px(8.0))
                .on_press(move || follow(&format!("/app/object/{open}")))
                .child(heading(id.clone())),
        )
        .child(chat(id))
}

/// Whether the object has the line that was sent.
fn landed(line: &ChatMessage, messages: &[ChatMessage]) -> bool {
    messages.iter().any(|m| {
        m.author == line.author && m.text == line.text && m.files == line.files && m.ts >= line.ts - 5_000
    })
}

pub(crate) fn chat(id: String) -> impl IntoElement {
    let place = signal(Place::thread(DISCUSSION));
    view().flex_1().min_h(px(0.0)).child(dynamic(move || {
        let at = place.get();
        let id = id.clone();
        Some(untracked(move || {
            let chat = Chat::open(id, at, place);
            if *chat.thread == *DISCUSSION {
                ask_harness(&chat);
                crate::tags::seen_with(&chat.id);
            }
            thread(chat, "Write a comment…", view())
        }))
    }))
}

/// A chat this app answers itself, with `between` its messages and the composer, whose empty
/// field says `asks`.
pub(crate) fn chat_over(id: String, asks: &'static str, between: impl IntoElement) -> impl IntoElement {
    let place = signal(Place::thread(DISCUSSION));
    thread(Chat::open(id, Place::thread(DISCUSSION), place), asks, between)
}

fn thread(chat: Chat, asks: &'static str, between: impl IntoElement) -> impl IntoElement {
    finish_runs(&chat);
    let messages = chat.messages;
    let rows = chat.clone();
    let opened = signal(HashSet::<String>::new());
    let (met, held) = (chat.met.clone(), chat.object);
    effect(move || {
        // Whatever comes after what it opened with is new.
        if held.with(|o| o.0.is_some()) {
            met.with(messages.with(|m| m.iter().flat_map(|m| m.reactions.iter().map(|r| chip_id(m, &r.emoji)).chain([m.id.clone()])).collect::<Vec<_>>()));
        }
    });
    let drop = chat.clone();
    let attached = signal(Vec::new());
    let about = chat.about;
    view()
        .flex_1()
        .min_h(px(0.0))
        .on_file_drop(move |dropped: &FileDropEvent| match about.with_untracked(|a| a.exchange) {
            true => drop.error.set("An exchange carries words only: put the file on a page and link it with !".to_owned()),
            false => files::dropped(dropped, &drop, attached),
        })
        .child(over(&chat))
        .child(
            // One selection over all of it, as on a web page.
            view().selectable(true).flex_1().min_h(px(0.0)).child(list(move || messages.with(Vec::len) + 1, move |at| {
                let chat = rows.clone();
                dynamic(move || {
                    let chat = chat.clone();
                    let at = at.index();
                    let last = computed(move || at >= messages.with(Vec::len));
                    if last.get() { at_work(chat).into_element() } else { row(chat, at, opened).into_element() }
                })
            }).keyboard_taps(KeyboardTaps::Handled)
            .keys(move || {
                let ids = messages.with(|m| m.iter().map(|m| m.id.clone()).collect::<Vec<_>>());
                ids.into_iter().chain(["at work".to_owned()]).collect::<Vec<_>>()
            })
            .alignment(ListAlignment::Bottom)
            .estimated_item_size(px(72.0))
            .flex_1()),
        )
        .child(between)
        .child(when(move || about.with(|a| !a.read_only), move || composer(chat.clone(), asks, attached)))
}

/// What is over the messages: an exchange's name, who is in it and why it can't be answered;
/// over the one chat, the way to its exchanges.
fn over(chat: &Chat) -> impl IntoElement {
    let (about, place) = (chat.about, chat.place);
    let main = *chat.thread == *DISCUSSION;
    let (here, members) = (chat.clone(), chat.clone());
    let back = || {
        view()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                button()
                    .accessibility_label("Back to the chat")
                    .tooltip(crate::tips::tip("Back to the chat"))
                    .px(px(4.0))
                    .on_press(move || place.set(Place::thread(DISCUSSION)))
                    .child(text("‹").text_size(px(20.0)).text_color(|| theme().primary)),
            )
            .child(
                plain(move || SharedString::from(about.with(|a| a.title.clone())))
                    .font_weight(FontWeight::SEMIBOLD)
                    .number_of_lines(1)
                    .flex_1(),
            )
    };
    let why = move || {
        SharedString::from(about.with(|a| match (a.legacy, a.exchange && a.closed) {
            (true, _) => "An old exchange, only to read.",
            (_, true) => "This exchange is closed.",
            _ => "",
        }))
    };
    view()
        .px(px(14.0))
        .gap(px(4.0))
        .child(if main { exchanges(here).into_element() } else { back().into_element() })
        .child(when(move || about.with(|a| a.exchange), move || in_it(members.clone())))
        .child(when(move || about.with(|a| a.legacy || a.exchange && a.closed), move || quiet(why)))
}

/// Who is in an exchange, each the way to their object.
fn in_it(chat: Chat) -> impl IntoElement {
    dynamic(move || {
        let about = chat.about.get();
        let object = chat.object();
        let names: Vec<(String, String)> = read(|s| match about.members.is_empty() {
            true => about.participants.iter().map(|p| (p.clone(), who(p, object.as_deref(), s))).collect(),
            false => {
                let named = |m| exchange::member_name(m, object.as_deref(), &s.store);
                about.members.iter().map(|m| (m.object_id.clone(), named(m))).collect()
            }
        });
        let links = names.into_iter().map(|(id, name)| {
            button()
                .on_press(move || follow(&format!("/app/object/{id}")))
                .child(text(name).text_size(px(11.0)).text_color(|| theme().primary))
                .into_element()
        });
        let row = view().flex_row().flex_wrap().gap(px(8.0)).child(quiet("With"));
        Some(row.child(links.collect::<Vec<_>>()))
    })
}

/// The way from the object's chat to its exchanges, where it has any.
fn exchanges(chat: Chat) -> impl IntoElement {
    let (object, place) = (chat.object, chat.place);
    let found = computed(move || {
        let Held(Some(object)) = object.get() else { return Vec::new() };
        let named = |id: String| (Thread::of(&object, &id, &chat_messages(&object, &id)).title, id);
        exchange::exchanges(&object).into_iter().map(named).collect::<Vec<_>>()
    });
    when(move || found.with(|f| !f.is_empty()), move || {
        let label = move || match found.with(Vec::len) {
            1 => SharedString::from("↔ 1 exchange with other objects"),
            n => SharedString::from(format!("↔ {n} exchanges with other objects")),
        };
        popped(signal(false), quiet(label), move || {
            let rows = found.get().into_iter().map(|(title, id)| {
                let id = id.clone();
                menu_row(move || place.set(Place::thread(id.clone())))
                    .child(plain(title).number_of_lines(1))
                    .into_element()
            });
            view().child(rows.collect::<Vec<_>>())
        })
    })
}

/// A run whose answer is in the chat is over, also when its end was never heard.
fn finish_runs(chat: &Chat) {
    let (id, messages) = (chat.id.clone(), chat.messages);
    effect(move || {
        messages.with(|_| ());
        let id = id.clone();
        if peek(|s| s.get::<LiveRuns>().is_some_and(|r| r.shown(&id, DISCUSSION).next().is_some())) {
            spawn(async move {
                let messages = messages.get_untracked();
                act(|s| s.slot::<LiveRuns>().end_replied(&id, &messages));
            });
        }
    });
}

/// Who wrote it: an agent or a person by name, "You" when it is us.
pub(crate) fn who(author: &str, object: Option<&Object>, s: &State) -> String {
    let named = |name: &str, none: &str| if name.is_empty() { none } else { name }.to_owned();
    if author == s.store.author_id() {
        return "You".to_owned();
    }
    if author == "scheduler" {
        return "Scheduler".to_owned();
    }
    if let Some(agent) = s.store.agent(author) {
        return named(&agent.name, "Agent");
    }
    if let Some(object) = object.filter(|o| o.id == author || guest_agents(&o.fields).iter().any(|a| a == author)) {
        return if object.id == author { named(object.name(), "Agent") } else { "Agent".to_owned() };
    }
    match s.store.summary(author) {
        Some(person) => named(&person.name, "Untitled"),
        None => author.chars().take(6).collect(),
    }
}

/// An author's steady colour: their chat colour, else one from their id.
pub(crate) fn ink(author: &str, s: &State) -> AdaptiveColor {
    let base = hue_of(author, s);
    let of = |l| hsla(base.h, base.s.max(0.45), l, 1.0);
    AdaptiveColor::new(of(0.36), of(0.74))
}

/// [`ink`] as a solid ground that dark text reads on, light or dark the page.
fn badge_color(author: &str, s: &State) -> Hsla {
    let base = hue_of(author, s);
    hsla(base.h, base.s.max(0.45), 0.74, 1.0)
}

fn hue_of(author: &str, s: &State) -> Hsla {
    let chosen = if author == s.store.author_id() {
        s.store.chat_color.clone()
    } else {
        s.store.agent(author).map(|a| a.chat_color.clone()).unwrap_or_default()
    };
    let hue = author.encode_utf16().fold(0u32, |h, c| (h * 31 + u32::from(c)) % 360);
    match roostr_core::color::normalize_hex(&chosen).and_then(|h| u32::from_str_radix(&h[1..], 16).ok()) {
        Some(n) => rgb(n).to_hsla(),
        None => hsla(hue as f32 / 360.0, 0.45, 0.35, 1.0),
    }
}

/// The author's picture, emoji, or letters on their colour.
fn face(author: &str, object: Option<&Object>, s: &State) -> impl IntoElement {
    let icon = match (s.store.agent(author), s.store.summary(author)) {
        (Some(agent), _) => object_icon(&s.store, &agent.icon, "agent", &agent.channel),
        (None, Some(person)) => person.icon.clone(),
        _ => object.filter(|o| o.id == author).map(|o| o.field_str("iconEmoji").to_owned()).unwrap_or_default(),
    };
    let round = view().size(px(FACE)).flex_shrink(0.0).rounded(px(FACE * 0.4)).items_center().justify_center().overflow_hidden();
    if is_image_icon(&icon) {
        return round.child(image(icon).size(px(FACE)));
    }
    if !icon.is_empty() {
        return round.child(text(icon).text_size(px(FACE * 0.75)));
    }
    let color = ink(author, s);
    let letters = initials_of(&who(author, object, s));
    round
        .bg(move || color.opacity(0.25))
        .child(text(letters).text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(move || color))
}

/// `9:41 AM`, with the date before it when not today.
fn when_sent(ts: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(ts) else { return String::new() };
    let at = at.with_timezone(&chrono::Local);
    let time = at.format("%-I:%M %p").to_string();
    if at.date_naive() == chrono::Local::now().date_naive() { time } else { format!("{}, {time}", at.format("%b %-d")) }
}

/// Opens what a message links: an object here, anything else outside.
fn follow(link: &str) {
    match link.strip_prefix("/app/") {
        Some(_) => {
            let route = Route::parse(link);
            act(|s| navigate(route, s));
        }
        None => {
            let _ = open_url(link.to_owned());
        }
    }
}

/// `text` with every agent it names linked to that agent, and `me`, this person, marked in their
/// colour. They are found as the harness finds them (`tagsPerson`): in any case, by the whole name
/// or a person's first, the longest name first.
fn with_mentions(text: &str, me: &str, s: &State) -> String {
    if !text.contains('@') {
        return text.to_owned();
    }
    let agents = s.store.agents.iter().map(|a| (a.name.as_str(), Some(a.id.as_str())));
    let person = [me.trim(), me.split_whitespace().next().unwrap_or_default()];
    let mut names: Vec<_> = agents.chain(person.map(|name| (name, None))).filter(|(name, _)| !name.is_empty()).collect();
    names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find(['@', '`']) {
        let before = rest[..at].chars().next_back().or_else(|| out.chars().next_back());
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // Names in code are left as written.
        if rest.starts_with('`') {
            let code = code_at(rest);
            out.push_str(&rest[..code]);
            rest = &rest[code..];
            continue;
        }
        let hit = names.iter().find(|(name, _)| {
            let end = 1 + name.len();
            !before.is_some_and(char::is_alphanumeric)
                && rest.get(1..end).is_some_and(|said| said.eq_ignore_ascii_case(name))
                && !rest[end..].starts_with(|c: char| c.is_alphanumeric())
        });
        let end = hit.map_or(1, |(name, _)| 1 + name.len());
        let said = &rest[..end];
        match hit {
            Some((_, Some(id))) => out.push_str(&format!("[{said}](/app/object/{id})")),
            Some((_, None)) => {
                let said = said.replace('&', "&amp;").replace('<', "&lt;");
                out.push_str(&format!("<mark color=\"{}\"><b>{said}</b></mark>", badge_color(s.store.author_id(), s).to_hex()));
            }
            None => out.push_str(said),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// How long the code is that `text` starts with, its backticks included; those alone when none close it.
fn code_at(text: &str) -> usize {
    let ticks = |t: &str| t.len() - t.trim_start_matches('`').len();
    let open = ticks(text);
    let mut at = open;
    while let Some(next) = text[at..].find('`') {
        at += next;
        let run = ticks(&text[at..]);
        at += run;
        if run == open {
            return at;
        }
    }
    open
}

fn markdown(source: impl Fn() -> String + 'static, streaming: bool) -> impl IntoElement {
    text_view()
        .markdown(move || SharedString::from(source()))
        .options(MarkdownOptions { streaming, ..Default::default() })
        .selectable(true)
        .on_link_press(|e: &TextViewLinkPressEvent| follow(&e.url))
}

pub(crate) fn quiet(line: impl IntoReactive<SharedString>) -> Text {
    text(line).text_size(px(11.0)).text_color(|| theme().muted_foreground)
}

fn row(chat: Chat, at: usize, opened: Signal<HashSet<String>>) -> impl IntoElement {
    let messages = chat.messages;
    let shown = computed(move || messages.with(|m| m.get(at).cloned()));
    let leads = computed(move || {
        messages.with(|m| match (at.checked_sub(1).and_then(|i| m.get(i)), m.get(at)) {
            (Some(prev), Some(m)) => {
                prev.author != m.author || prev.thought.is_some() || (m.ts - prev.ts).abs() >= TOGETHER
            }
            _ => true,
        })
    });
    dynamic(move || {
        let (chat, m, leads, me) = (chat.clone(), shown.get()?, leads.get(), chat.me.get());
        Some(untracked(move || message(chat, m, leads, &me, opened)))
    })
}

fn message(chat: Chat, m: ChatMessage, leads: bool, me: &str, opened: Signal<HashSet<String>>) -> impl IntoElement + use<> {
    let object = chat.object();
    let on_its_way = chat.sending.with(|line| line.as_ref().is_some_and(|line| line.id == m.id));
    let (name, color, links, origin, body) = peek(|s| {
        let name = who(&m.author, object.as_deref(), s);
        let links = s.store.agent(&m.author).is_some() || s.store.summary(&m.author).is_some();
        let origin = origin_label(&m.origin, &chat.id, &s.store);
        (name, ink(&m.author, s), links, origin, with_mentions(&m.text, me, s))
    });
    // The object a line came from leads it.
    let body = match origin {
        Some(name) => format!("[{}](/app/object/{})\n\n{body}", name.replace(['[', ']'], ""), m.origin),
        None => body,
    };
    let yours = peek(|s| s.store.author_id() == m.author);
    let since = chat.met.since(&m.id, yours, on_its_way, live::now_ms());
    // Just met.
    if since == Some(0) && !yours && m.thought.is_none() {
        crate::sound::play(crate::sound::Cue::Reply);
    }
    let time = if on_its_way { "Sending…".to_owned() } else { when_sent(m.ts) };
    let author = m.author.clone();
    let head = leads.then(|| {
        let name = text(name).text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(move || color);
        let name = if links {
            button().on_press(move || follow(&format!("/app/object/{author}"))).child(name).into_element()
        } else {
            name.into_element()
        };
        view().flex_row().items_end().gap(px(8.0)).child(name).child(quiet(time))
    });
    let lead = match leads {
        true => peek(|s| face(&m.author, object.as_deref(), s).into_element()),
        false => view().w(px(FACE)).into_element(),
    };
    let pictures: Vec<AnyElement> = m.files.iter().map(|id| files::shown(id).into_element()).collect();
    let menu = signal(false);
    let (sent, id) = (!on_its_way, m.id.clone());
    match since {
        Some(since) => risen(view(), since),
        None => view(),
    }
        .group()
        .flex_row()
        .items_start()
        .gap(px(10.0))
        .px(px(14.0))
        .pt(px(if leads { 14.0 } else { 2.0 }))
        .pb(px(2.0))
        .on_context_menu(move |_: &ContextMenuEvent| menu.set(sent))
        .child(lead)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(3.0))
                .child(head)
                .child(m.thought.clone().map(|t| record(id.clone(), t, opened)))
                .child((!body.trim().is_empty()).then(|| markdown(move || body.clone(), false)))
                .child((!pictures.is_empty()).then(|| view().flex_row().flex_wrap().gap(px(8.0)).pt(px(4.0)).child(pictures)))
                .child(chips(&chat, &m))
                .child(delivery(&chat, &m)),
        )
        .child(sent.then(|| actions(chat, m, menu)))
}

fn chip_id(m: &ChatMessage, emoji: &str) -> String {
    format!("{} {emoji}", m.id)
}

/// The reactions under a message; a press puts yours on or takes it back.
fn chips(chat: &Chat, m: &ChatMessage) -> Option<impl IntoElement + use<>> {
    let me = peek(|s| s.store.author_id().to_owned());
    let chips: Vec<AnyElement> = m
        .reactions
        .iter()
        .map(|r| {
            let mine = r.authors.contains(&me);
            let (chat, id, emoji) = (chat.clone(), m.id.clone(), r.emoji.clone());
            let names = peek(|s| r.authors.iter().map(|a| who(a, None, s)).collect::<Vec<_>>().join(", "));
            let since = chat.met.since(&chip_id(m, &r.emoji), false, false, live::now_ms());
            let chip = button()
                .flex_row()
                .gap(px(4.0))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(move || if mine { theme().primary } else { theme().border })
                .bg(move || if mine { theme().primary.opacity(0.15) } else { theme().card })
                .gives()
                .accessibility_label(format!("{emoji} from {names}"))
                .tooltip(crate::tips::says(move || names.clone()))
                .on_press(move || chat.react(&id, &emoji))
                .child(text(r.emoji.clone()).text_size(px(12.0)))
                .child(quiet(r.authors.len().to_string()));
            pops(view().child(chip), since).into_element()
        })
        .collect();
    (!chips.is_empty()).then(|| view().flex_row().flex_wrap().gap(px(4.0)).pt(px(3.0)).child(chips))
}

/// What a message offers: under the pointer, or on a touch screen always, as nothing hovers
/// there. The first button and a right click open all of it.
fn actions(chat: Chat, m: ChatMessage, open: Signal<bool>) -> impl IntoElement {
    let anchor = element_ref();
    let touch = untracked(crate::shell::touch);
    // Reactions are lines of the object's one chat.
    let reacts = chat.about.with_untracked(|a| !a.exchange && !a.read_only);
    let answers = chat.about.with_untracked(|a| !a.read_only);
    let small = |label: &'static str, name: &'static str| {
        button()
            .size(px(24.0))
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .hover(|s| s.bg(|| theme().accent))
            .gives()
            .accessibility_label(name)
            .tooltip(crate::tips::tip(name))
            .child(text(label).text_size(px(13.0)).text_color(|| theme().muted_foreground))
    };
    let more = move || open.set(!open.get_untracked());
    let offered = {
        let (anchor, chat, m) = (anchor.clone(), chat.clone(), Rc::new(m.clone()));
        when(open, move || all_actions(&chat, &m, reacts, answers, open, &anchor))
    };
    if touch {
        return view().element_ref(&anchor).child(small("⋯", "More").on_press(more)).child(offered).into_element();
    }
    let first = if reacts { small("🙂", "Add reaction") } else { small("⋯", "More") };
    view()
        .element_ref(&anchor)
        .absolute()
        .top(px(-2.0))
        .right(px(12.0))
        .flex_row()
        .rounded(px(8.0))
        .bg(|| theme().popover)
        .border_1()
        .border_color(|| theme().border)
        .opacity(move || if open.get() { 1.0_f32 } else { 0.0 })
        .group_hover(|s| s.opacity(1.0))
        .child(first.on_press(more))
        .child(answers.then(|| {
            small("↩", "Reply").on_press(move || {
                chat.private.set(String::new());
                chat.replying.set(Some(m.id.clone()));
            })
        }))
        .child(offered)
        .into_element()
}

/// Everything that can be done with a message.
fn all_actions(chat: &Chat, m: &Rc<ChatMessage>, reacts: bool, answers: bool, open: Signal<bool>, anchor: &ElementRef) -> impl IntoElement + use<> {
    let every = signal(false);
    let react = {
        let (chat, m) = (chat.clone(), m.clone());
        move |emoji: &str| {
            open.set(false);
            chat.react(&m.id, emoji);
        }
    };
    let round = |label: String, sign: String, size: f32| {
        button()
            .size(px(34.0))
            .items_center()
            .justify_center()
            .rounded(px(17.0))
            .hover(|s| s.bg(|| theme().accent))
            .accessibility_label(label.clone())
            .tooltip(crate::tips::says(move || label.clone()))
            .child(text(sign).text_size(px(size)))
    };
    let picked = react.clone();
    let quick = reacts.then(|| {
        let emojis = peek(reactions::quick_emojis).into_iter().map(|emoji| {
            let (react, chosen) = (react.clone(), emoji.clone());
            round(format!("React with {emoji}"), emoji, 19.0).on_press(move || react(&chosen)).into_element()
        });
        let emojis: Vec<AnyElement> = emojis.collect();
        let more = round("More emoji".to_owned(), "＋".to_owned(), 15.0).on_press(move || every.set(true));
        view().flex_row().flex_wrap().child(emojis).child(more)
    });
    let row = |label: &'static str, act: Rc<dyn Fn()>| {
        menu_row(move || {
            open.set(false);
            act();
        })
        .child(plain(label))
    };
    let (reply, private, exchange) = ((chat.clone(), m.clone()), (chat.clone(), m.clone()), chat.place);
    let mail = m.mailbox.as_ref();
    let hears = mail.and_then(|e| exchange::private_to(&e.message, &chat.id)).is_some();
    let elsewhere = mail.map(|e| e.thread_id.clone()).filter(|t| **t != *chat.thread);
    let words = m.text.clone();
    let label = if chat.about.with_untracked(|a| a.exchange) { "Reply to all" } else { "Reply" };
    let rows = view()
        .child(answers.then(|| {
            row(label, Rc::new(move || {
                reply.0.private.set(String::new());
                reply.0.replying.set(Some(reply.1.id.clone()));
            }))
        }))
        .child(hears.then(|| row("Reply privately", Rc::new(move || private.0.answer_privately(&private.1)))))
        .child(elsewhere.map(|thread| row("Open the exchange", Rc::new(move || exchange.set(Place::thread(thread.clone()))))))
        .child((!words.trim().is_empty()).then(|| {
            row("Copy text", Rc::new(move || {
                let _ = set_clipboard_text(words.clone());
            }))
        }));
    let few = Rc::new(RefCell::new(Some((quick.map(IntoElement::into_element), rows.into_element()))));
    overlay()
        .anchor(anchor)
        .placement(Placement::Top)
        .offset(px(6.0))
        .on_press_outside(move |_: &Point<Points>| open.set(false))
        .child(panel().child(dynamic(move || {
            if every.get() {
                let picked = picked.clone();
                return Some(crate::emoji::picker(move |emoji| picked(&emoji)).into_element());
            }
            let (quick, rows) = few.take()?;
            Some(view().gap(px(4.0)).child(quick).child(rows).into_element())
        })))
}

/// How far a line between objects got, and trying again where it failed.
fn delivery(chat: &Chat, m: &ChatMessage) -> Option<impl IntoElement + use<>> {
    let standing = Standing::of(m.mailbox.as_ref()?, &chat.id)?;
    let object = chat.object();
    let line = peek(|s| standing.line(object.as_deref(), &s.store));
    let bad = standing.bad();
    let retry = standing.retry().map(|(stage, to)| {
        let (chat, id, to) = (chat.clone(), m.id.clone(), to.map(str::to_owned));
        button()
            .on_press(move || {
                let again = act(|s| api::mailbox::retry(&chat.id, &id, stage, to.as_deref(), s));
                let error = chat.error;
                spawn(async move {
                    if let Err(why) = again.await {
                        error.set(format!("Not tried again: {why}"));
                    }
                });
            })
            .child(quiet("Retry"))
    });
    let said = text(line)
        .text_size(px(11.0))
        .flex_shrink(1.0)
        .text_color(move || if bad { theme().destructive } else { theme().muted_foreground });
    Some(view().flex_row().flex_wrap().gap(px(8.0)).child(said).child(retry))
}

/// "Thought for 1m 20s · 6 steps": what an answer took, opened by a press.
fn record(id: String, thought: Thought, opened: Signal<HashSet<String>>) -> impl IntoElement {
    let of = id.clone();
    let open = computed(move || opened.with(|o| o.contains(&of)));
    let summary = thought.summary();
    let entries = Rc::new(thought.entries);
    view()
        .gap(px(4.0))
        .child(
            button()
                .flex_row()
                .items_center()
                .on_press(move || {
                    unfold();
                    opened.update(|o| {
                        if !o.remove(&id) {
                            o.insert(id.clone());
                        }
                    });
                })
                .child(quiet(summary))
                .child(arrow(14.0, None, move || open.get())),
        )
        .child(when(open, move || {
            let entries = entries.clone();
            steps(move || entries.to_vec(), false)
        }))
}

/// An agent's thinking and the steps it took, in a box that keeps to its end while it works.
fn steps(entries: impl Fn() -> Vec<Entry> + 'static, working: bool) -> impl IntoElement {
    let entries = computed(entries);
    list(move || entries.with(Vec::len), move |at| {
        let line = move || {
            let shown = entries.with(|e| e.get(at.index()).cloned());
            SharedString::from(match shown {
                Some(Entry::Thinking(prose)) => prose.trim().to_owned(),
                Some(Entry::Step(step)) => format!("🔧 {step}"),
                None => String::new(),
            })
        };
        quiet(line).select_text().line_height(px(17.0)).py(px(2.0))
    }).keyboard_taps(KeyboardTaps::Handled)
    .alignment(if working { ListAlignment::Bottom } else { ListAlignment::Top })
    .estimated_item_size(px(21.0))
    .h(move || px((entries.with(Vec::len) as f32 * 40.0).clamp(24.0, 130.0)))
    .px(px(10.0))
    .py(px(4.0))
    .rounded(px(8.0))
    .border_1()
    .border_color(|| theme().border)
}

/// The end of the chat: what agents are doing about it, or what stopped them.
fn at_work(chat: Chat) -> impl IntoElement {
    let id = chat.id.clone();
    let runs = computed(move || {
        read(|s| {
            let runs = s.get::<LiveRuns>().map(|r| r.shown(&id, DISCUSSION).map(|r| r.id.clone()).collect::<Vec<_>>());
            runs.unwrap_or_default()
        })
    });
    let (here, empty) = (chat.clone(), chat.messages);
    let typing = computed(move || typing(&here));
    let (failing, object, unread) = (chat.clone(), chat.object, chat.id.clone());
    view()
        .pb(px(10.0))
        .child(when(move || empty.with(Vec::is_empty) && object.with(|o| o.0.is_some()), || {
            quiet("No messages yet.").px(px(14.0)).py(px(10.0))
        }))
        .child(each(runs, Clone::clone, move |run, _| running(run.get_untracked())))
        .child(dynamic(move || {
            let agent = typing.get()?;
            Some(peek(|s| {
                let color = ink(&agent, s);
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(14.0))
                    .pt(px(12.0))
                    .child(face(&agent, None, s))
                    .child(text(who(&agent, None, s)).text_size(px(12.0)).text_color(move || color))
                    .child(view().role(AccessibilityRole::Status).label("is typing…").child(dots()))
            }))
        }))
        .child(dynamic(move || {
            let (agent, why, key) = trouble(&failing)?;
            let mend = key.then(|| {
                button()
                    .on_press(move || follow(&format!("/app/object/{agent}")))
                    .child(text("Check its Credentials").text_size(px(12.0)).text_color(|| theme().primary))
            });
            let why = text(why).text_size(px(12.0)).text_color(|| theme().destructive);
            Some(view().px(px(14.0)).pt(px(8.0)).gap(px(4.0)).items_start().child(why).child(mend))
        }))
        .child(dynamic(move || {
            let of = unread.clone();
            let why = computed(move || {
                read(|s| match s.store.object_slot(&of) {
                    Some(ObjectSlot::Failed(why)) => Some(why.clone()),
                    _ => None,
                })
            });
            let (why, id) = (why.get()?, unread.clone());
            let line = text(format!("This chat can't be read: {why}")).text_size(px(12.0)).text_color(|| theme().destructive);
            let again = move || act(|s| s.store.reload_object(&id));
            Some(view().px(px(14.0)).pt(px(8.0)).gap(px(6.0)).child(line).child(crate::settings::quiet("Refresh", again)))
        }))
}

/// The agent about to answer: at work here, or just addressed. One whose progress shows isn't it.
fn typing(chat: &Chat) -> Option<String> {
    let shows = |agent: &str| {
        read(|s| s.get::<LiveRuns>().is_some_and(|r| r.shown(&chat.id, DISCUSSION).any(|r| r.agent == agent)))
    };
    let guests = chat.object().map(|o| guest_agents(&o.fields)).unwrap_or_default();
    let working = chat.presence.with(|p| {
        p.iter().find(|p| p.state == "working" && presence_belongs(p, &chat.id, &guests)).map(|p| p.id.clone())
    });
    let awaited = || {
        let (agent, since) = chat.awaited.get()?;
        let answered = chat.messages.with(|m| m.iter().any(|m| m.author == agent && m.ts >= since));
        let failed = chat.presence.with(|p| p.iter().any(|p| p.id == agent && p.state == "error" && p.ts >= since));
        (!answered && !failed && live::now_ms() - since < ANSWER_WITHIN).then_some(agent)
    };
    working.or_else(awaited).filter(|agent| !shows(agent))
}

/// What stopped an agent of this chat, for a quarter of an hour: which one, the words, and
/// whether it is its key.
fn trouble(chat: &Chat) -> Option<(String, String, bool)> {
    let guests = chat.object().map(|o| guest_agents(&o.fields)).unwrap_or_default();
    chat.presence.with(|p| {
        let recent = |p: &&AgentPresence| p.state == "error" && live::now_ms() - p.ts < 15 * 60_000;
        let failing = p.iter().filter(|p| presence_belongs(p, &chat.id, &guests)).find(recent)?;
        let line = format!("{} hit a problem: {}", failing.name, failing.detail);
        Some((failing.id.clone(), line, failing.about_its_key()))
    })
}

/// An agent's run as it goes: how long, its steps, and its answer as it is written.
fn running(run: String) -> impl IntoElement {
    let id = run.clone();
    let of = move |f: &dyn Fn(&Run) -> String| read(|s| s.get::<LiveRuns>().and_then(|r| r.get(&id)).map(f)).unwrap_or_default();
    let of = Rc::new(of);
    let agent = of(&|r| r.agent.clone());
    let (clock, reply) = (of.clone(), of.clone());
    let elapsed = move || SharedString::from(clock(&|r| format!("Thinking… {}", live::clock(live::now_ms() - r.started))));
    let reply = computed(move || reply(&|r| r.reply.trim().to_owned()));
    let entries = move || read(|s| s.get::<LiveRuns>().and_then(|r| r.get(&run)).map(|r| r.entries.clone())).unwrap_or_default();
    peek(|s| {
        let color = ink(&agent, s);
        view()
            .flex_row()
            .items_start()
            .gap(px(10.0))
            .px(px(14.0))
            .pt(px(14.0))
            .child(face(&agent, None, s))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(4.0))
                    .child(text(who(&agent, None, s)).text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(move || color))
                    .child(quiet(elapsed))
                    .child(steps(entries, true))
                    .child(when(move || reply.with(|r| !r.is_empty()), move || markdown(move || reply.get(), true))),
            )
    })
}

/// Asks this computer's harness, where there is one, what its agents are doing.
fn ask_harness(chat: &Chat) {
    let Some(harness) = peek(|s| s.harness.clone()) else { return };
    let (presence, error) = (chat.presence, chat.error);
    spawn(async move {
        let mut unreachable = false;
        loop {
            let harness = harness.clone();
            let asked = peek(|s| s.rt.background(async move { harness.get_json("/agent/status").await }));
            match asked.await {
                Ok(body) => {
                    let agents = serde_json::from_value::<StatusBody>(body).unwrap_or_default().agents.unwrap_or_default();
                    if presence.with_untracked(|p| *p != agents) {
                        presence.set(agents);
                    }
                    unreachable = false;
                }
                // Said once, not at every beat.
                Err(why) if !unreachable => {
                    unreachable = true;
                    presence.set(Vec::new());
                    error.set(presence_failure(&why));
                }
                Err(_) => {}
            }
            timer(ASK_EVERY).await;
        }
    });
}

/// The shapes of the pictures shown so far, so scrolling back doesn't move the messages.
#[derive(Clone, Default)]
struct Shapes(HashMap<String, Signal<Option<(f32, f32)>>>);

/// The room a picture gets in a message: its own shape, within this.
const WIDEST: f32 = 240.0;
const TALLEST: f32 = 320.0;

fn fit((w, h): (f32, f32)) -> (f32, f32) {
    let scale = (WIDEST / w.max(1.0)).min(TALLEST / h.max(1.0)).min(1.0);
    (w * scale, h * scale)
}

/// The picture of the File `id` in a message, in its own shape.
pub(crate) fn picture(id: &str, data: SharedString, name: String) -> impl IntoElement {
    let known = global::<Shapes>().with_untracked(|k| k.0.get(id).copied());
    let shape = known.unwrap_or_else(|| {
        // It outlives what is on screen.
        let shape = Owner::detached().run(|| signal(None));
        global::<Shapes>().update(|k| {
            k.0.insert(id.to_owned(), shape);
        });
        shape
    });
    let room = move || shape.get().map_or((WIDEST, WIDEST * 0.6), fit);
    image(data)
        .object_fit(ResizeMode::Contain)
        .on_load(move |size: &Size<DevicePixels>| shape.set(Some((size.width.0 as f32, size.height.0 as f32))))
        .w(move || px(room().0))
        .h(move || px(room().1))
        .rounded(px(8.0))
        .label(name)
}

/// The panel under everything a chat opens at its edge: a menu of agents, of objects.
pub(crate) fn panel() -> View {
    grown(plain_panel())
}

/// [`panel`], in something that moves by itself.
pub(crate) fn plain_panel() -> View {
    view().rounded(px(10.0)).bg(|| token("popover")).border_1().border_color(|| theme().border).shadow_lg().p(px(5.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::store::AgentRef;

    #[test]
    fn a_picture_keeps_its_shape_and_is_never_blown_up() {
        let fit = |w, h| {
            let (w, h) = fit((w, h));
            (w.round(), h.round())
        };
        assert_eq!(fit(480.0, 240.0), (240.0, 120.0));
        assert_eq!(fit(300.0, 1200.0), (80.0, 320.0));
        assert_eq!(fit(32.0, 16.0), (32.0, 16.0));
    }

    #[test]
    fn a_badge_says_up_to_99() {
        assert_eq!([0, 7, 99, 140].map(badge), ["", "7", "99", "99+"]);
    }

    #[test]
    fn agents_named_in_a_message_are_links() {
        let mut s = State::unopened();
        let agent = |id: &str, name: &str| {
            AgentRef { id: id.into(), name: name.into(), icon: String::new(), channel: String::new(), chat_color: String::new(), served_by: String::new() }
        };
        s.store.agents = vec![agent("a1", "Grant"), agent("a2", "Grant Email")];
        let shown = |text: &str| with_mentions(text, "", &s);
        assert_eq!(shown("@Grant Email, look"), "[@Grant Email](/app/object/a2), look");
        assert_eq!(shown("hi @Grant and @Granted"), "hi [@Grant](/app/object/a1) and @Granted");
        assert_eq!(shown("mail me@Grant.com 🐓 @Nobody"), "mail me@Grant.com 🐓 @Nobody");
        assert_eq!(shown("`@Grant`"), "`@Grant`");
        assert_eq!(shown("`a` @grant ``b ` @Grant`` ` @Grant"), "`a` [@grant](/app/object/a1) ``b ` @Grant`` ` [@Grant](/app/object/a1)");
    }

    #[test]
    fn a_tag_of_this_person_stands_out() {
        let mut s = State::unopened();
        let bot = AgentRef { id: "a2".into(), name: "Grant Email".into(), icon: String::new(), channel: String::new(), chat_color: String::new(), served_by: String::new() };
        s.store.agents = vec![bot];
        s.store.chat_color = "#FCD34D".into();
        let shown = |text: &str| with_mentions(text, "Grant Farwell", &s);
        let marked = |said: &str| format!("<mark color=\"{}\"><b>{said}</b></mark>", badge_color("", &s).to_hex());
        assert_eq!(shown("@Grant ready"), format!("{} ready", marked("@Grant")));
        assert_eq!(shown("ok @grant farwell, `x`"), format!("ok {}, `x`", marked("@grant farwell")));
        assert_eq!(shown("@Grant Email look, @Grants, me@grant"), "[@Grant Email](/app/object/a2) look, @Grants, me@grant");
        assert_eq!(shown("`@Grant`"), "`@Grant`");
    }
}
