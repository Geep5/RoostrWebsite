//! A property's own page and a type's settings, and deleting a property with its values.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_core::relations::{FORMAT_NAMES, current_space_id};
use roostr_core::types::{Object, QueryRow, RelationDef, Value};
use roostr_core::{State, api};
use roostr_props::property::{self, DEFINITION_HINT, holders, value_line};
use roostr_props::role::{ROLES, role_of_fields};
use roostr_props::rows::{is_secret_field, object_ids, plain_list, row_label};
use roostr_views::query::{row_icon, row_name, type_name};

use crate::motion::button;
use crate::linked::chip;
use crate::live::{act, computed, peek, read};
use crate::props::{Cell, flipped, plain, popped, run, type_ticks, written};
use crate::repeat::part;
use crate::settings::{hint, line, quiet, says};
use crate::table::{follow_commits, mark, open, pill};
use crate::shell::words;

/// What a property object says of the property.
#[derive(Clone, Default, PartialEq)]
struct Def {
    key: String,
    format: String,
    /// The space whose objects are listed: its own, or the open one for a built-in.
    space: String,
    limits: Vec<String>,
}

fn def(object: &Object, s: &State) -> Def {
    let or = |own: &str, other: String| if own.is_empty() { other } else { own.to_owned() };
    Def {
        key: object.field_str("key").to_owned(),
        format: or(object.field_str("format"), "shorttext".to_owned()),
        space: or(object.channel(), current_space_id(s)),
        limits: plain_list(object.field("object_types")),
    }
}

/// The body of the property `id`'s page: what it is for, where it shows, what it links, and
/// every object that has a value for it.
pub(crate) fn property_page(id: String) -> impl IntoElement {
    let trouble = signal(String::new());
    let of = id.clone();
    let what = computed(move || read(|s| s.store.object(&of).map(|o| def(&o, s))).unwrap_or_default());
    let about = RelationDef { key: "description".into(), name: "What it is for".into(), format: "longtext".into(), ..RelationDef::default() };
    let about = Cell { object: id.as_str().into(), rel: Rc::new(about), locked: false, opened: None, bulk: None };

    let of = id.clone();
    let under = computed(move || {
        read(|s| s.store.object(&of).map(|o| role_of_fields(o.field_str("role"), o.field_str("key"))))
    });
    let to = id.clone();
    let roles: Vec<AnyElement> = ROLES
        .into_iter()
        .map(|role| {
            let to = to.clone();
            let set = move || run(act(|s| api::note::set_field(&to, "role", Value::string(role.key()), s)), trouble);
            part(role.label(), move || under.get() == Some(role), set).into_element()
        })
        .collect();

    let rows = signal(None::<Rc<Vec<QueryRow>>>);
    let load = move || {
        let asked = what.with_untracked(|w| (!w.key.is_empty()).then(|| peek(|s| holders(&w.key, &w.space, s))));
        let Some(asked) = asked else { return };
        spawn(async move {
            match asked.await {
                Ok(found) if rows.with_untracked(|r| r.as_deref() != Some(&found)) => rows.set(Some(Rc::new(found))),
                Ok(_) => {}
                Err(why) => trouble.set(why.to_string()),
            }
        });
    };
    load();
    follow_commits(load);
    let count = move || {
        let format = what.with(|w| FORMAT_NAMES.iter().find(|f| f.0 == w.format).map_or(w.format.clone(), |f| f.1.to_owned()));
        SharedString::from(match rows.with(|r| r.as_ref().map(|r| r.len())) {
            None => format!("{format} · Loading…"),
            Some(0) => format!("{format} · No objects have a value for this property yet."),
            Some(1) => format!("{format} · 1 object with a value"),
            Some(n) => format!("{format} · {n} objects with a value"),
        })
    };
    let options = {
        let id = id.clone();
        computed(move || read(|s| s.store.relations.iter().find(|r| r.id == id).map(|r| r.options.clone())).unwrap_or_default())
    };
    let row = move |at: usize| {
        let row = computed(move || rows.with(|r| r.as_ref().and_then(|r| r.get(at).cloned())));
        dynamic(move || {
            let row = row.get()?;
            let def = what.get();
            let value = row.fields.get(&def.key);
            let shown: Vec<AnyElement> = match def.format.as_str() {
                "object" => object_ids(value).into_iter().map(|id| chip(id, || None).into_element()).collect(),
                "tag" | "status" => plain_list(value)
                    .into_iter()
                    .map(|item| {
                        let color = options.with(|o| o.iter().find(|o| o.text == item).map(|o| o.color.clone()));
                        pill(item, &color.unwrap_or_default())
                    })
                    .collect(),
                _ if is_secret_field(&def.key) => vec![plain("••••••••").into_element()],
                format => vec![plain(value_line(value, format)).number_of_lines(1).into_element()],
            };
            let id = row.id.clone();
            let (icon, kind) = peek(|s| (row_icon(s, &row), type_name(s, &row.type_key)));
            let name = button()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .on_press(move || open(id.clone()))
                .child(mark(&icon))
                .child(plain(row_name(&row)).number_of_lines(1).flex_shrink(1.0).font_weight(FontWeight::MEDIUM));
            Some(
                view()
                    .h(px(35.0))
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .border_b_1()
                    .border_color(|| theme().border)
                    .child(name)
                    .child(view().flex_1().min_w(px(0.0)).flex_row().gap(px(4.0)).overflow_hidden().child(shown))
                    .child(view().w(px(90.0)).child(plain(kind).number_of_lines(1).text_color(|| theme().muted_foreground))),
            )
        })
    };
    view()
        .flex_1()
        .min_h(px(0.0))
        .px(crate::shell::margin)
        .pt(px(8.0))
        .gap(px(10.0))
        .child(written(about, DEFINITION_HINT))
        .child(line().gap(px(5.0)).child(hint("Shows under")).child(roles))
        .child(when(move || what.with(|w| w.format == "object"), move || limits(id.clone(), what, trouble)))
        .child(says(trouble, true))
        .child(hint(count))
        .child(list(move || rows.with(|r| r.as_ref().map_or(0, |r| r.len())), move |at| row(at.index())).estimated_item_size(px(35.0)).flex_1())
}

/// Which types an object property links, changed from a list.
fn limits(id: String, what: Memo<Def>, trouble: Signal<String>) -> impl IntoElement {
    let names = move || {
        let limits = what.with(|w| w.limits.clone());
        let name = |id: &String| {
            read(|s| s.store.types.iter().find(|t| t.id == *id).map(|t| format!("{} {}", t.icon, t.name).trim().to_owned()))
        };
        let names: Vec<String> = limits.iter().filter_map(name).collect();
        SharedString::from(if names.is_empty() { "Any object ▾".to_owned() } else { format!("{} ▾", names.join(", ")) })
    };
    let menu = popped(signal(false), plain(names), move || {
        let to = id.clone();
        let flip = move |id: String| {
            let mut next = what.with_untracked(|w| w.limits.clone());
            flipped(&mut next, id);
            let value = Value::values(next.into_iter().map(Value::string).collect());
            run(act(|s| api::note::set_field(&to, "object_types", value, s)), trouble);
        };
        type_ticks(what.with_untracked(|w| w.space.clone()), move || what.with(|w| w.limits.clone()), flip)
    });
    line().child(hint("Links")).child(menu)
}

/// What a type's objects are: each choice, and what it gives them.
const LAYOUTS: [(&str, &str, &str); 2] =
    [("page", "📄 Page", "Title, icon, and blocks"), ("task", "✅ Task", "Checkbox bound to Done")];

/// The settings of the type `id`, over its objects.
pub(crate) fn type_settings(id: String) -> impl IntoElement {
    let trouble = signal(String::new());
    let of = id.clone();
    let now = computed(move || {
        let kept = read(|s| s.store.object(&of).map(|o| o.field_str("layout").to_owned())).unwrap_or_default();
        if kept.is_empty() { "page".to_owned() } else { kept }
    });
    let cards: Vec<AnyElement> = LAYOUTS
        .into_iter()
        .map(|(key, name, about)| {
            let id = id.clone();
            button()
                .px(px(12.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(move || if now.with(|n| n == key) { theme().primary } else { theme().border })
                .hover(|s| s.bg(|| theme().accent))
                .on_press(move || {
                    if now.with_untracked(|n| n != key) {
                        run(act(|s| api::note::set_field(&id, "layout", Value::string(key), s)), trouble);
                    }
                })
                .child(plain(name))
                .child(text(about).text_size(|| words(11.5)).text_color(|| theme().muted_foreground))
                .into_element()
        })
        .collect();
    view().px(crate::shell::margin).pt(px(8.0)).pb(px(12.0)).gap(px(6.0)).child(hint("Layout")).child(line().child(cards)).child(says(trouble, true))
}

/// Asks before a property goes with every value it has: how many objects lose one.
pub(crate) fn delete_property(rel: RelationDef, close: impl Fn() + 'static) -> impl IntoElement {
    let uses = signal(None::<usize>);
    let busy = signal(false);
    let trouble = signal(String::new());
    let counted = peek(|s| property::uses(&rel, s));
    spawn(async move {
        match counted.await {
            Ok(n) => uses.set(Some(n)),
            Err(why) => trouble.set(why.to_string()),
        }
    });
    let title = format!("Delete “{}”?", row_label(&rel));
    let delete = move || {
        busy.set(true);
        trouble.set(String::new());
        let (gone, was) = peek(|s| (property::delete(rel.clone(), s), s.nav.route().clone()));
        Owner::detached().run(|| {
            spawn(async move {
                match gone.await {
                    // Unless the reader went on already.
                    Ok(()) if peek(|s| *s.nav.route() == was) => act(|s| navigate(Route::Home, s)),
                    Ok(()) => {}
                    Err(why) => {
                        trouble.try_set(why.to_string());
                        busy.try_set(false);
                    }
                }
            })
        });
    };
    let name = move || SharedString::from(if busy.get() { "Deleting…" } else { "Delete property" });
    view()
        .w(px(300.0))
        .p(px(10.0))
        .gap(px(10.0))
        .child(plain(title).font_weight(FontWeight::SEMIBOLD))
        .child(hint(move || SharedString::from(property::delete_warning(uses.get()))))
        .child(says(trouble, true))
        .child(
            line()
                .justify_end()
                .child(quiet("Cancel", close).disabled(move || busy.get()))
                .child(
                    button()
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(|| theme().destructive)
                        .opacity(move || if busy.get() || uses.with(Option::is_none) { 0.5_f32 } else { 1.0 })
                        .disabled(move || busy.get() || uses.with(Option::is_none))
                        .on_press(delete)
                        .child(text(name).text_size(|| words(13.0)).text_color(white())),
                ),
        )
}

/// A lock on a type or a property that is Roostr's own; nothing on a person's.
pub(crate) fn lock(id: &str) -> Option<impl IntoElement + use<>> {
    peek(|s| s.store.is_builtin(id))
        .then(|| view().label("Built into Roostr").child(text("🔒").text_size(px(9.0)).opacity(0.6)))
}
