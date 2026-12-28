//! What is over every object's page: its cover, its icon and name, and what has to be said
//! about it.

use std::sync::Arc;

use nsh_base::{input, theme};
use nsh_core::prelude::*;
use roostr_core::objects::object_icon;
use roostr_core::page_find::TITLE;
use roostr_core::types::{Object, Value, field_str, is_builtin_tool, is_locked_tool};
use roostr_core::{State, TypeDef, api};
use roostr_props::icon as icons;

use crate::about::about;
use crate::cover::{cover, run};
use crate::live::{Typed, act, computed, read};
use crate::more::more;
use crate::motion::{button, springs, tap};
use crate::props::popped;
use crate::settings::{hint, says};
use crate::shell::icon;
use crate::table::tick_box;

const LINE: f32 = 38.0;
const SIGN: f32 = 34.0;

/// How tall the head is without a cover, its name on one line.
pub(crate) const TALL: f32 = 28.0 + LINE + 12.0 + crate::about::TALL;

/// What the head shows of an object.
#[derive(Clone, Default, PartialEq)]
struct Shown {
    icon: String,
    name: String,
    /// Whether it is done, for one with a box to tick in its icon's place.
    task: Option<bool>,
    /// Its name and icon are Roostr's own.
    fixed: bool,
}

impl Shown {
    fn of(o: &Object, s: &State) -> Self {
        let kind = match o.type_key.as_str() {
            "template" => template_of(o, s).map(|t| t.key.as_str()).unwrap_or_default(),
            key => key,
        };
        let task = s.store.layout_of(kind) == "task";
        let picture = o.field_str("iconImage");
        let own = if picture.is_empty() { o.field_str("iconEmoji") } else { picture };
        Self {
            icon: object_icon(&s.store, own, &o.type_key, o.channel()),
            name: o.name().to_owned(),
            task: task.then(|| o.field("done").and_then(|v| v.bool_value) == Some(true)),
            fixed: is_builtin_tool(&o.fields),
        }
    }
}

/// The type a template is for.
fn template_of<'a>(o: &Object, s: &'a State) -> Option<&'a TypeDef> {
    let of = field_str(&o.fields, "target_type");
    s.store.types.iter().find(|t| t.id == of)
}

/// The head of `id`'s page. `enter` runs on Return in its name: it goes on into the page.
pub(crate) fn head(id: String, enter: impl Fn() + 'static) -> View {
    let trouble = signal(String::new());
    view()
        .group()
        .child(cover(id.clone()))
        .child(title(id.clone(), enter, trouble))
        .child(about(id.clone()))
        .child(view().px(crate::shell::margin).child(says(trouble, true)))
        .child(notes(id))
}

/// The icon and the name, and what can be done with the object.
fn title(id: String, enter: impl Fn() + 'static, trouble: Signal<String>) -> impl IntoElement {
    let of = id.clone();
    let shown = computed(move || read(|s| s.store.object(&of).map(|o| Shown::of(&o, s)).unwrap_or_default()));
    crate::find::source(&id, 0, move || vec![(TITLE.to_owned(), shown.with(|h| h.name.clone()))], |_| {});
    let (ticked, signed, named) = (id.clone(), id.clone(), id.clone());
    let enter = std::rc::Rc::new(enter);
    view()
        .flex_row()
        .items_start()
        .gap(px(10.0))
        .px(crate::shell::margin)
        .pt(px(28.0))
        .pb(px(12.0))
        .child(
            when(move || shown.with(|h| h.task.is_some()), move || tick(ticked.clone(), shown, trouble))
                .otherwise(move || sign(signed.clone(), shown, trouble)),
        )
        .child(
            when(move || shown.with(|h| h.fixed), move || {
                big(text(move || SharedString::from(shown.with(|h| h.name.clone())))).selectable(true).bg(crate::find::wash(TITLE.to_owned())).rounded(px(6.0)).flex_1()
            })
            .otherwise(move || name(named.clone(), shown, enter.clone())),
        )
        .child(more(id))
}

/// The box that says a task is done.
fn tick(id: String, shown: Memo<Shown>, trouble: Signal<String>) -> impl IntoElement {
    let done = computed(move || shown.with(|h| h.task == Some(true)));
    springs(button())
        .h(px(LINE))
        .w(px(24.0))
        .justify_center()
        .accessibility_label(move || Some(SharedString::from(if done.get() { "Mark as not done" } else { "Mark as done" })))
        .on_press(move || {
            tap(!done.get_untracked(), crate::sound::Cue::Done);
            let set = act(|s| api::note::set_field(&id, "done", Value::bool(!done.get_untracked()), s));
            run(set, trouble);
        })
        .child(tick_box(move || done.get()))
}

/// The icon; a press on it offers others.
fn sign(id: String, shown: Memo<Shown>, trouble: Signal<String>) -> impl IntoElement {
    let drawn = move || view().h(px(LINE)).justify_center().child(icon(move || shown.with(|h| (h.icon.clone(), h.name.clone())), SIGN));
    let open = signal(false);
    when(move || shown.with(|h| h.fixed), drawn).otherwise(move || {
        let id = id.clone();
        popped(open, drawn().label("Change icon"), move || {
            let id = id.clone();
            crate::emoji::icons(move |icon| {
                open.set(false);
                run(act(|s| icons::set(&id, &icon, s)), trouble);
            })
        })
    })
}

fn big<E: Styled>(words: E) -> E {
    words
        .text_size(px(30.0))
        .line_height(px(LINE))
        .font_weight(FontWeight::BOLD)
        .text_color(|| theme().foreground)
}

/// The name, on as many lines as it needs.
fn name(id: String, shown: Memo<Shown>, enter: std::rc::Rc<impl Fn() + 'static>) -> impl IntoElement {
    let stored = computed(move || shown.with(|h| h.name.clone()));
    let typed = Typed::new(stored, move |name| {
        act(|s| {
            let changed = s.store.object(&id).is_some_and(|o| o.name() != name);
            if changed {
                api::note::set_field(&id, "name", Value::string(name), s).detach_and_log_err(&s.rt);
            }
            changed
        })
    });
    let (now, left, done) = (typed.clone(), typed.clone(), typed.clone());
    let tall = signal(px(LINE));
    big(input())
        .value(move || now.get().unwrap_or_else(|| stored.get()))
        // One line however long: what is pasted keeps none of its line breaks.
        .on_change(move |t: &str| typed.set(t.replace('\n', " ")))
        .on_blur(move || left.done())
        .multiline(true)
        .submit_behavior(SubmitBehavior::Submit)
        .on_submit(move |_: &str| {
            done.done();
            enter();
        })
        .on_content_size_change(move |size: &Size<Points>| tall.set(px(size.height.0.max(LINE))))
        .h(move || tall.get())
        .bg(crate::find::wash(TITLE.to_owned()))
        .rounded(px(6.0))
        .placeholder("Untitled")
        .label("Name")
        .flex_1()
}

/// What a person should know before changing a template or a built-in tool.
fn notes(id: String) -> impl IntoElement {
    let lines = computed(move || read(|s| s.store.object(&id).map(|o| said(&o, s)).unwrap_or_default()));
    dynamic(move || {
        let lines = lines.get();
        (!lines.is_empty()).then(|| view().gap(px(6.0)).px(crate::shell::margin).pb(px(12.0)).child(lines.into_iter().map(hint).collect::<Vec<_>>()))
    })
}

fn said(o: &Arc<Object>, s: &State) -> Vec<String> {
    if o.type_key == "template" {
        let of = template_of(o, s).map(|t| t.name.as_str()).filter(|n| !n.is_empty());
        let of = of.map(|n| format!(" for {n}")).unwrap_or_default();
        return vec![format!(
            "A template{of}. New ones start with what is written here, and with its properties where they have none of their own."
        )];
    }
    if is_locked_tool(&o.fields) {
        return vec![
            "A built-in tool of an older Roostr, which runs it from its own code: it can't be changed here. A computer with a newer Roostr makes it one you can change.".to_owned(),
        ];
    }
    let mut out = Vec::new();
    if is_builtin_tool(&o.fields) {
        out.push("A built-in tool. What is written here is what runs, for every agent in the space. If a change breaks it, each computer keeps the last version that worked and says so under Error.".to_owned());
        if o.field("tool_update_available").is_some() {
            out.push("Roostr has a newer version of this tool. This one was changed here, so it was kept.".to_owned());
        }
    }
    out
}
