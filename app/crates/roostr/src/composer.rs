//! Where a message is written: `@` addresses an agent, `!` links an object, files go along.
//! Return sends, Shift-Return starts a line.

use std::rc::Rc;

use nsh_base::{button, input, theme};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_chat::chat::ChatMessage;
use roostr_chat::compose::{
    ObjectTag, TagQuery, addressed, agents_for, completed, linked, objects_for, tag_query,
};
use roostr_chat::drafts::{load_draft, save_draft};
use roostr_chat::live::now_ms;
use roostr_chat::threads::{ObjectAgentOption, load_object_agents, seed_tags};
use roostr_core::launch::BrowserSource;
use roostr_core::objects::object_icon;
use roostr_core::relations::object_space_id;
use roostr_core::{api, guest_agents};

use crate::chat::{Chat, panel};
use crate::files::{self, Attached};
use crate::live::{act, peek};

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
    agents: Signal<Vec<ObjectAgentOption>>,
    /// The objects linked so far.
    tagged: Signal<Vec<ObjectTag>>,
    attached: Signal<Vec<Attached>>,
    /// Escape shut the menu for what is being written.
    shut: Signal<Option<usize>>,
    picked: Signal<usize>,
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
            return self.agents.with(|agents| match agents.iter().any(done) {
                true => Vec::new(),
                false => agents_for(&at.query, &text, agents).into_iter().map(Offer::Agent).collect(),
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

    /// Writes the text as the app, the caret at byte `caret`.
    fn write(&self, text: String, caret: usize) {
        let at = text[..caret].encode_utf16().count() as u32;
        self.caret.set((at, at));
        self.placed.set((at, at));
        self.changed(text);
    }

    fn changed(&self, text: String) {
        self.picked.set(0);
        act(|s| save_draft(&self.chat.id, "", &text, s));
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
        if self.text.with_untracked(|t| !t.is_empty()) {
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
                self.agents.with_untracked(|agents| seed_tags(agents, &people, last, &defaults, just_sent))
            })
        });
        let text: String = to.iter().map(|o| format!("@{} ", o.agent_name)).collect();
        if !text.is_empty() {
            let caret = text.len();
            self.write(text, caret);
        }
    }

    fn can_send(&self) -> bool {
        self.attached.with(|a| a.iter().all(|a| !a.file_id.is_empty()) && (!a.is_empty() || self.text.with(|t| !t.trim().is_empty())))
    }

    fn send(&self) {
        if untracked(|| !self.can_send() || self.chat.sending.with(Option::is_some)) {
            return;
        }
        let raw = self.text.get_untracked();
        let to = self.agents.with_untracked(|agents| addressed(&raw, agents));
        let line = self.tagged.with_untracked(|tagged| linked(raw.trim(), tagged));
        let attached = self.attached.get_untracked();
        let tagged = self.tagged.get_untracked();
        let ids: Vec<String> = attached.iter().map(|a| a.file_id.clone()).collect();
        let reply = self.chat.replying.get_untracked();
        let sent = act(|s| {
            // From Roostr Ext, an agent learns which Chrome and page the person is on.
            let from = s.get::<BrowserSource>().map(BrowserSource::context);
            api::chat::post_with_context(&self.chat.id, &line, reply.as_deref().unwrap_or(""), "", &ids, from.as_deref(), s)
        });
        let now = now_ms();
        self.chat.error.set(String::new());
        self.chat.sending.set(Some(ChatMessage {
            id: format!("sending-{}", uuid::Uuid::new_v4()),
            author: peek(|s| s.store.author_id().to_owned()),
            ts: now,
            text: line,
            origin: String::new(),
            mailbox: None,
            files: ids,
            thought: None,
            reactions: Vec::new(),
        }));
        self.write(String::new(), 0);
        self.tagged.set(Vec::new());
        self.attached.set(Vec::new());
        self.chat.replying.set(None);
        let draft = self.clone();
        // Leaving the chat doesn't lose the answer to the send.
        Owner::detached().run(|| {
            spawn(async move {
                match sent.await {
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

pub(crate) fn composer(chat: Chat, attached: Signal<Vec<Attached>>) -> impl IntoElement {
    let kept = peek(|s| load_draft(&chat.id, "", s));
    let end = kept.encode_utf16().count() as u32;
    let draft = Draft {
        chat: chat.clone(),
        text: signal(kept),
        caret: signal((end, end)),
        placed: signal((end, end)),
        agents: signal(Vec::new()),
        tagged: signal(Vec::new()),
        attached,
        shut: signal(None),
        picked: signal(0),
    };
    // The agents of the space, once the object is here, and again when its own agents change.
    let (who, seeded) = (chat.clone(), draft.clone());
    let guests = computed(move || who.object().map(|o| (o.id.clone(), guest_agents(&o.fields))));
    effect(move || {
        if guests.get().is_none() {
            return;
        }
        let Some(object) = untracked(|| seeded.chat.object()) else { return };
        let asked = act(|s| load_object_agents(&object, s));
        let draft = seeded.clone();
        spawn(async move {
            if let Ok(agents) = asked.await {
                draft.agents.set(agents);
                draft.seed(Vec::new());
            }
        });
    });

    let of = draft.clone();
    let offers = computed(move || of.offers());
    let (typed, sent, pasted, press, ready) = (draft.clone(), draft.clone(), chat.clone(), draft.clone(), draft.clone());
    let menu = draft.clone();
    let height = signal(px(20.0));
    let anchor = element_ref();
    let (caret, placed, text) = (draft.caret, draft.placed, draft.text);
    let add = chat.clone();
    view()
        .element_ref(&anchor)
        .gap(px(6.0))
        .p(px(10.0))
        .child(when(move || offers.with(|o| !o.is_empty()), {
            let anchor = anchor.clone();
            move || offered(menu.clone(), offers, &anchor)
        }))
        .child(trouble(&chat))
        .child(answering(&chat))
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
                .child(
                    button()
                        .accessibility_label("Attach files")
                        .on_press(move || files::pick(add.clone(), attached))
                        .child(text_sign("+")),
                )
                .child(
                    input()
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
                        .on_paste(move |e: &PasteEvent| {
                            for file in &e.files {
                                files::attach(&pasted, attached, file.name.clone(), file.mime.clone(), file.data.clone());
                            }
                        })
                        .on_content_size_change(move |size: &Size<Points>| height.set(px(size.height.0.clamp(20.0, 160.0))))
                        .placeholder("Write a comment…")
                        .label("Message")
                        .auto_capitalize(AutoCapitalize::Sentences)
                        .text_size(px(14.0))
                        .line_height(px(20.0))
                        .text_color(|| theme().foreground)
                        .h(move || height.get())
                        .flex_1(),
                )
                .child(
                    button()
                        .accessibility_label("Send")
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

/// Which message is being answered.
fn answering(chat: &Chat) -> impl IntoElement {
    let (replying, messages) = (chat.replying, chat.messages);
    let to = computed(move || {
        let id = replying.get()?;
        messages.with(|m| m.iter().find(|m| m.id == id).map(|m| m.text.split_whitespace().take(14).collect::<Vec<_>>().join(" ")))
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
                    .on_press(move || replying.set(None))
                    .child(text("×").text_color(|| theme().muted_foreground)),
            )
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
        .child(panel().w(px(300.0)).child(
            list(move || offers.with(Vec::len), rows)
                .estimated_item_size(px(30.0))
                .h(move || px((offers.with(Vec::len) as f32 * 30.0).min(240.0))),
        ))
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
