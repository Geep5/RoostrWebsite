//! An object's chat: its messages, the agents at work on an answer, and the composer.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nsh_base::text_view::text_view;
use nsh_base::{MarkdownOptions, TextViewLinkPressEvent, button, theme};
use nsh_core::prelude::*;
use roostr_chat::chat::{ChatMessage, DISCUSSION, object_chat_messages};
use roostr_chat::compose::{initials_of, origin_label};
use roostr_chat::live::{self, Entry, LiveRuns, Run, Thought};
use roostr_chat::presence::{AgentPresence, StatusBody, presence_belongs, presence_failure};
use roostr_chat::reactions::{self, PendingReaction, show_pending};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, object_icon};
use roostr_core::types::Object;
use roostr_core::{State, StoreEvent, api, guest_agents};

use crate::composer::composer;
use crate::live::{act, later, peek, read};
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

/// One object's chat on screen.
#[derive(Clone)]
pub(crate) struct Chat {
    pub id: Rc<str>,
    object: Memo<Held>,
    pub messages: Memo<Vec<ChatMessage>>,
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
}

impl Chat {
    fn open(id: String) -> Self {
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
        let messages = computed(move || {
            let Held(Some(object)) = object.get() else { return Vec::new() };
            let mut messages = object_chat_messages(&object);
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
        Chat {
            id,
            object,
            messages,
            sending,
            pending,
            awaited: signal(None),
            replying: signal(None),
            error: signal(String::new()),
            presence: signal(Vec::new()),
        }
    }

    pub(crate) fn object(&self) -> Option<Arc<Object>> {
        self.object.get().0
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

/// Whether the object has the line that was sent.
fn landed(line: &ChatMessage, messages: &[ChatMessage]) -> bool {
    messages.iter().any(|m| {
        m.author == line.author && m.text == line.text && m.files == line.files && m.ts >= line.ts - 5_000
    })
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

pub(crate) fn chat(id: String) -> impl IntoElement {
    let chat = Chat::open(id);
    ask_harness(&chat);
    let messages = chat.messages;
    let rows = chat.clone();
    let opened = signal(HashSet::<String>::new());
    let drop = chat.clone();
    let attached = signal(Vec::new());
    view()
        .flex_1()
        .min_h(px(0.0))
        .on_file_drop(move |dropped: &FileDropEvent| files::dropped(dropped, &drop, attached))
        .child(
            list(move || messages.with(Vec::len) + 1, move |at| {
                let chat = rows.clone();
                dynamic(move || {
                    let chat = chat.clone();
                    let at = at.index();
                    let last = computed(move || at >= messages.with(Vec::len));
                    if last.get() { at_work(chat).into_element() } else { row(chat, at, opened).into_element() }
                })
            })
            .keys(move || {
                let ids = messages.with(|m| m.iter().map(|m| m.id.clone()).collect::<Vec<_>>());
                ids.into_iter().chain(["at work".to_owned()]).collect::<Vec<_>>()
            })
            .alignment(ListAlignment::Bottom)
            .estimated_item_size(px(72.0))
            .flex_1(),
        )
        .child(composer(chat, attached))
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
fn ink(author: &str, s: &State) -> AdaptiveColor {
    let chosen = if author == s.store.author_id() {
        s.store.chat_color.clone()
    } else {
        s.store.agent(author).map(|a| a.chat_color.clone()).unwrap_or_default()
    };
    let hue = author.encode_utf16().fold(0u32, |h, c| (h * 31 + u32::from(c)) % 360);
    let base = match roostr_core::color::normalize_hex(&chosen).and_then(|h| u32::from_str_radix(&h[1..], 16).ok()) {
        Some(n) => rgb(n).to_hsla(),
        None => hsla(hue as f32 / 360.0, 0.45, 0.35, 1.0),
    };
    let of = |l| hsla(base.h, base.s.max(0.45), l, 1.0);
    AdaptiveColor::new(of(0.36), of(0.74))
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

/// `text` with every agent it names linked to that agent.
fn with_mentions(text: &str, s: &State) -> String {
    // Names in code are left as written.
    if !text.contains('@') || text.contains('`') {
        return text.to_owned();
    }
    let mut names: Vec<_> = s.store.agents.iter().filter(|a| !a.name.is_empty()).map(|a| (&a.name, &a.id)).collect();
    names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find('@') {
        let after = &rest[at + 1..];
        let before = rest[..at].chars().next_back().or_else(|| out.chars().next_back());
        let starts = !before.is_some_and(char::is_alphanumeric);
        let hit = names.iter().find(|(name, _)| {
            starts && after.strip_prefix(name.as_str()).is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric()))
        });
        out.push_str(&rest[..at]);
        match hit {
            Some((name, id)) => {
                out.push_str(&format!("[@{name}](/app/object/{id})"));
                rest = &after[name.len()..];
            }
            None => {
                out.push('@');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn markdown(source: impl Fn() -> String + 'static, streaming: bool) -> impl IntoElement {
    text_view()
        .markdown(move || SharedString::from(source()))
        .options(MarkdownOptions { streaming, ..Default::default() })
        .on_link_press(|e: &TextViewLinkPressEvent| follow(&e.url))
}

fn quiet(line: impl IntoReactive<SharedString>) -> Text {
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
        let (chat, m, leads) = (chat.clone(), shown.get()?, leads.get());
        Some(untracked(move || message(chat, m, leads, opened)))
    })
}

fn message(chat: Chat, m: ChatMessage, leads: bool, opened: Signal<HashSet<String>>) -> impl IntoElement {
    let object = chat.object();
    let on_its_way = chat.sending.with(|line| line.as_ref().is_some_and(|line| line.id == m.id));
    let (name, color, links, origin, body) = peek(|s| {
        let name = who(&m.author, object.as_deref(), s);
        let links = s.store.agent(&m.author).is_some() || s.store.summary(&m.author).is_some();
        let origin = origin_label(&m.origin, &chat.id, &s.store);
        (name, ink(&m.author, s), links, origin, with_mentions(&m.text, s))
    });
    // The object a line came from leads it.
    let body = match origin {
        Some(name) => format!("[{}](/app/object/{})\n\n{body}", name.replace(['[', ']'], ""), m.origin),
        None => body,
    };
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
    let (reactable, id) = (!on_its_way, m.id.clone());
    view()
        .group()
        .flex_row()
        .items_start()
        .gap(px(10.0))
        .px(px(14.0))
        .pt(px(if leads { 14.0 } else { 2.0 }))
        .pb(px(2.0))
        .on_context_menu(move |_: &ContextMenuEvent| menu.set(reactable))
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
        .child(reactable.then(|| actions(chat, id, menu)))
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
            button()
                .flex_row()
                .gap(px(4.0))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(move || if mine { theme().primary } else { theme().border })
                .bg(move || if mine { theme().primary.opacity(0.15) } else { theme().card })
                .accessibility_label(format!("{emoji} from {names}"))
                .on_press(move || chat.react(&id, &emoji))
                .child(text(r.emoji.clone()).text_size(px(12.0)))
                .child(quiet(r.authors.len().to_string()))
                .into_element()
        })
        .collect();
    (!chips.is_empty()).then(|| view().flex_row().flex_wrap().gap(px(4.0)).pt(px(3.0)).child(chips))
}

/// What a message offers under the pointer, or once its menu is asked for.
fn actions(chat: Chat, id: String, open: Signal<bool>) -> impl IntoElement {
    let anchor = element_ref();
    let small = |label: &'static str, name: &'static str| {
        button()
            .size(px(24.0))
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .hover(|s| s.bg(|| theme().accent))
            .accessibility_label(name)
            .child(text(label).text_size(px(13.0)))
    };
    let (answer, answered) = (chat.clone(), id.clone());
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
        .child(small("🙂", "Add reaction").on_press(move || open.set(!open.get_untracked())))
        .child(small("↩", "Reply").on_press(move || answer.replying.set(Some(answered.clone()))))
        .child(when(open, move || {
            let (chat, id) = (chat.clone(), id.clone());
            let quick = peek(reactions::quick_emojis).into_iter().map(|emoji| {
                let (chat, id, chosen) = (chat.clone(), id.clone(), emoji.clone());
                button()
                    .size(px(34.0))
                    .items_center()
                    .justify_center()
                    .rounded(px(17.0))
                    .hover(|s| s.bg(|| theme().accent))
                    .accessibility_label(format!("React with {emoji}"))
                    .on_press(move || {
                        open.set(false);
                        chat.react(&id, &chosen);
                    })
                    .child(text(emoji).text_size(px(19.0)))
                    .into_element()
            });
            overlay().anchor(&anchor).placement(Placement::Top).offset(px(6.0)).on_press_outside(move |_: &Point<Points>| open.set(false)).child(
                view()
                    .flex_row()
                    .p(px(4.0))
                    .rounded(px(21.0))
                    .bg(|| theme().popover)
                    .border_1()
                    .border_color(|| theme().border)
                    .shadow_lg()
                    .child(quick.collect::<Vec<_>>()),
            )
        }))
}

/// Why a line between objects didn't get through.
fn delivery(chat: &Chat, m: &ChatMessage) -> Option<impl IntoElement + use<>> {
    let entry = m.mailbox.as_ref()?;
    let undelivered = entry.deliveries.iter().find(|d| entry.outgoing && d.status == "failed");
    let (stage, to, why) = match undelivered {
        Some(d) => ("delivery", Some(d.recipient.object_id.clone()), format!("Not delivered: {}", d.error)),
        None if entry.incoming && entry.processing.status == "failed" => {
            ("processing", None, format!("Failed: {}", entry.processing.error))
        }
        None => return None,
    };
    let (chat, id) = (chat.clone(), m.id.clone());
    Some(
        view()
            .flex_row()
            .gap(px(8.0))
            .child(text(why).text_size(px(11.0)).text_color(|| theme().destructive))
            .child(
                button()
                    .on_press(move || {
                        let again = act(|s| api::mailbox::retry(&chat.id, &id, stage, to.as_deref(), s));
                        let error = chat.error;
                        spawn(async move {
                            if let Err(why) = again.await {
                                error.set(why.to_string());
                            }
                        });
                    })
                    .child(quiet("Retry")),
            ),
    )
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
                .on_press(move || {
                    opened.update(|o| {
                        if !o.remove(&id) {
                            o.insert(id.clone());
                        }
                    });
                })
                .child(quiet(move || SharedString::from(format!("{summary} {}", if open.get() { "▾" } else { "▸" })))),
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
        quiet(line).line_height(px(17.0)).py(px(2.0))
    })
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
    let (failing, object) = (chat.clone(), chat.object);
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
                    .child(quiet("is typing…"))
            }))
        }))
        .child(dynamic(move || {
            let why = trouble(&failing)?;
            Some(text(why).text_size(px(12.0)).px(px(14.0)).pt(px(8.0)).text_color(|| theme().destructive))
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

/// What stopped an agent of this chat, for a quarter of an hour.
fn trouble(chat: &Chat) -> Option<String> {
    let guests = chat.object().map(|o| guest_agents(&o.fields)).unwrap_or_default();
    chat.presence.with(|p| {
        let recent = |p: &&AgentPresence| p.state == "error" && live::now_ms() - p.ts < 15 * 60_000;
        let failing = p.iter().filter(|p| presence_belongs(p, &chat.id, &guests)).find(recent)?;
        Some(format!("{} hit a problem: {}", failing.name, failing.detail))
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

/// The panel under everything a chat opens at its edge: a menu of agents, of objects.
pub(crate) fn panel() -> View {
    view().rounded(px(10.0)).bg(|| token("popover")).border_1().border_color(|| theme().border).shadow_lg().p(px(5.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::store::AgentRef;

    #[test]
    fn agents_named_in_a_message_are_links() {
        let mut s = State::unopened();
        let agent = |id: &str, name: &str| {
            AgentRef { id: id.into(), name: name.into(), icon: String::new(), channel: String::new(), chat_color: String::new(), served_by: String::new() }
        };
        s.store.agents = vec![agent("a1", "Grant"), agent("a2", "Grant Email")];
        let shown = |text: &str| with_mentions(text, &s);
        assert_eq!(shown("@Grant Email, look"), "[@Grant Email](/app/object/a2), look");
        assert_eq!(shown("hi @Grant and @Granted"), "hi [@Grant](/app/object/a1) and @Granted");
        assert_eq!(shown("mail me@Grant.com 🐓 @Nobody"), "mail me@Grant.com 🐓 @Nobody");
        assert_eq!(shown("`@Grant`"), "`@Grant`");
    }
}
