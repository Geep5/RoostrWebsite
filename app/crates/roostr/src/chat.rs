//! An object's chat.

use nsh_base::text_view::text_view;
use nsh_base::{button, input, theme};
use nsh_core::prelude::*;
use roostr_chat::chat::{ChatMessage, object_chat_messages};
use roostr_core::types::Object;
use roostr_core::{State, api};

use crate::live::{act, read};

/// Who wrote it: an agent or a person by name, a signed-in member as "You" when it is us.
fn who(author: &str, object: &Object, s: &State) -> String {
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
    if author == object.id {
        return named(object.name(), "Agent");
    }
    match s.store.summary(author) {
        Some(person) => named(&person.name, "Untitled"),
        None => author.chars().take(6).collect(),
    }
}

/// The chat's messages with their authors' names, oldest first.
fn lines(object: &Object, s: &State) -> Vec<(String, ChatMessage)> {
    object_chat_messages(object)
        .into_iter()
        .map(|m| (who(&m.author, object, s), m))
        .collect()
}

pub(crate) fn chat(id: String) -> impl IntoElement {
    let of = id.clone();
    let shown = computed(move || read(|s| s.store.object(&of).map(|o| lines(&o, s)).unwrap_or_default()));
    let draft = signal(String::new());
    let send = move || {
        let line = draft.get_untracked().trim().to_owned();
        if !line.is_empty() {
            draft.set(String::new());
            act(|s| api::chat::post(&id, &line, "", "", &[], s).detach_and_log_err(&s.rt));
        }
    };
    let sent = send.clone();
    view()
        .flex_1()
        .child(text("Chat").font_weight(FontWeight::BOLD).text_size(px(13.0)).p(px(14.0)))
        .child(
            list(move || shown.with(Vec::len), move |at| {
                let line = computed(move || shown.with(|l| l.get(at.index()).cloned()));
                view()
                    .px(px(14.0))
                    .py(px(6.0))
                    .gap(px(2.0))
                    .child(
                        text(move || line.get().map(|l| l.0).unwrap_or_default())
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(text_view().markdown(move || SharedString::from(line.get().map(|l| l.1.text).unwrap_or_default())))
            })
            .keys(move || shown.with(|l| l.iter().map(|l| l.1.id.clone()).collect::<Vec<_>>()))
            .alignment(ListAlignment::Bottom)
            .estimated_item_size(px(64.0))
            .flex_1(),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .m(px(10.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(10.0))
                .bg(|| theme().card)
                .child(
                    input()
                        .value(move || draft.get())
                        .on_change(move |value: &str| draft.set(value.to_owned()))
                        .on_submit(move |_: &str| sent())
                        .placeholder("Write a comment…")
                        .text_color(|| theme().foreground)
                        .flex_1(),
                )
                .child(
                    button()
                        .accessibility_label("Send")
                        .disabled(move || draft.with(|d| d.trim().is_empty()))
                        .on_press(send)
                        .child(text("↑").font_weight(FontWeight::BOLD).text_color(|| theme().primary)),
                ),
        )
}
