//! Picking an emoji: every emoji with a search, and for an icon also a picture.

use std::rc::Rc;

use nsh_base::{EmojiAnnotation, EmojiGroupLabels, EmojiPickerEvent, emoji_picker, theme};
use nsh_core::prelude::*;
use roostr_props::icon::{self, WORDS};

use crate::files::{self, Want};
use crate::live::peek;
use crate::settings::{field, line, quiet, says};
use crate::shell::is_phone;

/// Every emoji in its groups, with a search. `pick` gets the one pressed, chosen with Return or
/// pasted; closing what holds the picker is the caller's. It has a size of its own: put it in a
/// `popped` menu.
pub(crate) fn picker(pick: impl Fn(String) + 'static) -> impl IntoElement {
    let mut groups = EmojiGroupLabels::default();
    groups.smileys_emotion = Some("Smileys".into());
    groups.people_body = Some("People".into());
    groups.animals_nature = Some("Animals and nature".into());
    groups.food_drink = Some("Food and drink".into());
    groups.travel_places = Some("Travel and places".into());
    groups.activities = Some("Activities".into());
    groups.objects = Some("Objects".into());
    groups.symbols = Some("Symbols".into());
    groups.flags = Some("Flags".into());
    let words: Vec<EmojiAnnotation> =
        WORDS.iter().map(|(emoji, name, words)| EmojiAnnotation::new(*emoji, *name).keywords(words.split(' '))).collect();
    let pick = Rc::new(pick);
    let pasted = pick.clone();
    emoji_picker()
        .group_labels(groups)
        .annotations(words)
        // The newest a system's own font has.
        .emoji_version("17.0")
        .placeholder("Search, or paste an emoji…")
        .accessibility_label("Emoji")
        .search_accessibility_label("Search emoji")
        .auto_focus(!untracked(is_phone))
        .on_select(move |e: &EmojiPickerEvent| {
            if let EmojiPickerEvent::Select(emoji, ..) = e {
                pick(emoji.to_string());
            }
        })
        .on_query_change(move |query: &SharedString| {
            if icon::is_emoji(query) {
                pasted(query.trim().to_owned());
            }
        })
        .search_bar_class("m-2 h-8 flex-row items-center rounded-lg bg-accent px-2.5")
        .search_class("flex-1 text-[13px] text-foreground placeholder:text-muted-foreground")
        .row_class("px-2")
        .group_class("px-3 pt-2.5 pb-1 text-[11px] font-semibold text-muted-foreground")
        .item_class("size-[38px] items-center justify-center rounded-md text-[22px] hover:bg-accent focus:bg-accent")
        .empty(
            text("No emoji by that name. You can paste any.")
                .text_size(px(12.5))
                .p(px(14.0))
                .text_color(|| theme().muted_foreground),
        )
        .w(px(324.0))
        .h(px(330.0))
}

/// What an object's icon can be: an emoji, a picture from a file or by its address, or none:
/// `pick` gets "" then.
pub(crate) fn icons(pick: impl Fn(String) + 'static) -> impl IntoElement {
    let pick: Rc<dyn Fn(String)> = Rc::new(pick);
    let trouble = signal(String::new());
    let adding = signal(false);
    let address = signal(String::new());
    let (random, none, pictured, addressed) = (pick.clone(), pick.clone(), pick.clone(), pick.clone());
    let choose = move || {
        trouble.set(String::new());
        let pick = pictured.clone();
        spawn(async move {
            let Some(file) = files::choose(Want::Picture).await.into_iter().next() else { return };
            adding.set(true);
            let made = peek(|s| s.rt.background(async move { icon::from_picture(&file.name, &file.bytes) })).await;
            adding.set(false);
            match made {
                Ok(icon) => pick(icon),
                Err(why) => trouble.set(why.to_string()),
            }
        });
    };
    let use_address = move |at: String| match icon::is_address(&at) {
        true => addressed(at),
        false => trouble.set("A picture's address starts with https://".to_owned()),
    };
    // Lighter than the menu they are on.
    let button = |b: nsh_base::ButtonElement| b.bg(|| theme().accent);
    view()
        .child(
            view()
                .gap(px(8.0))
                .px(px(8.0))
                .pt(px(8.0))
                .child(
                    line()
                        .child(button(quiet("Random", move || random(any().to_owned()))))
                        .child(button(quiet(move || SharedString::from(if adding.get() { "Adding…" } else { "Choose a picture" }), choose)).disabled(move || adding.get()))
                        .child(button(quiet("Remove", move || none(String::new())))),
                )
                .child(field(address, "Or a picture's address", use_address).bg(|| theme().accent))
                .child(says(trouble, true)),
        )
        .child(picker(move |emoji| pick(emoji)))
}

/// One of the emoji people often want.
fn any() -> &'static str {
    WORDS[(uuid::Uuid::new_v4().as_u128() % WORDS.len() as u128) as usize].0
}
