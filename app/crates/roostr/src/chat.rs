//! An object's chat.

use nsh_base::text_view::text_view;
use nsh_base::{button, input, theme};
use nsh_core::prelude::*;
use roostr_core::types::Object;
use roostr_core::{State, api};

use crate::live::{act, read};

#[derive(Clone, PartialEq)]
struct Line {
    id: String,
    who: String,
    ts: i64,
    text: String,
}

/// The chat's messages, oldest first by their own time.
fn lines(object: &Object, s: &State) -> Vec<Line> {
    let mut out: Vec<Line> = object
        .blocks
        .iter()
        .filter_map(|b| {
            let custom = b.content.custom.as_ref().filter(|c| c.content_type == "chat")?;
            let meta = |key: &str| custom.meta.as_ref().and_then(|m| m.get(key)).cloned().unwrap_or_default();
            if meta("kind") == "reaction" || meta("text").is_empty() {
                return None;
            }
            let author = meta("author");
            let who = match s.store.agent(&author) {
                Some(agent) => agent.name.clone(),
                None => "You".to_owned(),
            };
            Some(Line { id: b.id.clone(), who, ts: meta("ts").parse().unwrap_or(0), text: meta("text") })
        })
        .collect();
    out.sort_by_key(|l| l.ts);
    out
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
                        text(move || line.get().map(|l| l.who).unwrap_or_default())
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(text_view().markdown(move || SharedString::from(line.get().map(|l| l.text).unwrap_or_default())))
            })
            .keys(move || shown.with(|l| l.iter().map(|l| l.id.clone()).collect::<Vec<_>>()))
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
