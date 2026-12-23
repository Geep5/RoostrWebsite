//! What a type's new objects can start as: its templates, and the choice of one beside New.

use std::rc::Rc;

use nsh_base::{button, theme};
use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::types::Object;
use roostr_rt::Task;
use roostr_views::query::DataViewKind;
use roostr_views::templates::{self as rules, Line, Template};

use crate::controls::room;
use crate::live::{act, peek, read};
use crate::props::{menu_row, plain, popped};
use crate::rows::finished;
use crate::settings::{hint, says, sure};
use crate::table::{follow_commits, open};

/// The templates of the type `of` names, kept up to date.
fn listed(of: Memo<Option<String>>) -> Signal<Vec<Template>> {
    let found = signal(Vec::new());
    let owner = Owner::current();
    let load = move || {
        let Some(id) = of.get_untracked() else { return found.set(Vec::new()) };
        let asked = act(|s| rules::of_type(&id, s));
        owner.run(|| {
            spawn(async move {
                match asked.await {
                    // Another type was chosen meanwhile.
                    Ok(_) if of.get_untracked().as_ref() != Some(&id) => {}
                    Ok(all) if found.with_untracked(|f| *f != all) => found.set(all),
                    Ok(_) => {}
                    Err(why) => log::error!("templates: {why:#}"),
                }
            })
        });
    };
    effect(move || {
        of.with(|_| ());
        owner.run(|| spawn(async move { load() }));
    });
    follow_commits(load);
    found
}

fn named(t: &Template) -> String {
    if t.name.is_empty() { "Untitled".to_owned() } else { t.name.clone() }
}

/// The one new objects of the type `of` start as by themselves.
fn usual(of: Memo<Option<String>>) -> Memo<String> {
    computed(move || {
        read(|s| {
            let id = of.get()?;
            let known = || s.store.types.iter().find(|t| t.id == id).map(|t| t.default_template_id.clone());
            s.store.object(&id).map(|o| o.field_str("default_template_id").to_owned()).or_else(known)
        })
        .unwrap_or_default()
    })
}

/// Beside New, when what it makes has templates: which of them to start with, or none.
pub(crate) fn choice(view_id: Rc<str>, kind: DataViewKind, make: impl Fn(Option<String>) + 'static) -> impl IntoElement {
    let of = computed(move || read(|s| s.store.object(&view_id).and_then(|o| rules::type_of(&o, kind, s))));
    let (all, usual) = (listed(of), usual(of));
    let opened = signal(false);
    let make = Rc::new(make);
    when(move || all.with(|a| !a.is_empty()), move || {
        let make = make.clone();
        let sign = view().label("New from a template").px(px(6.0)).child(text("▾").text_size(px(20.0)).text_color(|| theme().primary));
        popped(opened, sign, move || {
            let row = |id: Option<String>, name: String| {
                let make = make.clone();
                menu_row(move || {
                    opened.set(false);
                    make(id.clone());
                })
                .child(plain(name))
                .into_element()
            };
            let star = |t: &Template| if usual.with_untracked(|u| *u == t.id) { " ★" } else { "" };
            let mut rows = vec![row(None, "Blank".to_owned())];
            rows.extend(all.get().iter().map(|t| row(Some(t.id.clone()), format!("{}{}", named(t), star(t)))));
            view().child(rows)
        })
    })
}

/// A type's templates: a small preview of each, and what can be done with it.
pub(crate) fn gallery(type_id: Rc<str>) -> impl IntoElement {
    let id = type_id.to_string();
    let of = computed(move || Some(id.clone()));
    let (all, usual) = (listed(of), usual(of));
    let count = move || {
        SharedString::from(all.with(|a| if a.is_empty() { "Templates".to_owned() } else { format!("Templates {}", a.len()) }))
    };
    let sign = text(count).text_size(px(12.5)).px(px(7.0)).text_color(|| theme().muted_foreground);
    popped(signal(false), sign, move || {
        let trouble = signal(String::new());
        let of = type_id.clone();
        let add = {
            let of = of.clone();
            move || {
                let Some(object) = peek(|s| s.store.object(&of)) else { return };
                let made = act(|s| rules::add(&object, "New template", s));
                spawn(async move {
                    match made.await {
                        Ok(id) => open(id),
                        Err(why) => trouble.set(why.to_string()),
                    }
                });
            }
        };
        view()
            .w(move || room(500.0))
            .p(px(8.0))
            .gap(px(10.0))
            .child(hint("New objects start as the one with the star. The arrow beside New picks another."))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(10.0))
                    .child(each(move || all.get(), |t| (t.id.clone(), t.name.clone()), move |t, _| card(of.clone(), t.get_untracked(), usual, trouble)))
                    .child(
                        button()
                            .w(px(150.0))
                            .min_h(px(120.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(9.0))
                            .border_1()
                            .border_color(|| theme().border)
                            .hover(|s| s.border_color(|| theme().primary))
                            .on_press(add)
                            .child(hint("+ New template")),
                    ),
            )
            .child(says(trouble, true))
    })
}

fn card(of: Rc<str>, t: Template, usual: Memo<String>, trouble: Signal<String>) -> impl IntoElement {
    let lines = signal(Vec::<Line>::new());
    let asked = peek(|s| s.store.fetch_object(&t.id));
    spawn(async move {
        match asked.await {
            Ok(tpl) => lines.set(rules::preview(&tpl)),
            Err(why) => trouble.set(why.to_string()),
        }
    });
    let (id, mine, name) = (t.id.clone(), t.id.clone(), named(&t));
    let on = computed(move || usual.with(|u| *u == mine));
    let (star, twin, gone) = (t.id.clone(), t, id.clone());
    // Does something to it; closing the menu does not stop that.
    let run = move |what: &dyn Fn(&Object, &mut State) -> Task<anyhow::Result<()>>| {
        let Some(object) = peek(|s| s.store.object(&of)) else { return };
        let done = finished(act(|s| what(&object, s)));
        spawn(async move { trouble.set(done.await.err().map(|why| why.to_string()).unwrap_or_default()) });
    };
    let (set, copy) = (run.clone(), run.clone());
    view()
        .w(px(150.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(move || if on.get() { theme().primary } else { theme().border })
        .overflow_hidden()
        .child(
            button()
                .accessibility_label(format!("Open {name}"))
                .h(px(90.0))
                .p(px(10.0))
                .gap(px(3.0))
                .overflow_hidden()
                .on_press(move || open(id.clone()))
                .child(dynamic(move || {
                    let all: Vec<AnyElement> = lines.with(|l| l.iter().map(line).collect());
                    let empty = all.is_empty().then(|| small("Empty".to_owned()));
                    Some(view().gap(px(3.0)).child(empty).child(all))
                })),
        )
        .child(plain(name).number_of_lines(1).px(px(10.0)).py(px(4.0)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .px(px(4.0))
                .pb(px(4.0))
                .child(does(move || if on.get() { "★" } else { "☆" }, "Start new objects as this one", move || {
                    set(&|of, s| rules::set_default(of, &star, s));
                }))
                .child(does(|| "⧉", "Duplicate this template", move || {
                    copy(&|of, s| {
                        let made = rules::duplicate(of, &twin, s);
                        s.rt.spawn(async move |_| made.await.map(drop))
                    });
                }))
                .child(view().flex_1())
                .child(sure("🗑", "Delete?", move || run(&|of, s| rules::remove(of, &gone, s)))),
        )
}

fn does(sign: impl Fn() -> &'static str + 'static, name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .size(px(28.0))
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .hover(|s| s.bg(|| theme().accent))
        .accessibility_label(name)
        .tooltip(crate::tips::tip(name))
        .on_press(press)
        .child(text(move || SharedString::from(sign())).text_size(px(14.0)).text_color(|| theme().muted_foreground))
}

fn small(line: String) -> Text {
    text(line).text_size(px(9.0)).number_of_lines(1).text_color(|| theme().muted_foreground)
}

/// A line of a preview.
fn line(line: &Line) -> AnyElement {
    match line {
        Line::Divider => view().h(px(1.0)).bg(|| theme().border).into_element(),
        Line::Head(t) => small(t.clone()).font_weight(FontWeight::BOLD).into_element(),
        Line::Check(t) => small(format!("☐ {t}")).into_element(),
        Line::List(t) => small(format!("• {t}")).into_element(),
        Line::Custom(kind) => small(format!("▤ {kind}")).into_element(),
        Line::Para(t) => small(t.clone()).into_element(),
    }
}
