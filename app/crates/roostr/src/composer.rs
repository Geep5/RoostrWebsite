//! Where a message is written: `@` addresses an agent, `!` links an object, files go along.
//! Return sends, Shift-Return starts a line. In an exchange it also says who hears it.

use std::rc::Rc;

use nsh_base::{button, input, theme};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_chat::chat::ChatMessage;
use roostr_chat::compose::{
    ObjectTag, Tag, TagQuery, addressed, agents_for, completed, linked, objects_for, tag_query,
    tags_in,
};
use roostr_chat::drafts::{load_draft, save_draft};
use roostr_chat::exchange::{Answer, audience, member_name};
use roostr_chat::live::now_ms;
use roostr_chat::threads::{ObjectAgentOption, load_object_agents, seed_tags};
use roostr_core::launch::BrowserSource;
use roostr_core::objects::object_icon;
use roostr_core::relations::object_space_id;
use roostr_core::types::AgentEndpoint;
use roostr_core::{JsonMap, api, guest_agents};
use roostr_rt::Task;

use crate::chat::{Chat, Place, ink, panel, quiet, who};
use crate::files::{self, Attached};
use crate::live::{act, computed, peek, read};
use crate::motion::Moves;
use crate::props::{menu_row, plain, popped};
use crate::table::{getting, tick_box};

/// The tallest the field grows.
const TALLEST: Points = px(160.0);

/// What the menu over the composer offers for what the caret is writing.
#[derive(Clone, PartialEq)]
enum Offer {
    Agent(ObjectAgentOption),
    Object(ObjectTag),
}

#[derive(Clone)]
struct Draft {
    chat: Chat,
    text: Signal<String>,
    /// The selection, in UTF-16 units.
    caret: Signal<(u32, u32)>,
    /// Where the app last put the caret. What the user moves isn't written back: the field
    /// would be told of every step it already took.
    placed: Signal<(u32, u32)>,
    /// The agents of the object's space, once known.
    agents: Signal<Option<Vec<ObjectAgentOption>>>,
    /// The objects linked so far.
    tagged: Signal<Vec<ObjectTag>>,
    attached: Signal<Vec<Attached>>,
    /// Escape shut the menu for what is being written.
    shut: Signal<Option<usize>>,
    picked: Signal<usize>,
    /// Whether an answer in an exchange asks the agents who hear it to answer.
    ask: Signal<bool>,
}

impl Draft {
    /// What the caret is writing after an `@` or a `!`.
    fn query(&self) -> Option<(char, TagQuery)> {
        let caret = self.caret.get();
        let hit = self.text.with(|text| {
            let before = &text[..byte_at(text, caret.1)];
            let object = tag_query(before, '!', &['!', '@', '\n']).map(|q| ('!', q));
            let agent = tag_query(before, '@', &['@', '\n']).map(|q| ('@', q));
            object.or(agent)
        });
        hit.filter(|(_, q)| caret.0 == caret.1 && self.shut.get() != Some(q.start))
    }

    fn offers(&self) -> Vec<Offer> {
        let Some((sigil, at)) = self.query() else { return Vec::new() };
        let text = self.text.get();
        if sigil == '@' {
            // Written out and followed by a space: done.
            let done = |o: &ObjectAgentOption| at.query.starts_with(&format!("{} ", o.agent_name));
            return self.agents.with(|agents| {
                let agents = agents.as_deref().unwrap_or_default();
                match agents.iter().any(done) {
                    true => Vec::new(),
                    false => agents_for(&at.query, &text, agents).into_iter().map(Offer::Agent).collect(),
                }
            });
        }
        let Some(object) = self.chat.object() else { return Vec::new() };
        self.tagged.with(|tagged| {
            if tagged.iter().any(|t| at.query.starts_with(&format!("{} ", t.name))) {
                return Vec::new();
            }
            peek(|s| {
                let space = object_space_id(&s.store, &object.fields);
                let opened = roostr_core::recent::opened_ranks(s);
                objects_for(&at.query, &space, tagged, &opened, &s.store).into_iter().map(Offer::Object).collect()
            })
        })
    }

    /// That nothing goes by the name being written. A second word isn't one any more.
    fn nothing(&self) -> Option<String> {
        let (sigil, at) = self.query()?;
        if at.query.contains(char::is_whitespace) || !self.offers().is_empty() {
            return None;
        }
        match (sigil, at.query.as_str()) {
            ('@', _) if self.agents.with(Option::is_none) => None,
            // One more of an agent already tagged.
            ('@', q) if self.agents.with(|a| a.iter().flatten().any(|a| a.agent_name.starts_with(q))) => None,
            ('@', "") => Some("This space has no agents yet.".to_owned()),
            ('@', q) => Some(format!("No agent matches “{q}”.")),
            (_, "") => None,
            (_, q) => Some(format!("No object matches “{q}”.")),
        }
    }

    /// Writes the text as the app, the caret at byte `caret`.
    fn write(&self, text: String, caret: usize) {
        let at = text[..caret].encode_utf16().count() as u32;
        self.caret.set((at, at));
        self.placed.set((at, at));
        self.changed(text);
    }

    fn changed(&self, text: String) {
        self.picked.set(0);
        act(|s| save_draft(&self.chat.id, self.chat.thread_id(), &text, s));
        self.text.set(text);
    }

    fn pick(&self, offer: Offer) {
        let Some((sigil, at)) = untracked(|| self.query()) else { return };
        let name = match offer {
            Offer::Agent(agent) => agent.agent_name,
            Offer::Object(object) => {
                let name = object.name.clone();
                self.tagged.update(|t| t.push(object));
                name
            }
        };
        let (text, caret) = self.text.with_untracked(|text| completed(text, &at, &format!("{sigil}{name}")));
        self.write(text, caret);
    }

    /// Starts an empty draft addressed to whoever this chat is with.
    fn seed(&self, just_sent: Vec<ObjectAgentOption>) {
        // An exchange is answered to who is in it.
        if self.text.with_untracked(|t| !t.is_empty()) || self.chat.about.with_untracked(|a| a.exchange) {
            return;
        }
        let Some(object) = untracked(|| self.chat.object()) else { return };
        let defaults = match object.type_key.as_str() {
            "agent" => vec![object.id.clone()],
            _ => guest_agents(&object.fields),
        };
        let to = self.chat.messages.with_untracked(|messages| {
            peek(|s| {
                let agent = |m: &&ChatMessage| s.store.agent(&m.author).is_some();
                let people: Vec<&str> = messages.iter().filter(|m| !agent(m)).map(|m| m.text.as_str()).collect();
                let last = messages.iter().rev().find(agent).map(|m| m.author.as_str());
                self.agents.with_untracked(|agents| {
                    seed_tags(agents.as_deref().unwrap_or_default(), &people, last, &defaults, just_sent)
                })
            })
        });
        let text: String = to.iter().map(|o| format!("@{} ", o.agent_name)).collect();
        if !text.is_empty() {
            let caret = text.len();
            self.write(text, caret);
        }
    }

    fn can_send(&self) -> bool {
        let written = self.text.with(|t| !t.trim().is_empty());
        if self.chat.about.with(|a| a.exchange) {
            return written && (!self.audience().is_empty() || !self.to().is_empty());
        }
        self.attached.with(|a| a.iter().all(|a| !a.file_id.is_empty()) && (written || !a.is_empty()))
    }

    /// The agents the text tags.
    fn to(&self) -> Vec<ObjectAgentOption> {
        self.agents.with(|agents| self.text.with(|text| addressed(text, agents.as_deref().unwrap_or_default())))
    }

    /// Who in the exchange hears the answer.
    fn audience(&self) -> Vec<AgentEndpoint> {
        let to = self.chat.answers();
        to.map(|m| self.chat.private.with(|private| audience(&m, &self.chat.id, private))).unwrap_or_default()
    }

    /// Hands the line to the store.
    fn post(&self, line: &str, files: &[String], reply: Option<&str>, to: &[ObjectAgentOption]) -> Task<anyhow::Result<JsonMap>> {
        let about = self.chat.about.get_untracked();
        if about.exchange
            && let Some(answered) = untracked(|| self.chat.answers())
        {
            let tagged: Vec<AgentEndpoint> = to.iter().map(|o| o.endpoint.clone()).collect();
            let answer = Answer {
                to: &answered,
                from: &self.chat.id,
                title: &about.title,
                private: &self.chat.private.get_untracked(),
                tagged: &tagged,
                text: line.to_owned(),
                ask: self.ask.get_untracked(),
            };
            let message = answer.message(self.chat.unsent.borrow().as_ref());
            let sent = act(|s| api::mailbox::send(&message, s));
            *self.chat.unsent.borrow_mut() = Some(message);
            return sent;
        }
        act(|s| {
            // From Roostr Ext, an agent learns which Chrome and page the person is on.
            let from = s.get::<BrowserSource>().map(BrowserSource::context);
            let (reply, thread) = (reply.unwrap_or(""), self.chat.thread_id());
            api::chat::post_with_context(&self.chat.id, line, reply, thread, files, from.as_deref(), s)
        })
    }

    fn send(&self) {
        if untracked(|| !self.can_send() || self.chat.sending.with(Option::is_some)) {
            return;
        }
        let raw = self.text.get_untracked();
        let to = untracked(|| self.to());
        let line = self.tagged.with_untracked(|tagged| linked(raw.trim(), tagged));
        let attached = self.attached.get_untracked();
        let tagged = self.tagged.get_untracked();
        let ids: Vec<String> = attached.iter().map(|a| a.file_id.clone()).collect();
        let reply = self.chat.replying.get_untracked();
        let private = self.chat.private.get_untracked();
        let exchange = self.chat.about.with_untracked(|a| a.exchange);
        let sent = self.post(&line, &ids, reply.as_deref(), &to);
        let now = now_ms();
        self.chat.error.set(String::new());
        let line = ChatMessage {
            id: format!("sending-{}", uuid::Uuid::new_v4()),
            author: peek(|s| s.store.author_id().to_owned()),
            ts: now,
            text: line,
            origin: String::new(),
            mailbox: None,
            files: ids,
            thought: None,
            reactions: Vec::new(),
        };
        self.chat.sending.set(Some(line));
        self.write(String::new(), 0);
        self.tagged.set(Vec::new());
        self.attached.set(Vec::new());
        self.chat.replying.set(None);
        self.chat.private.set(String::new());
        let draft = self.clone();
        // Leaving the chat doesn't lose the answer to the send.
        Owner::detached().run(|| {
            spawn(async move {
                let sent = sent.await;
                if draft.text.try_get().is_none() {
                    // The chat is closed: what wasn't sent is there again when it opens.
                    if let Err(why) = sent {
                        log::error!("a message was not sent and is kept as a draft: {why:#}");
                        act(|s| {
                            if load_draft(&draft.chat.id, draft.chat.thread_id(), s).is_empty() {
                                save_draft(&draft.chat.id, draft.chat.thread_id(), &raw, s);
                            }
                        });
                    }
                    return;
                }
                match sent {
                    Ok(sent) if exchange => {
                        draft.chat.sending.set(None);
                        draft.chat.unsent.take();
                        // A private answer is an exchange of its own: go on there.
                        let thread = sent.get("threadId").and_then(|t| t.as_str()).unwrap_or_default();
                        if !thread.is_empty() && *thread != *draft.chat.thread {
                            draft.chat.place.set(Place::thread(thread));
                        }
                    }
                    Ok(_) => {
                        draft.chat.sending.set(None);
                        if let Some(agent) = to.last() {
                            draft.chat.awaited.set(Some((agent.endpoint.agent_id.clone(), now)));
                        }
                        draft.seed(to);
                    }
                    Err(why) => {
                        // Not sent: it goes back in the composer, unless something new is there.
                        draft.chat.sending.set(None);
                        draft.chat.error.set(format!("Not sent: {why}"));
                        if draft.text.with_untracked(String::is_empty) {
                            let end = raw.len();
                            draft.tagged.set(tagged);
                            draft.attached.set(attached);
                            draft.chat.replying.set(reply);
                            draft.chat.private.set(private);
                            draft.write(raw, end);
                        }
                    }
                }
            })
        });
    }
}

/// The byte `units` UTF-16 units into `text`.
fn byte_at(text: &str, units: u32) -> usize {
    let mut left = units as usize;
    for (at, c) in text.char_indices() {
        if left == 0 {
            return at;
        }
        left = left.saturating_sub(c.len_utf16());
    }
    text.len()
}

pub(crate) fn composer(chat: Chat, asks: &'static str, attached: Signal<Vec<Attached>>) -> impl IntoElement {
    let kept = peek(|s| load_draft(&chat.id, chat.thread_id(), s));
    let end = kept.encode_utf16().count() as u32;
    let draft = Draft {
        chat: chat.clone(),
        text: signal(kept),
        caret: signal((end, end)),
        placed: signal((end, end)),
        agents: signal(None),
        tagged: signal(Vec::new()),
        attached,
        shut: signal(None),
        picked: signal(0),
        ask: signal(true),
    };
    // The agents of the space, once the object is here, and again when its own agents change.
    let (who, seeded) = (chat.clone(), draft.clone());
    let guests = computed(move || who.object().map(|o| (o.id.clone(), guest_agents(&o.fields))));
    effect(move || {
        if guests.get().is_none() {
            return;
        }
        let draft = seeded.clone();
        spawn(async move {
            let Some(object) = untracked(|| draft.chat.object()) else { return };
            if let Ok(agents) = act(|s| load_object_agents(&object, s)).await {
                draft.agents.set(Some(agents));
                draft.seed(Vec::new());
            }
        });
    });

    let of = draft.clone();
    let offers = computed(move || of.offers());
    let (typed, sent, pasted, press, ready) = (draft.clone(), draft.clone(), chat.clone(), draft.clone(), draft.clone());
    let lit = { let ready = ready.clone(); computed(move || ready.can_send()) };
    let menu = draft.clone();
    let height = signal(px(20.0));
    let anchor = element_ref();
    let (caret, placed, text) = (draft.caret, draft.placed, draft.text);
    let (add, about) = (chat.clone(), chat.about);
    let (heard, none, tinted, stop) = (draft.clone(), draft.clone(), draft.clone(), draft.clone());
    let naming = none.clone();
    let nothing = computed(move || none.nothing());
    view()
        .element_ref(&anchor)
        .gap(px(6.0))
        .p(px(10.0))
        .child(when(move || offers.with(|o| !o.is_empty()), {
            let anchor = anchor.clone();
            move || offered(menu.clone(), offers, &anchor)
        }))
        .child(when(move || nothing.with(Option::is_some), {
            let anchor = anchor.clone();
            move || {
                let line = move || SharedString::from(nothing.get().unwrap_or_default());
                let whole = whole(&naming);
                overlay()
                    .anchor(&anchor)
                    .placement(Placement::Top)
                    .align(Align::Start)
                    .child(panel().w(px(300.0)).child(quiet(line).text_size(px(13.0)).p(px(6.0))).child(whole))
            }
        }))
        .child(trouble(&chat))
        .child(answering(&chat))
        .child(when(move || about.with(|a| a.exchange), move || hearing(heard.clone())))
        .child(files::strip(attached))
        .child(
            view()
                .flex_row()
                .items_end()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(12.0))
                .bg(|| theme().card)
                .child(when(move || !about.with(|a| a.exchange), move || {
                    let add = add.clone();
                    button()
                        .accessibility_label("Attach files")
                        .tooltip(crate::tips::tip("Attach files"))
                        .on_press(move || files::pick(add.clone(), attached))
                        .child(text_sign("+"))
                }))
                .child(
                    view().flex_1().min_w(px(0.0)).child(tints(tinted, height)).child(input()
                        .multiline(true)
                        .submit_behavior(SubmitBehavior::Submit)
                        .value(move || text.get())
                        .selected_range(move || placed.get())
                        .on_change(move |line: &str| typed.changed(line.to_owned()))
                        .on_selection_change(move |s: &Selection| caret.set((s.start, s.end)))
                        .on_submit(move |_: &str| {
                            if offers.with_untracked(Vec::is_empty) {
                                sent.send();
                            }
                        })
                        .on_key_press(move |key: &str| {
                            // Escape shuts the menu first; with none open it drops the reply.
                            if key == "Escape" && untracked(|| stop.offers().is_empty()) {
                                stop.chat.replying.set(None);
                                stop.chat.private.set(String::new());
                            }
                        })
                        .on_paste(move |e: &PasteEvent| {
                            if about.with_untracked(|a| a.exchange) {
                                return;
                            }
                            for file in &e.files {
                                files::attach(&pasted, attached, file.name.clone(), file.mime.clone(), file.data.clone());
                            }
                        })
                        .on_content_size_change(move |size: &Size<Points>| height.set(px(size.height.0.clamp(20.0, TALLEST.0))))
                        .placeholder(asks)
                        .label("Message")
                        .auto_capitalize(AutoCapitalize::Sentences)
                        .text_size(px(14.0))
                        .line_height(px(20.0))
                        .text_color(|| theme().foreground)
                        .h(move || height.get())),
                )
                .child(
                    button()
                        .soft()
                        .opacity(move || if lit.get() { 1.0_f32 } else { 0.35 })
                        .scale(move || if lit.get() { 1.0_f32 } else { 0.85 })
                        .active(|s| s.scale(0.8))
                        .accessibility_label("Send")
                        .tooltip(crate::tips::tip("Send"))
                        .disabled(move || !ready.can_send())
                        .on_press(move || press.send())
                        .child(text_sign("↑")),
                ),
        )
}

fn text_sign(sign: &'static str) -> impl IntoElement {
    text(sign).text_size(px(17.0)).font_weight(FontWeight::BOLD).text_color(|| theme().primary)
}

fn trouble(chat: &Chat) -> impl IntoElement {
    let error = chat.error;
    when(move || error.with(|e| !e.is_empty()), move || {
        button()
            .accessibility_label("Dismiss")
            .on_press(move || error.set(String::new()))
            .child(text(move || SharedString::from(error.get())).text_size(px(12.0)).text_color(|| theme().destructive))
    })
}

/// The colours behind the agents and objects the text names, each agent's its own. The same
/// text lies unseen under the field's, so they stay where the words are; a text longer than
/// the field scrolls away from it, and shows none.
fn tints(draft: Draft, height: Signal<Points>) -> impl IntoElement {
    let spans = computed(move || {
        let text = draft.text.get();
        if height.get() >= TALLEST {
            return Vec::new();
        }
        draft.agents.with(|agents| {
            draft.tagged.with(|tagged| {
                let found = tags_in(&text, agents.as_deref().unwrap_or_default(), tagged);
                let mut out = Vec::new();
                let mut from = 0;
                for (at, tag) in found {
                    let color = match tag {
                        Tag::Agent(a) => read(|s| ink(&a.endpoint.agent_id, s)),
                        Tag::Object(_) => theme().primary,
                    };
                    out.push((text[from..at.start].to_owned(), None));
                    out.push((text[at.clone()].to_owned(), Some(color)));
                    from = at.end;
                }
                if !out.is_empty() {
                    out.push((text[from..].to_owned(), None));
                }
                out
            })
        })
    });
    dynamic(move || {
        let spans = spans.get();
        if spans.is_empty() {
            return None;
        }
        let words = spans.into_iter().map(|(words, color)| match color {
            Some(color) => text(words).bg(move || color.opacity(0.28)).into_element(),
            None => text(words).into_element(),
        });
        let under = text("").children(words.collect::<Vec<_>>());
        Some(
            view().test_id("tints").absolute().inset(px(0.0)).overflow_hidden().accessibility_elements_hidden(true).child(
                under.text_size(px(14.0)).line_height(px(20.0)).text_color(hsla(0.0, 0.0, 0.0, 0.0)),
            ),
        )
    })
}

/// Who hears an answer in an exchange: everyone or one of them alone, and whether their agents
/// are asked to answer.
fn hearing(draft: Draft) -> impl IntoElement {
    let private = draft.chat.private;
    let of = draft.chat.clone();
    let named = move |to: &AgentEndpoint| {
        let object = of.object();
        read(|s| member_name(to, object.as_deref(), &s.store))
    };
    let here = draft.chat.clone();
    let everyone = computed(move || here.answers().map(|m| audience(&m, &here.id, "")).unwrap_or_default());
    let alone = {
        let named = named.clone();
        computed(move || private.with(|p| everyone.with(|all| all.iter().find(|e| e.object_id == *p).map(&named))))
    };
    let label = move || match alone.get() {
        Some(name) => SharedString::from(format!("Only {name} ▾")),
        None => SharedString::from(format!("Everyone ({}) ▾", everyone.with(Vec::len))),
    };
    let all = named.clone();
    let line = move || match alone.with(Option::is_some) {
        true => SharedString::from("Starts an exchange of its own. Nobody else gets it."),
        false => {
            let names = everyone.with(|e| e.iter().map(&all).collect::<Vec<_>>().join(", "));
            SharedString::from(if names.is_empty() { "Nobody else is here to answer.".to_owned() } else { names })
        }
    };
    let open = signal(false);
    let ask = draft.ask;
    view()
        .gap(px(3.0))
        .child(view().flex_row().items_center().gap(px(6.0)).child(quiet("To")).child(popped(open, plain(label).text_size(px(12.0)), move || {
            let choose = move |who: String, name: String| {
                menu_row(move || {
                    private.set(who.clone());
                    open.set(false);
                })
                .child(plain(name).number_of_lines(1))
                .into_element()
            };
            let one = everyone.get().into_iter().map(|e| (e.object_id.clone(), format!("Only {}", named(&e))));
            let rows = [(String::new(), "Everyone".to_owned())].into_iter().chain(one).map(|(who, name)| choose(who, name));
            view().child(rows.collect::<Vec<_>>())
        })))
        .child(quiet(line))
        .child(
            button()
                .self_start()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .accessibility_label("Ask agents to answer")
                .on_press(move || ask.set(!ask.get_untracked()))
                .child(tick_box(move || ask.get()))
                .child(quiet("Ask agents to answer")),
        )
}

/// Which message is being answered.
fn answering(chat: &Chat) -> impl IntoElement {
    let (replying, private) = (chat.replying, chat.private);
    let of = chat.clone();
    let to = computed(move || {
        let id = replying.get()?;
        let object = of.object();
        of.messages.with(|m| {
            let m = m.iter().find(|m| m.id == id)?;
            let words = m.text.split_whitespace().take(14).collect::<Vec<_>>().join(" ");
            Some(format!("{}: {words}", read(|s| who(&m.author, object.as_deref(), s))))
        })
    });
    when(move || to.with(Option::is_some), move || {
        view()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                text(move || SharedString::from(format!("↩ {}", to.get().unwrap_or_default())))
                    .text_size(px(12.0))
                    .number_of_lines(1)
                    .flex_1()
                    .text_color(|| theme().muted_foreground),
            )
            .child(
                button()
                    .accessibility_label("Don't reply")
                    .tooltip(crate::tips::tip("Don't reply"))
                    .on_press(move || {
                        replying.set(None);
                        private.set(String::new());
                    })
                    .child(text("×").text_color(|| theme().muted_foreground)),
            )
    })
}

/// While an object is being named: its space, got where this device holds only part of it.
fn whole(draft: &Draft) -> impl IntoElement + use<> {
    let (of, chat) = (draft.clone(), draft.chat.clone());
    let object = computed(move || of.query().is_some_and(|(sigil, _)| sigil == '!'));
    dynamic(move || {
        let object = chat.object().filter(|_| object.get())?;
        Some(getting(peek(|s| object_space_id(&s.store, &object.fields))))
    })
}

/// The menu for what the caret is writing; the arrows move in it, Return and Tab take one.
fn offered(draft: Draft, offers: Memo<Vec<Offer>>, anchor: &ElementRef) -> impl IntoElement + use<> {
    let picked = draft.picked;
    let keys = KeyOptions { when: When::Always, repeat: true, ..Default::default() };
    let step = move |by: isize| {
        let n = offers.with_untracked(Vec::len) as isize;
        picked.set((picked.get_untracked() as isize + by).rem_euclid(n.max(1)) as usize);
    };
    on_key_with("down", keys, move |_| step(1));
    on_key_with("up", keys, move |_| step(-1));
    let choose = Rc::new(move |draft: &Draft, at: usize| {
        if let Some(offer) = offers.with_untracked(|o| o.get(at).cloned()) {
            draft.pick(offer);
        }
    });
    for key in ["enter", "tab"] {
        let (draft, choose) = (draft.clone(), choose.clone());
        on_key_with(key, keys, move |_| choose(&draft, picked.get_untracked()));
    }
    let closed = draft.clone();
    let shut = move || closed.shut.set(untracked(|| closed.query()).map(|(_, q)| q.start));
    on_key_with("escape", keys, {
        let shut = shut.clone();
        move |_| shut()
    });
    let whole = whole(&draft);
    let rows = move |at: Position| {
        let i = at.index();
        let (draft, choose) = (draft.clone(), choose.clone());
        let shown = computed(move || offers.with(|o| o.get(i).cloned()));
        button()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(30.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .bg(move || if picked.get() == i { theme().accent } else { theme().popover })
            .on_press(move || choose(&draft, i))
            .child(dynamic(move || {
                let (icon, name) = match shown.get()? {
                    Offer::Agent(a) => (peek(|s| object_icon(&s.store, &a.icon, "agent", "")), a.agent_name),
                    Offer::Object(o) => (peek(|s| object_icon(&s.store, &o.icon, &o.type_key, "")), o.name),
                };
                let named = name.clone();
                Some(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(crate::shell::icon(move || (icon.clone(), named.clone()), 16.0))
                        .child(text(name).text_size(px(13.0)).number_of_lines(1)),
                )
            }))
    };
    overlay()
        .anchor(anchor)
        .placement(Placement::Top)
        .align(Align::Start)
        .on_press_outside(move |_: &Point<Points>| shut())
        .child(panel().label("Suggestions").w(px(300.0)).child(
            list(move || offers.with(Vec::len), rows).keyboard_taps(KeyboardTaps::Handled)
                .estimated_item_size(px(30.0))
                .h(move || px((offers.with(Vec::len) as f32 * 30.0).min(240.0))),
        ).child(whole))
}

#[cfg(test)]
mod tests {
    use super::byte_at;

    #[test]
    fn the_caret_counts_utf16_units() {
        let text = "a🐓é!";
        assert_eq!([0, 1, 3, 4, 5, 9].map(|n| byte_at(text, n)), [0, 1, 5, 7, 8, 8]);
    }
}
