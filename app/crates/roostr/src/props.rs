//! An object's properties: a row each, under who, when, state, setup and details. A press on a
//! value changes it in place.

use std::collections::HashSet;
use std::rc::Rc;

use nsh_base::{
    CalendarEntry, CalendarItemKind, Date, OpenChangeReason, PopoverEvent, button, calendar, input,
    popover, theme,
};
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, object_icon, relation_emoji};
use roostr_core::options::add_option;
use roostr_core::page_find;
use roostr_core::relations::{
    FORMAT_NAMES, create_relation, empty_value_for, format_glyph, object_space_id, space_relations,
};
use roostr_core::serving::{MachineRow, fetch_machines, machine_name};
use roostr_core::types::{Object, RelationDef, Value, is_locked_tool, repeat_of};
use roostr_core::{State, api};
use roostr_props::repeat::NO_REPEAT;
use roostr_props::role::Role;
use roostr_props::rows::{
    allowed_type_keys, create_type, date_label, is_secret_field, is_set, number_text, object_ids,
    own_rows, parse_js_number, plain_text, row_label, sections, shown, type_key_of, view_keys,
};
use roostr_views::query::{link_name, string_items};

use crate::chat::panel;
use crate::live::{Typed, act, later, peek, read};
use crate::shell::{listed, token};
use crate::table::{pill, tick_box};

/// A property of one object, being shown or changed.
#[derive(Clone, PartialEq)]
pub(crate) struct Cell {
    pub object: Rc<str>,
    pub rel: Rc<RelationDef>,
    pub locked: bool,
    /// Opened by the press that made it: its field or its menu is ready to use.
    pub opened: bool,
    /// Several objects at once, `object` the first of them.
    pub bulk: Option<Bulk>,
}

/// The objects one change goes to, and the value they share.
#[derive(Clone, PartialEq)]
pub(crate) struct Bulk {
    pub ids: Rc<Vec<String>>,
    pub shared: Signal<Option<Value>>,
    pub trouble: Signal<String>,
}

impl Cell {
    /// Its value, followed.
    fn value(&self) -> Option<Value> {
        if let Some(bulk) = &self.bulk {
            return bulk.shared.get();
        }
        read(|s| s.store.object(&self.object).and_then(|o| o.field(&self.rel.key).cloned()))
    }

    pub(crate) fn save(&self, value: Value) {
        if let Some(bulk) = &self.bulk {
            let (from, trouble) = (bulk.shared.get_untracked(), bulk.trouble);
            bulk.shared.set(Some(value.clone()));
            let set = peek(|s| roostr_views::bulk::set(bulk.ids.to_vec(), (*self.rel).clone(), from, value, s));
            Owner::detached().run(|| {
                spawn(async move {
                    if let Err(why) = set.await {
                        trouble.set(why.to_string());
                    }
                })
            });
            return;
        }
        act(|s| api::note::set_field(&self.object, &self.rel.key, value, s).detach_and_log_err(&s.rt));
    }

    fn remove(&self) {
        act(|s| api::note::delete_field(&self.object, &self.rel.key, s).detach_and_log_err(&s.rt));
    }

    fn space(&self) -> String {
        peek(|s| s.store.object(&self.object).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default())
    }
}

pub(crate) fn properties(id: String) -> impl IntoElement {
    let asked = id.clone();
    later(move |s| s.store.ensure_object(&asked));
    let of = id.clone();
    // What the views it is in show and filter by, asked for again when its type changes.
    let viewed = signal(HashSet::<String>::new());
    let kind = {
        let of = of.clone();
        computed(move || read(|s| s.store.object(&of).map(|o| (o.type_key.clone(), o.channel().to_owned()))))
    };
    effect(move || {
        if kind.get().is_none() {
            return;
        }
        let of = of.clone();
        spawn(async move {
            let keys = act(|s| s.store.object(&of).map(|o| view_keys(&o, s)));
            if let Some(keys) = keys {
                viewed.set(keys.await);
            }
        });
    });
    let of = id.clone();
    // Properties just added show while they are still empty.
    let added = signal(HashSet::<String>::new());
    let rows = computed(move || {
        let rows = |o: &Object, s: &State| (rows(o, &viewed.get(), &added.get(), s), is_locked_tool(&o.fields));
        read(|s| s.store.object(&of).map(|o| rows(&o, s))).unwrap_or_default()
    });
    let repeats = {
        let of = id.clone();
        computed(move || read(|s| s.store.object(&of).is_some_and(|o| !NO_REPEAT.contains(&o.type_key.as_str()))))
    };
    let object: Rc<str> = id.into();
    let adder = object.clone();
    view()
        .gap(px(2.0))
        .px(px(14.0))
        .pb(px(12.0))
        .child(each(
            move || rows.get().0,
            |(role, _)| *role,
            move |section, _| {
                let object = object.clone();
                let timed = object.clone();
                let role = section.with_untracked(|s| s.0);
                view()
                    .child(when(move || section.with(|s| !s.1.is_empty()) || (role == Role::When && repeats.get()), move || {
                        text(role.label())
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(|| theme().muted_foreground)
                            .pt(px(8.0))
                            .pb(px(2.0))
                    }))
                    .child(when(move || role == Role::When && repeats.get(), move || {
                        named("↻".to_owned(), "Repeat".to_owned())
                            .child(view().flex_1().min_w(px(0.0)).child(crate::repeat::repeat(timed.clone())))
                    }))
                    .child(each(
                        move || section.with(|s| s.1.clone()),
                        |rel| (rel.id.clone(), rel.key.clone(), rel.format.clone()),
                        move |rel, _| {
                            row(Cell {
                                object: object.clone(),
                                rel: Rc::new(rel.get_untracked()),
                                locked: rows.with_untracked(|r| r.1),
                                opened: false,
                                bulk: None,
                            })
                        },
                    ))
            },
        ))
        .child(add(adder, rows, added))
}

type Sections = Vec<(Role, Vec<RelationDef>)>;

fn rows(object: &Object, viewed: &HashSet<String>, added: &HashSet<String>, s: &State) -> Sections {
    let type_key = type_key_of(object, s);
    let relations: Vec<RelationDef> =
        space_relations(&s.store.relations, &object_space_id(&s.store, &object.fields)).into_iter().cloned().collect();
    let own = own_rows(object, &type_key, &relations);
    let own_keys = own.iter().map(|r| r.key.clone()).collect();
    let shown = shown(viewed, object, &type_key, &relations, &own_keys);
    // What each run should do is asked for as soon as it repeats.
    let runs = repeat_of(&object.fields).is_some();
    let mut out = sections(&own, &shown, &type_key, |key| {
        added.contains(key) || is_set(&object.fields, key) || (runs && key == "repeat_instructions")
    });
    if let Some((_, when)) = out.iter_mut().find(|s| s.0 == Role::When) {
        when.sort_by_key(|r| match r.key.as_str() {
            "repeat_instructions" => 0,
            "check_first" => 1,
            _ => 2,
        });
    }
    out
}

/// What finding text in the page reads of its properties: their names and what they say.
pub(crate) fn texts(id: &str, s: &State) -> Vec<(String, String)> {
    let Some(object) = s.store.object(id) else { return Vec::new() };
    let mut out = Vec::new();
    for rel in rows(&object, &HashSet::new(), &HashSet::new(), s).into_iter().flat_map(|s| s.1) {
        out.push((page_find::prop_name(&rel.key), row_label(&rel)));
        let value = object.field(&rel.key);
        let line = match rel.format.as_str() {
            _ if is_secret_field(&rel.key) || rel.key == "served_by" => String::new(),
            "checkbox" => String::new(),
            "object" => object_ids(value).iter().map(|id| link_name(&s.store, id)).collect::<Vec<_>>().join(", "),
            "tag" | "status" => string_items(value).join(", "),
            "date" => value.and_then(|v| v.int_value).filter(|ms| *ms != 0).map(date_label).unwrap_or_default(),
            _ => plain_text(value),
        };
        if !line.is_empty() {
            out.push((page_find::prop_value(&rel.key, 0), line));
        }
    }
    out
}

fn named(icon: String, name: String) -> View {
    view().flex_row().items_start().gap(px(8.0)).py(px(3.0)).child(
        view()
            .w(px(118.0))
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .min_h(px(24.0))
            .child(crate::shell::icon(move || (icon.clone(), String::new()), 13.0))
            .child(text(name).text_size(px(12.5)).number_of_lines(1).flex_1().text_color(|| theme().muted_foreground)),
    )
}

fn row(cell: Cell) -> impl IntoElement {
    let icon = peek(|s| relation_emoji(&s.store, &cell.rel, None, s.nav.space())).unwrap_or_default();
    let gone = cell.clone();
    named(icon, row_label(&cell.rel))
        .group()
        .bg(crate::find::wash(page_find::prop_name(&cell.rel.key)))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(24.0))
                .justify_center()
                .bg(crate::find::wash(page_find::prop_value(&cell.rel.key, 0)))
                .child(editor(cell.clone())),
        )
        .child((!cell.rel.read_only && !cell.locked).then(|| {
            button()
                .accessibility_label(format!("Remove {}", row_label(&cell.rel)))
                .opacity(0.0)
                .group_hover(|s| s.opacity(1.0))
                .on_press(move || gone.remove())
                .child(text("×").text_color(|| theme().muted_foreground))
        }))
}

/// A property as a row of a page.
pub(crate) fn inline(object: Rc<str>, rel: RelationDef) -> impl IntoElement {
    view().max_w(px(520.0)).child(row(Cell { object, rel: Rc::new(rel), locked: false, opened: false, bulk: None }))
}

pub(crate) fn plain(line: impl IntoReactive<SharedString>) -> Text {
    text(line).text_size(px(13.0)).text_color(|| theme().foreground)
}

pub(crate) fn faint(line: &'static str) -> impl IntoElement {
    text(line).text_size(px(13.0)).text_color(|| theme().muted_foreground.opacity(0.6))
}

/// A property's value, changed by a press on it.
pub(crate) fn editor(cell: Cell) -> AnyElement {
    let format = cell.rel.format.clone();
    let fixed = cell.rel.read_only || cell.locked;
    if cell.rel.key == "status"
        && let Some(status) = crate::status::status(&cell.object)
    {
        return status;
    }
    match format.as_str() {
        "checkbox" => {
            let (value, save) = (cell.clone(), cell.clone());
            let on = computed(move || value.value().and_then(|v| v.bool_value) == Some(true));
            button()
                .self_start()
                .disabled(fixed)
                .accessibility_label(row_label(&cell.rel))
                .on_press(move || save.save(Value::bool(!on.get_untracked())))
                .child(tick_box(move || on.get()))
                .into_element()
        }
        "date" => date(cell, fixed).into_element(),
        "tag" | "status" => options(cell, fixed).into_element(),
        _ if cell.rel.key == "served_by" => machine(cell, fixed).into_element(),
        "object" => links(cell, fixed).into_element(),
        _ if fixed => {
            let value = cell.clone();
            plain(move || SharedString::from(plain_text(value.value().as_ref()))).into_element()
        }
        _ => written(cell).into_element(),
    }
}

/// A value that is typed: kept when the field is left.
fn written(cell: Cell) -> impl IntoElement {
    let format = cell.rel.format.clone();
    let long = format == "longtext" || cell.rel.key == "error";
    let value = cell.clone();
    let number = format == "number";
    let stored = computed(move || match value.value() {
        Some(v) if number => v.int_value.map(|n| n as f64).or(v.float_value).map(number_text).unwrap_or_default(),
        v => plain_text(v.as_ref()),
    });
    let bad = cell.rel.key == "error";
    let secret = is_secret_field(&cell.rel.key);
    let opened = cell.opened;
    let label = row_label(&cell.rel);
    let height = signal(px(20.0));
    let typed = Typed::new(stored, move |raw| {
        let value = match format.as_str() {
            "number" => match parse_js_number(&raw) {
                Some(n) if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 => Value::int(n as i64),
                Some(n) => Value::float(n),
                None => return false,
            },
            "url" | "email" | "phone" => Value::string(raw.trim()),
            _ => Value::string(raw),
        };
        // Left as it was: nothing to write.
        let changed = untracked(|| cell.value()).unwrap_or_else(|| Value::string("")) != value;
        if changed {
            cell.save(value);
        }
        changed
    });
    let (now, left, done) = (typed.clone(), typed.clone(), typed.clone());
    input()
        .multiline(long)
        .masked(secret)
        .value(move || now.get().unwrap_or_else(|| stored.get()))
        .on_change(move |t: &str| typed.set(t.to_owned()))
        .on_submit(move |_: &str| done.done())
        .on_blur(move || left.done())
        .on_content_size_change(move |size: &Size<Points>| height.set(px(size.height.0.clamp(20.0, 220.0))))
        .auto_focus(opened)
        .placeholder("Empty")
        .label(label)
        .text_size(px(13.0))
        .line_height(px(20.0))
        .h(move || if long { height.get() } else { px(22.0) })
        .text_color(move || if bad { theme().destructive } else { theme().foreground })
}

fn date(cell: Cell, fixed: bool) -> impl IntoElement {
    let value = cell.clone();
    let at = computed(move || {
        let ms = value.value().and_then(|v| v.int_value.or(v.float_value.map(|f| f as i64)));
        ms.filter(|ms| *ms != 0)
    });
    if fixed {
        return dynamic(move || at.get().map(|ms| plain(date_label(ms)))).into_element();
    }
    let clear = cell.clone();
    let clear: Rc<dyn Fn()> = Rc::new(move || clear.save(Value::int(0)));
    let open = signal(cell.opened);
    day_picker(open, at, move |ms| cell.save(Value::int(ms)), Some(clear)).into_element()
}

/// A day, chosen from a calendar under it.
pub(crate) fn day_picker(open: Signal<bool>, at: Memo<Option<i64>>, pick: impl Fn(i64) + 'static, clear: Option<Rc<dyn Fn()>>) -> impl IntoElement {
    let pick = Rc::new(pick);
    let label = move || match at.get() {
        Some(ms) => plain(date_label(ms)).into_element(),
        None => faint("Empty").into_element(),
    };
    let day = move || {
        let Some(at) = at.get().and_then(chrono::DateTime::from_timestamp_millis) else { return Date::default() };
        Date::Single(Some(at.with_timezone(&chrono::Local).date_naive()))
    };
    popped(open, dynamic(label), move || {
        let (pick, clear) = (pick.clone(), clear.clone());
        view()
            .child(
                calendar()
                    .value(day)
                    .on_change(move |next: &Date| {
                        let Date::Single(Some(day)) = next else { return };
                        // Noon, so no time zone moves it to another day.
                        let noon = day.and_hms_opt(12, 0, 0).and_then(|t| t.and_local_timezone(chrono::Local).earliest());
                        if let Some(noon) = noon {
                            open.set(false);
                            pick(noon.timestamp_millis());
                        }
                    })
                    .previous_accessibility_label("Previous month")
                    .next_accessibility_label("Next month")
                    .item_class("rounded-md hover:bg-accent selected:bg-primary selected:text-primary-foreground disabled:opacity-40")
                    .render_item(day_cell),
            )
            .child(clear.map(|clear| {
                button()
                    .p(px(6.0))
                    .on_press(move || {
                        open.set(false);
                        clear();
                    })
                    .child(text("Clear").text_size(px(12.0)).text_color(|| theme().muted_foreground))
            }))
    })
}

fn day_cell(item: &CalendarEntry) -> impl IntoElement + use<> {
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const DAYS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];
    let label = match item.kind {
        CalendarItemKind::Previous => "‹".to_owned(),
        CalendarItemKind::Next => "›".to_owned(),
        CalendarItemKind::Weekday => DAYS[item.value as usize].to_owned(),
        CalendarItemKind::MonthToggle | CalendarItemKind::Month => MONTHS[item.value as usize - 1].to_owned(),
        _ => item.value.to_string(),
    };
    view().min_w(px(30.0)).h(px(28.0)).items_center().justify_center().child(text(label).text_size(px(12.5)))
}

/// A row in a value's menu.
#[derive(Clone, PartialEq)]
pub(crate) struct Pick {
    pub id: String,
    pub icon: String,
    pub name: String,
    /// An option's colour; none for an object.
    pub color: Option<String>,
    pub chosen: bool,
}

/// `shown`, with a menu under it that a press opens.
pub(crate) fn popped<C: IntoElement>(open: Signal<bool>, shown: impl IntoElement, menu: impl Fn() -> C + 'static) -> impl IntoElement {
    popover()
        .open(move || Some(open.get()))
        .on_open_change(move |e: &PopoverEvent| {
            if let PopoverEvent::OpenChange(now, OpenChangeReason::TriggerPress | OpenChangeReason::PressOutside | OpenChangeReason::Cancel) = e {
                open.set(*now);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(4.0))
        .trigger(view().min_h(px(22.0)).justify_center().child(shown))
        .child(dynamic(move || Some(panel().min_w(px(230.0)).child(untracked(&menu)))))
}

/// A search over what can be picked; what is typed can become a new one (`make`).
pub(crate) fn picks(
    all: impl Fn(&str) -> Vec<Pick> + 'static,
    pick: impl Fn(Pick) + 'static,
    make: Option<(String, Rc<dyn Fn(String)>)>,
) -> impl IntoElement {
    let query = signal(String::new());
    let found = computed(move || {
        let q = query.with(|q| q.trim().to_lowercase());
        let mut found = all(&q);
        if !q.is_empty() {
            // Return takes the first: the name typed, then those it starts.
            found.sort_by_key(|p| {
                let name = p.name.to_lowercase();
                (name != q, !name.starts_with(&q))
            });
        }
        found
    });
    let pick = Rc::new(pick);
    let offers = make.map(|(what, make)| {
        let named = computed(move || {
            let q = query.with(|q| q.trim().to_owned());
            let taken = found.with(|f| f.iter().any(|p| p.name.to_lowercase() == q.to_lowercase()));
            (!q.is_empty() && !taken).then_some(q)
        });
        (what, make, named)
    });
    let (first, made) = (pick.clone(), offers.clone());
    let submit = move |_: &str| match found.with_untracked(|f| f.first().cloned()) {
        Some(p) => first(p),
        None => {
            if let Some((_, make, named)) = &made
                && let Some(name) = named.get_untracked()
            {
                make(name);
            }
        }
    };
    view()
        .gap(px(3.0))
        .child(
            input()
                .value(move || query.get())
                .on_change(move |q: &str| query.set(q.to_owned()))
                .on_submit(submit)
                .submit_behavior(SubmitBehavior::Submit)
                .auto_focus(true)
                .placeholder("Search…")
                .label("Search")
                .text_size(px(13.0))
                .text_color(|| theme().foreground)
                .px(px(8.0))
                .h(px(28.0)),
        )
        .child(offers.map(|(what, make, named)| {
            when(move || named.with(Option::is_some), move || {
                let make = make.clone();
                let what = what.clone();
                menu_row(move || {
                    if let Some(name) = named.get_untracked() {
                        make(name);
                    }
                })
                .child(plain(move || SharedString::from(format!("+ New {what} “{}”", named.get().unwrap_or_default()))))
            })
        }))
        .child(
            list(move || found.with(Vec::len), move |at| {
                let shown = computed(move || found.with(|f| f.get(at.index()).cloned()));
                let pick = pick.clone();
                menu_row(move || {
                    if let Some(p) = shown.get_untracked() {
                        pick(p);
                    }
                })
                .child(dynamic(move || {
                    let p = shown.get()?;
                    let label = match &p.color {
                        Some(color) => pill(p.name.clone(), color),
                        None => named_object(&p.icon, p.name.clone()).into_element(),
                    };
                    Some(view().flex_row().flex_1().items_center().justify_between().child(label).child(p.chosen.then(|| plain("✓"))))
                }))
            })
            .estimated_item_size(px(30.0))
            .h(move || px((found.with(Vec::len) as f32 * 30.0).min(240.0))),
        )
}

pub(crate) fn menu_row(press: impl Fn() + 'static) -> nsh_base::ButtonElement {
    button()
        .flex_row()
        .items_center()
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .on_press(press)
}

fn named_object(icon: &str, name: String) -> impl IntoElement + use<> {
    let mark = if is_image_icon(icon) {
        image(icon.to_owned()).size(px(15.0)).rounded(px(3.0)).into_element()
    } else {
        text(icon.to_owned()).text_size(px(13.0)).into_element()
    };
    view().flex_row().items_center().gap(px(6.0)).child(mark).child(plain(name).number_of_lines(1).flex_shrink(1.0))
}

fn options(cell: Cell, fixed: bool) -> impl IntoElement {
    let one = cell.rel.format == "status" || cell.rel.max_count == 1;
    let value = cell.clone();
    let chosen = computed(move || string_items(value.value().as_ref()));
    // The options as they are now: one may just have been added.
    let id = cell.rel.id.clone();
    let known = cell.rel.clone();
    let options = computed(move || {
        read(|s| s.store.relations.iter().find(|r| r.id == id).unwrap_or(&known).options.clone())
    });
    let shown = move || {
        let pills: Vec<AnyElement> = chosen
            .get()
            .into_iter()
            .map(|item| {
                let color = options.with(|o| o.iter().find(|o| o.text == item).map(|o| o.color.clone()));
                pill(item, &color.unwrap_or_default())
            })
            .collect();
        if pills.is_empty() { faint("Empty").into_element() } else { view().flex_row().flex_wrap().gap(px(4.0)).child(pills).into_element() }
    };
    if fixed {
        return dynamic(shown).into_element();
    }
    let open = signal(cell.opened);
    popped(open, dynamic(shown), move || {
        let (save, add) = (cell.clone(), cell.clone());
        let choose = Rc::new(move |name: String| {
            let mut next = chosen.get_untracked();
            match next.iter().position(|n| *n == name) {
                Some(at) => drop(next.remove(at)),
                None if one => next = vec![name],
                None => next.push(name),
            }
            if one {
                open.set(false);
            }
            save.save(Value::values(next.iter().map(Value::string).collect()));
        });
        let made = choose.clone();
        let make: Rc<dyn Fn(String)> = Rc::new(move |name| {
            let added = act(|s| {
                let rel = s.store.relations.iter().find(|r| r.id == add.rel.id).cloned();
                add_option(rel.as_ref().unwrap_or(&add.rel), &name, s)
            });
            let made = made.clone();
            spawn(async move {
                match added.await {
                    Ok(option) => made(option.text),
                    Err(error) => log::error!("add option: {error:#}"),
                }
            });
        });
        let all = move |q: &str| {
            let chosen = chosen.get();
            options.with(|options| {
                let hit = |o: &&roostr_core::types::RelationOption| o.text.to_lowercase().contains(q);
                let pick = |o: &roostr_core::types::RelationOption| Pick {
                    id: o.id.clone(),
                    icon: String::new(),
                    name: o.text.clone(),
                    color: Some(o.color.clone()),
                    chosen: chosen.contains(&o.text),
                };
                options.iter().filter(hit).map(pick).collect()
            })
        };
        picks(all, move |p| choose(p.name), Some(("option".to_owned(), make)))
    })
    .into_element()
}

/// What an object property may link: the objects of its space it is limited to.
fn candidates(cell: &Cell, space: &str, linked: &[String], q: &str, s: &State) -> Vec<Pick> {
    let allowed = allowed_type_keys(s, &cell.rel);
    let here = |of: &str| space.is_empty() || of.is_empty() || of == space;
    let hit = |name: &str| q.is_empty() || name.to_lowercase().contains(q);
    let pick = |id: &str, icon: String, name: &str| Pick {
        id: id.to_owned(),
        icon,
        name: if name.is_empty() { "Untitled".to_owned() } else { name.to_owned() },
        color: None,
        chosen: linked.iter().any(|l| l == id),
    };
    if allowed.iter().any(|k| k == "agent") {
        let agents = s.store.agents.iter().filter(|a| here(&a.channel) && hit(&a.name));
        return agents.map(|a| pick(&a.id, object_icon(&s.store, &a.icon, "agent", &a.channel), &a.name)).collect();
    }
    let system = roostr_core::types::is_system_type;
    s.store
        .summaries
        .iter()
        .filter(|o| if allowed.is_empty() { !system(&o.type_key) } else { allowed.contains(&o.type_key) })
        .filter(|o| here(&o.channel_id) && hit(&o.name))
        .take(if allowed.is_empty() { 50 } else { 500 })
        .map(|o| pick(&o.id, object_icon(&s.store, &o.icon, &o.type_key, &o.channel_id), &o.name))
        .collect()
}

fn links(cell: Cell, fixed: bool) -> impl IntoElement {
    let value = cell.clone();
    let linked = computed(move || object_ids(value.value().as_ref()));
    let one = cell.rel.max_count == 1;
    let save = {
        let cell = cell.clone();
        Rc::new(move |ids: Vec<String>| {
            let key = cell.rel.key.clone();
            cell.save(Value::values(ids.into_iter().map(|id| Value::link(id, key.clone())).collect()));
        })
    };
    let open = signal(cell.opened);
    let shown = move || {
        let pills: Vec<AnyElement> = linked
            .get()
            .into_iter()
            .map(|id| {
                let of = id.clone();
                let label = computed(move || read(|s| (listed(&of, s).0, link_name(&s.store, &of))));
                button()
                    .flex_row()
                    .items_center()
                    .px(px(7.0))
                    .h(px(22.0))
                    .rounded(px(6.0))
                    .max_w(relative(1.0))
                    .overflow_hidden()
                    .bg(|| token("accent"))
                    .on_press(move || {
                        let id = id.clone();
                        act(|s| navigate(Route::Object(id), s));
                    })
                    .child(dynamic(move || {
                        let (icon, name) = label.get();
                        Some(named_object(&icon, name))
                    }))
                    .into_element()
            })
            .collect();
        view().flex_row().flex_wrap().gap(px(4.0)).max_w(relative(1.0)).child(pills)
    };
    if fixed {
        return dynamic(move || Some(shown())).into_element();
    }
    let empty = move || linked.with(Vec::is_empty);
    let sign = dynamic(move || if empty() { faint("Empty").into_element() } else { plain("+").into_element() });
    let menu = popped(open, sign, move || {
        let space = cell.space();
        let (of, made) = (cell.clone(), cell.clone());
        let choose = {
            let save = save.clone();
            Rc::new(move |id: String| {
                let mut next = linked.get_untracked();
                match next.iter().position(|n| *n == id) {
                    Some(at) => drop(next.remove(at)),
                    None if one => next = vec![id],
                    None => next.push(id),
                }
                open.set(false);
                save(next);
            })
        };
        let kind = peek(|s| create_type(s, &made.rel));
        // An agent or a prompt is set up, not just named.
        let plain_kind = !matches!(kind.as_str(), "agent" | "system_prompt");
        let what = peek(|s| s.store.types.iter().find(|t| t.key == kind).map(|t| t.name.to_lowercase()));
        let (added, home) = (choose.clone(), space.clone());
        let make: Rc<dyn Fn(String)> = Rc::new(move |name| {
            let mut fields = roostr_core::Fields::new();
            fields.insert("channel".into(), Value::string(&home));
            let created = act(|s| roostr_core::create::from_type(&name, &kind, fields, s));
            let added = added.clone();
            spawn(async move {
                match created.await {
                    Ok(id) => added(id),
                    Err(error) => log::error!("create: {error:#}"),
                }
            });
        });
        let all = move |q: &str| {
            let linked = linked.get();
            read(|s| candidates(&of, &space, &linked, q, s))
        };
        picks(all, move |p| choose(p.id), plain_kind.then(|| (what.unwrap_or_else(|| "object".into()), make)))
    });
    view().flex_row().flex_wrap().items_center().gap(px(4.0)).child(dynamic(move || Some(shown()))).child(menu).into_element()
}

/// Which computer serves it: stored as the machine's id, picked as the Computer.
fn machine(cell: Cell, fixed: bool) -> impl IntoElement {
    let machines = signal(Vec::<MachineRow>::new());
    let asked = peek(fetch_machines);
    spawn(async move {
        if let Ok((_, all)) = asked.await {
            machines.set(all);
        }
    });
    let value = cell.clone();
    let on = computed(move || plain_text(value.value().as_ref()));
    let shown = move || match on.get() {
        id if id.is_empty() => faint("Empty").into_element(),
        id => plain(machines.with(|m| machine_name(m, &id))).into_element(),
    };
    if fixed {
        return dynamic(shown).into_element();
    }
    let open = signal(cell.opened);
    popped(open, dynamic(shown), move || {
        let save = cell.clone();
        let all = move |q: &str| {
            machines.with(|m| {
                let hit = |m: &&MachineRow| machine_name(std::slice::from_ref(*m), &m.machine_id).to_lowercase().contains(q);
                let pick = |m: &MachineRow| Pick {
                    id: m.machine_id.clone(),
                    icon: "🖥️".to_owned(),
                    name: machine_name(std::slice::from_ref(m), &m.machine_id),
                    color: None,
                    chosen: on.with(|on| *on == m.machine_id),
                };
                m.iter().filter(|m| !m.machine_id.is_empty()).filter(hit).map(pick).collect()
            })
        };
        let pick = move |p: Pick| {
            open.set(false);
            save.save(Value::string(p.id));
        };
        picks(all, pick, None)
    })
    .into_element()
}

/// Adds one of the space's properties, or a new one.
fn add(object: Rc<str>, rows: Memo<(Sections, bool)>, added: Signal<HashSet<String>>) -> impl IntoElement {
    let open = signal(false);
    let sign = text("+ Add property").text_size(px(12.5)).text_color(|| theme().muted_foreground);
    view().pt(px(8.0)).child(popped(open, sign, move || {
        let of = object.clone();
        let space = peek(|s| s.store.object(&of).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default());
        let give = {
            let of = of.clone();
            Rc::new(move |key: &str, format: &str| {
                open.set(false);
                added.update(|a| {
                    a.insert(key.to_owned());
                });
                let value = empty_value_for(format);
                act(|s| api::note::set_field(&of, key, value, s).detach_and_log_err(&s.rt));
            })
        };
        let naming = signal(None::<String>);
        let make: Rc<dyn Fn(String)> = Rc::new(move |name| naming.set(Some(name)));
        let all = move |q: &str| {
            let has: HashSet<String> = rows.with(|r| r.0.iter().flat_map(|s| &s.1).map(|r| r.key.clone()).collect());
            read(|s| {
                space_relations(&s.store.relations, &space)
                    .into_iter()
                    .filter(|r| !r.hidden && !has.contains(&r.key) && !roostr_core::relations::is_reserved_key(&r.key))
                    .filter(|r| row_label(r).to_lowercase().contains(q))
                    .map(|r| Pick { id: r.key.clone(), icon: relation_emoji(&s.store, r, None, &space).unwrap_or_default(), name: row_label(r), color: None, chosen: false })
                    .collect()
            })
        };
        let given = give.clone();
        let pick = move |p: Pick| {
            let format = peek(|s| s.store.relations.iter().find(|r| r.key == p.id).map(|r| r.format.clone()));
            given(&p.id, &format.unwrap_or_default());
        };
        let (all, pick, home) = (Rc::new(all), Rc::new(pick), peek(|s| s.store.object(&of).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default()));
        dynamic(move || {
            let (all, pick, make, give) = (all.clone(), pick.clone(), make.clone(), give.clone());
            Some(match naming.get() {
                Some(name) => formats(name, home.clone(), move |rel| give(&rel.key, &rel.format)).into_element(),
                None => untracked(|| picks(move |q: &str| all(q), move |p| pick(p), Some(("property".to_owned(), make)))).into_element(),
            })
        })
    }))
}

/// What the new property `name` holds: a press makes it in `space`.
pub(crate) fn formats(name: String, space: String, made: impl Fn(RelationDef) + Clone + 'static) -> impl IntoElement {
    let head = plain(format!("{name} holds")).px(px(8.0)).py(px(6.0)).text_color(|| theme().muted_foreground);
    let rows: Vec<AnyElement> = FORMAT_NAMES
        .iter()
        .map(|(format, called)| {
            let (name, space, made) = (name.clone(), space.clone(), made.clone());
            menu_row(move || {
                let created = act(|s| create_relation(&name, format, &[], &space, s));
                let made = made.clone();
                Owner::detached().run(|| {
                    spawn(async move {
                        match created.await {
                            Ok(rel) => made(rel),
                            Err(error) => log::error!("create property: {error:#}"),
                        }
                    })
                });
            })
            .gap(px(8.0))
            .child(plain(format_glyph(format).to_owned()).w(px(20.0)))
            .child(plain((*called).to_owned()))
            .into_element()
        })
        .collect();
    view().child(head).child(rows)
}

/// Makes a property of the open space: its name, then what it holds. `made` gets its id.
pub(crate) fn make_property(made: impl Fn(String) + Clone + 'static) -> impl IntoElement {
    let name = signal(None::<String>);
    dynamic(move || {
        let made = made.clone();
        Some(match name.get() {
            Some(name) => {
                let space = peek(|s| s.nav.space().to_owned());
                formats(name, space, move |rel| made(rel.id)).into_element()
            }
            None => input()
                .auto_focus(true)
                .label("New property")
                .placeholder("Property name")
                .m(px(8.0))
                .h(px(32.0))
                .px(px(8.0))
                .rounded(px(7.0))
                .bg(|| theme().muted)
                .text_size(px(13.0))
                .text_color(|| theme().foreground)
                .on_submit(move |t: &str| {
                    let t = t.trim();
                    name.set((!t.is_empty()).then(|| t.to_owned()));
                })
                .into_element(),
        })
    })
}
