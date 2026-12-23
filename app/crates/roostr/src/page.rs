//! An object's page: its icon, its name, and what is under them.

use std::sync::Arc;

use nsh_base::{input, theme};
use nsh_core::prelude::*;
use roostr_core::api;
use roostr_core::store::ObjectSlot;
use roostr_core::types::{Object, Value};

use crate::live::{Typed, act, later, read};
use crate::more::more;
use crate::shell::icon;
use crate::table;

/// The title's height; a page's text leaves this much room (`look`).
pub(crate) const TITLE: f32 = 88.0;

pub(crate) fn page(id: String) -> impl IntoElement {
    let asked = id.clone();
    later(move |s| s.store.ensure_object(&asked));
    let of = id.clone();
    let state = computed(move || {
        read(|s| match s.store.object_slot(&of) {
            Some(ObjectSlot::Ready(_)) => Ok(true),
            Some(ObjectSlot::Failed(why)) => Err(why.clone()),
            _ => Ok(false),
        })
    });
    dynamic(move || match state.get() {
        Err(why) => note(format!("This page can't be opened: {why}")).into_element(),
        Ok(false) => note("Loading…".to_owned()).into_element(),
        Ok(true) => untracked(|| body(&id)).into_element(),
    })
}

fn note(line: String) -> impl IntoElement {
    text(line).p(px(24.0)).text_color(|| theme().muted_foreground)
}

fn object(id: &str) -> Option<Arc<Object>> {
    read(|s| s.store.object(id))
}

fn body(id: &str) -> impl IntoElement {
    if read(|s| s.store.space(id).is_some()) {
        return crate::space::page(id.to_owned()).into_element();
    }
    match object(id).and_then(|o| table::kind(&o.type_key)) {
        Some(kind) => view()
            .flex_1()
            .child(head(id.to_owned(), || {}))
            .child(table::table(id.to_owned(), kind))
            .into_element(),
        None => crate::editor::editor(id, false).into_element(),
    }
}

/// What is over a page's body: its cover, its icon and name. Return in the name goes on to
/// `next`.
pub(crate) fn head(id: String, next: impl Fn() + 'static) -> impl IntoElement {
    view().child(crate::cover::cover(id.clone())).child(title(id, next))
}

/// The icon and the name, and what can be done with the object.
fn title(id: String, next: impl Fn() + 'static) -> impl IntoElement {
    let of = id.clone();
    let head = computed(move || {
        object(&of).map(|o| {
            let icon = read(|s| roostr_core::objects::object_icon(&s.store, o.field_str("iconEmoji"), &o.type_key, o.channel()));
            (icon, o.name().to_owned())
        })
    });
    let named = id.clone();
    let stored = computed(move || head.with(|h| h.as_ref().map(|h| h.1.clone()).unwrap_or_default()));
    let typed = Typed::new(stored, move |name| {
        act(|s| {
            let changed = s.store.object(&named).is_some_and(|o| o.name() != name);
            if changed {
                api::note::set_field(&named, "name", Value::string(name), s).detach_and_log_err(&s.rt);
            }
            changed
        })
    });
    let (now, left, done) = (typed.clone(), typed.clone(), typed.clone());
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .h(px(TITLE))
        .px(px(48.0))
        .pt(px(28.0))
        .child(icon(move || head.get().unwrap_or_default(), 34.0))
        .child(
            input()
                .value(move || now.get().unwrap_or_else(|| stored.get()))
                .on_change(move |t: &str| typed.set(t.replace('\n', " ")))
                .on_blur(move || left.done())
                .placeholder("Untitled")
                .label("Name")
                .text_size(px(30.0))
                .font_weight(FontWeight::BOLD)
                .text_color(|| theme().foreground)
                .flex_1()
                .on_submit(move |_: &str| {
                    done.done();
                    next();
                }),
        )
        .child(more(id))
}
