//! What stands over a view: what the query shows, the views' names, and the buttons for search,
//! filters, sorts, settings and New.

use std::rc::Rc;

use nsh_base::{button, input, theme};
use nsh_core::prelude::*;
use roostr_core::objects::{object_icon, relation_emoji, type_icon};
use roostr_core::relations::{format_glyph, object_space_id};
use roostr_core::types::{ObjectSummary, RelationDef};
use roostr_core::{Fields, State, api};
use roostr_views::bulk;
use roostr_views::config::{self, label_of};
use roostr_views::create::add_with;
use roostr_views::query::{DataViewKind, addable, type_name};
use roostr_views::templates::Template;
use roostr_views::view::Layout;

use crate::motion::Moves;
use crate::live::{act, computed, peek, read};
use crate::pinned::Page;
use crate::props::{Pick, menu_row, picks, plain, popped, popped_at};
use crate::rows::{self, Picked, finished};
use crate::settings::{hint, says};
use crate::shell::{is_phone, touch, words};
use crate::signs::{Sign, sign};
use crate::table::{Entry, getting, mark, open};
use crate::view_settings::{self, leads};
use crate::views_bar::{self, Asked, back, look, rule, side, title, tool};
use crate::{filters, sorts, templates};

/// As wide as a menu wants to be, or as the window leaves it.
pub(crate) fn room(width: f32) -> Length {
    px(width.min(window().width.0 - 24.0)).into()
}

/// The property `key` as a row to pick.
pub(crate) fn prop(key: &str, relations: &[RelationDef], chosen: bool) -> Pick {
    let icon = match relations.iter().find(|r| r.key == key) {
        Some(rel) => peek(|s| relation_emoji(&s.store, rel, None, s.nav.space())).unwrap_or_else(|| format_glyph(&rel.format).to_owned()),
        None => match key {
            "name" => "Aa",
            "type" => "▦",
            "createdAt" | "updatedAt" => "🗓️",
            "serving" => "🖥️",
            "repeat" => "↻",
            _ => "",
        }
        .to_owned(),
    };
    Pick { id: key.to_owned(), icon, name: label_of(relations, key), color: None, chosen }
}

/// How tall the line of a view's names and buttons is.
pub(crate) fn bar_line() -> f32 {
    if is_phone() { 52.0 } else { 58.0 }
}

/// All that stands over the records of `id`, which `search` looks through: what is listed, the
/// line of the views' names, which stays at the top of the page, and the filters.
pub(crate) fn controls(id: Rc<str>, kind: DataViewKind, search: Signal<String>, picked: Picked, entry: Entry, page: Page) -> [AnyElement; 3] {
    let holds = kind == DataViewKind::Collection;
    let asked = Asked::new();
    let seen = views_bar::open_view(&id);
    // A table and a list stand under a line.
    let lined = computed(move || seen.with(|v| matches!(v.layout, Layout::Table | Layout::List)));
    let (bar, about) = (id.clone(), id.clone());
    let chosen = id.clone();
    let buttons = id.clone();
    let inside = || view().px(crate::shell::margin);
    let names = view()
        .min_h(|| px(bar_line()))
        .flex_row()
        .items_center()
        .border_b_1()
        .border_color(move || if lined.get() { theme().border } else { theme().border.opacity(0.0) })
        .child(when(move || picked.any(), move || rows::bar(chosen.clone(), picked, holds)).otherwise(move || {
            line(buttons.clone(), kind, search, entry, asked)
        }));
    [
        inside().child(what(about, kind, entry)).into_element(),
        page.pin(inside().z_index(2).bg(|| theme().background).child(names), || 0.0, 0.0).into_element(),
        inside().child(filters::bar(bar)).into_element(),
    ]
}

/// What a query shows or a type starts from, and how many records there are.
fn what(id: Rc<str>, kind: DataViewKind, entry: Entry) -> impl IntoElement {
    let count = move || {
        SharedString::from(entry.shown.with(|r| match (r.0.asked, r.0.loaded.total) {
            (false, _) => String::new(),
            (true, 1) => "1 object".to_owned(),
            (true, n) => format!("{n} objects"),
        }))
    };
    let first = match kind {
        DataViewKind::Query => Some(kinds(id).into_element()),
        DataViewKind::Collection => None,
        DataViewKind::Type => Some(templates::gallery(id).into_element()),
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .min_h(px(28.0))
        .child(first)
        .child(text(count).text_size(px(12.5)).text_color(|| theme().muted_foreground))
}

/// The views' names and, on the right, the buttons.
fn line(id: Rc<str>, kind: DataViewKind, search: Signal<String>, entry: Entry, asked: Asked) -> impl IntoElement {
    let finding = signal(false);
    let looking = computed(move || finding.get() || search.with(|q| !q.is_empty()));
    let fixed = views_bar::fixed(&id);
    let (names, settings, new) = (id.clone(), id.clone(), id.clone());
    // A phone has room for these two only once they say something, and no search beside them;
    // its settings have both.
    let phone = computed(is_phone);
    let (seen, filter, sort) = (views_bar::open_view(&id), id.clone(), id);
    let filtered = computed(move || !phone.get() || !looking.get() && seen.with(|v| !v.filters.is_empty()));
    let sorted = computed(move || !phone.get() || !looking.get() && seen.with(|v| !v.sorts.is_empty()));
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .child(when(move || !(phone.get() && looking.get()), move || views_bar::names(names.clone(), asked)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(|| px(if touch() { 0.0 } else { 4.0 }))
                .flex_grow(move || if phone.get() && looking.get() { 1.0_f32 } else { 0.0 })
                .child(when(move || looking.get(), move || find(search, finding)).otherwise(move || {
                    tool(Sign::Search, "Search", || false).label("Search this view").on_press(move || finding.set(true))
                }))
                .child(when(move || filtered.get(), move || {
                    filters::control(filter.clone(), |on: Memo<bool>| look(Sign::Filter, move || on.get()))
                }))
                .child(when(move || sorted.get(), move || {
                    sorts::control(sort.clone(), |on: Memo<bool>| look(Sign::Sort, move || on.get()))
                }))
                .child(when(move || !fixed.get(), move || {
                    let (settings, new) = (settings.clone(), new.clone());
                    effect(move || {
                        // Asked for the name once, not each time after.
                        if !asked.open.get() {
                            spawn(async move { asked.naming.set(false) });
                        }
                    });
                    view()
                        .flex_row()
                        .items_center()
                        .child(popped_at(asked.open, Align::Center, tool(Sign::Settings, "View settings", || false), move || {
                            view_settings::menu(settings.clone(), kind, asked)
                        }))
                        .child(start(new, kind, entry))
                })),
        )
}

/// The search field, for as long as it says something or has the caret.
fn find(search: Signal<String>, finding: Signal<bool>) -> impl IntoElement {
    let stop = move || {
        search.set(String::new());
        finding.set(false);
    };
    view()
        .flex_row()
        .items_center()
        .flex_1()
        .h(side)
        .px(px(4.0))
        .rounded(px(6.0))
        .bg(|| theme().muted)
        .child(sign(Sign::Search, 20.0, || theme().muted_foreground))
        .child(
            input()
                .value(move || search.get())
                .on_change(move |q: &str| search.set(q.to_owned()))
                .on_key_press(move |key: &str| {
                    if key == "Escape" {
                        stop();
                    }
                })
                .on_blur(move || finding.set(false))
                // Not when it comes back with what was looked for before.
                .auto_focus(finding.get_untracked())
                .placeholder("Search")
                .label("Search this view")
                .text_size(|| words(13.0))
                .text_color(|| theme().foreground)
                .px(px(4.0))
                .w(px(120.0))
                .flex_grow(|| if is_phone() { 1.0_f32 } else { 0.0 }),
        )
        .child(
            button()
                .accessibility_label("Stop searching")
                .h(side)
                .w(|| px(if touch() { 40.0 } else { 20.0 }))
                .items_center()
                .justify_center()
                .on_press(stop)
                .child(sign(Sign::Cross, 16.0, || theme().muted_foreground)),
        )
}

/// New, and beside it what it makes.
fn start(id: Rc<str>, kind: DataViewKind, entry: Entry) -> impl IntoElement {
    let opened = signal(false);
    // Known before the menu opens, so its rows don't move under the pointer.
    let all = templates::listed(view_settings::type_made(id.clone(), kind));
    let half = || view().h(px(28.0)).justify_center().bg(|| theme().primary);
    let arrow = view()
        .label("New from a template")
        .tooltip(crate::tips::tip("Templates and more"))
        .h(side)
        .w(|| px(if touch() { 40.0 } else { 24.0 }))
        .justify_center()
        .child(half().ml(px(1.0)).items_center().rounded_r(px(14.0)).child(sign(Sign::Down, 16.0, || theme().primary_foreground)));
    view()
        .flex_row()
        .items_center()
        .ml(px(6.0))
        .child(
            button().h(side).justify_center().gives().on_press(move || entry.begin()).child(
                half().pl(px(12.0)).pr(px(8.0)).rounded_l(px(14.0)).child(
                    text("New").text_size(px(14.0)).font_weight(FontWeight::MEDIUM).text_color(|| theme().primary_foreground),
                ),
            ),
        )
        .child(popped_at(opened, Align::End, arrow, move || starts(id.clone(), kind, entry, opened, all)))
}

/// The page of New's menu that shows.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Top,
    Existing,
    Type,
    Template,
}

/// What New can start as, and what it does by itself in this view.
fn starts(id: Rc<str>, kind: DataViewKind, entry: Entry, opened: Signal<bool>, all: Signal<Vec<Template>>) -> impl IntoElement {
    let at = signal(At::Top);
    dynamic(move || {
        let id = id.clone();
        let home = move || at.set(At::Top);
        let page = at.get();
        Some(untracked(|| match page {
            At::Top => view().child(from(id.clone(), kind, entry, opened, all)).child(rule()).child(usual(id, kind, at)).into_element(),
            At::Existing => view().child(back("Existing object", home)).child(existing(id)).into_element(),
            At::Type => view().child(back("Default type", home)).child(view_settings::default_type(id, home)).into_element(),
            At::Template => view().child(back("Default template", home)).child(view_settings::default_template(id, kind, home)).into_element(),
        }))
    })
}

/// Blank, or one of the templates: a press makes a record of it.
fn from(id: Rc<str>, kind: DataViewKind, entry: Entry, opened: Signal<bool>, all: Signal<Vec<Template>>) -> impl IntoElement {
    let row = move |template: Option<String>, name: String| {
        let id = id.clone();
        menu_row(move || {
            opened.set(false);
            make_and_open(&id, kind, Some(template.clone()), entry.trouble);
        })
        .child(plain(name).number_of_lines(1))
        .into_element()
    };
    view().child(title("New from")).child(dynamic(move || {
        let mut rows = vec![row(None, "Blank".to_owned())];
        rows.extend(all.with(|all| all.iter().map(|t| row(Some(t.id.clone()), templates::named(t))).collect::<Vec<_>>()));
        Some(view().child(rows))
    }))
}

fn usual(id: Rc<str>, kind: DataViewKind, at: Signal<At>) -> impl IntoElement {
    let of = id.clone();
    view()
        .child((kind == DataViewKind::Collection).then(|| leads("Existing object", String::new, move || at.set(At::Existing))))
        .child(view_settings::typed_here(&id, kind).then(|| {
            leads("Default type", move || view_settings::default_type_name(&of), move || at.set(At::Type))
        }))
        .child(leads("Default template", view_settings::template_name(id, kind), move || at.set(At::Template)))
}

/// Makes a record the open view would show: named, and from a template (`None`: the usual one,
/// `Some(None)`: none). `done` gets its id, or none for one that opens by itself.
pub(crate) fn make(
    id: &str,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    done: impl Fn(anyhow::Result<Option<String>>) + 'static,
) {
    make_with(id, kind, name, template, Fields::new(), done);
}

/// [`make`], with `own` for where in the view it is made: a board's column, a day.
pub(crate) fn make_with(
    id: &str,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    own: Fields,
    done: impl Fn(anyhow::Result<Option<String>>) + 'static,
) {
    let made = act(|s| {
        let object = views_bar::shown(id, s)?;
        Some(add_with(&object, kind, name, template, own, s))
    });
    if let Some(made) = made {
        let made = finished(made);
        spawn(async move { done(made.await) });
    }
}

pub(crate) fn make_and_open(id: &str, kind: DataViewKind, template: Option<Option<String>>, trouble: Signal<String>) {
    make(id, kind, String::new(), template, move |made| match made {
        Ok(Some(record)) => open(record),
        Ok(None) => {}
        Err(why) => trouble.set(why.to_string()),
    });
}

/// The types a query shows: each opens on a press and can be taken away, others can be added.
fn kinds(id: Rc<str>) -> impl IntoElement {
    let of = id.clone();
    // Each type's key, its object where the space has it, its icon and its name.
    let shown = computed(move || {
        read(|s| {
            let Some(object) = s.store.object(&of) else { return Vec::new() };
            let space = object_space_id(&s.store, &object.fields);
            let kind = |key: String| {
                let own = s.store.types.iter().find(|t| t.key == key && t.space == space);
                let icon = type_icon(&s.store, &key, &space);
                (own.map(|t| t.id.clone()), icon, type_name(s, &key), key)
            };
            config::sources(&object.fields).into_iter().map(kind).collect()
        })
    });
    let opened = signal(false);
    let named = move || {
        SharedString::from(shown.with(|all| match all.len() {
            0 => "All objects".to_owned(),
            _ => all.iter().map(|k| k.2.as_str()).collect::<Vec<_>>().join(", "),
        }))
    };
    let sign_ = view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .h(|| px(if touch() { 40.0 } else { 24.0 }))
        .child(text(named).text_size(px(12.5)).number_of_lines(1).flex_shrink(1.0).text_color(|| theme().muted_foreground))
        .child(sign(Sign::Down, 16.0, || theme().muted_foreground));
    popped(opened, sign_, move || {
        let id = id.clone();
        let save = move |keys: Vec<String>| {
            act(|s| api::note::set_field(&id, "setOf", config::sources_value(&keys), s).detach_and_log_err(&s.rt));
        };
        let without = save.clone();
        let keys = move || shown.with_untracked(|all| all.iter().map(|k| k.3.clone()).collect::<Vec<_>>());
        view()
            .child(view().px(px(8.0)).py(px(4.0)).child(hint("What this query shows")))
            .child(each(move || shown.get(), |k| k.3.clone(), move |kind, _| {
                let (object, icon, name, key) = kind.get_untracked();
                let without = without.clone();
                view()
                    .flex_row()
                    .items_center()
                    .child(
                        menu_row(move || {
                            if let Some(object) = object.clone() {
                                opened.set(false);
                                open(object);
                            }
                        })
                        .flex_1()
                        .gap(px(6.0))
                        .child(mark(&icon))
                        .child(plain(name.clone())),
                    )
                    .child(cross(format!("Stop showing {name}"), move || {
                        without(keys().into_iter().filter(|k| *k != key).collect());
                    }))
            }))
            .child(picks(
                move |q| read(|s| shown.with(|on| types_named(q, &[], s).into_iter().filter(|p| !on.iter().any(|k| k.3 == p.id)).collect())),
                move |p| save(keys().into_iter().chain([p.id]).collect()),
                None,
            ))
    })
}

/// Puts objects the space has in the collection, one after another.
fn existing(id: Rc<str>) -> impl IntoElement {
    let (of, to) = (id.clone(), id.clone());
    let trouble = signal(String::new());
    let space = peek(|s| s.store.object(&id).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default());
    let all = move |q: &str| {
        read(|s| {
            let Some(collection) = s.store.object(&of) else { return Vec::new() };
            let named = |o: &&ObjectSummary| o.name.to_lowercase().contains(q);
            let pick = |o: &ObjectSummary| Pick {
                id: o.id.clone(),
                icon: object_icon(&s.store, &o.icon, &o.type_key, &o.channel_id),
                name: if o.name.is_empty() { "Untitled".to_owned() } else { o.name.clone() },
                color: None,
                chosen: false,
            };
            addable(&collection, s).into_iter().filter(named).map(pick).collect()
        })
    };
    let add = move |p: Pick| {
        let added = peek(|s| bulk::add_to(to.to_string(), vec![p.id], s));
        spawn(async move { trouble.set(added.await.err().map(|why| why.to_string()).unwrap_or_default()) });
    };
    view().child(picks(all, add, None)).child(getting(space)).child(says(trouble, true))
}

pub(crate) fn cross(name: impl Into<SharedString>, press: impl Fn() + 'static) -> impl IntoElement {
    let name = name.into();
    let said = name.to_string();
    button()
        .size(|| px(if touch() { 40.0 } else { 24.0 }))
        .items_center()
        .justify_center()
        .accessibility_label(name)
        .tooltip(crate::tips::says(move || said.clone()))
        .on_press(press)
        .child(sign(Sign::Cross, 16.0, || theme().muted_foreground))
}

/// The open space's types.
pub(crate) fn types_named(q: &str, on: &[String], s: &State) -> Vec<Pick> {
    let space = s.nav.space();
    let here = s.store.types.iter().filter(|t| t.space == space && t.name.to_lowercase().contains(q));
    here.map(|t| Pick { id: t.key.clone(), icon: type_icon(&s.store, &t.key, space), name: t.name.clone(), color: None, chosen: on.contains(&t.key) })
        .collect()
}
