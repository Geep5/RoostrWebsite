//! An object's properties: a row each, under who, when, state, setup and details. A press on a
//! value changes it in place.

use std::collections::HashSet;
use std::rc::Rc;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use nsh_base::{CalendarEntry, CalendarItemKind, Date, OpenChangeReason, PopoverEvent, SheetEvent, calendar, input, popover, sheet, theme};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, relation_emoji, type_glyph};
use roostr_core::options::{TAG_COLORS, add_option, delete_option, rename_option, set_option_color};
use roostr_core::page_find;
use roostr_core::relations::{
    FORMAT_NAMES, create_relation, empty_value_for, format_glyph, object_space_id, space_relations,
};
use roostr_core::store::TypeDef;
use roostr_core::types::{Object, RelationDef, RelationOption, Value, is_locked_tool, repeat_of};
use roostr_core::{State, api};
use roostr_props::credentials::now_ms;
use roostr_props::judged::{Judged, ask_again, judged};
use roostr_props::repeat::NO_REPEAT;
use roostr_props::role::Role;
use roostr_props::rows::{
    SKILL_HELP, alert_hint, date_label, href, is_secret_field, is_set, number_text, object_ids, overdue, own_rows, parse_js_number,
    plain_text, row_label, sections, shown, type_key_of, view_keys,
};
use roostr_rt::Task;
use roostr_views::query::string_items;

use crate::chat::plain_panel;
use crate::motion::{button, AWAY, Moves};
use crate::linked::{label, links, machine, project_folder};
use crate::live::{Typed, act, computed, later, peek, read};
use crate::settings::{hint, line, quiet, says, sure};
use crate::shell::{is_phone, menu_line, touch, words};
use crate::table::{hue, pill, tick_box};

/// A property of one object, being shown or changed.
#[derive(Clone)]
pub(crate) struct Cell {
    pub object: Rc<str>,
    pub rel: Rc<RelationDef>,
    pub locked: bool,
    /// Opened by the press that made it: its field or its menu is ready to use. Runs once Return
    /// has kept what was typed.
    pub opened: Option<Rc<dyn Fn()>>,
    /// Several objects at once, `object` the first of them.
    pub bulk: Option<Bulk>,
}

/// The objects one change goes to, and the value they share.
#[derive(Clone)]
pub(crate) struct Bulk {
    pub shared: Signal<Option<Value>>,
    /// What was changed: the value before, and after.
    changes: UnboundedSender<(Option<Value>, Value)>,
}

impl Bulk {
    /// Writes each change to `ids` once the one before is on all of them: it builds on that.
    pub(crate) fn new(ids: Rc<Vec<String>>, rel: Rc<RelationDef>, shared: Signal<Option<Value>>, trouble: Signal<String>) -> Self {
        let (changes, mut changed) = unbounded::<(Option<Value>, Value)>();
        // To the end, also when the menu is closed.
        Owner::detached().run(|| {
            spawn(async move {
                while let Some((from, to)) = changed.next().await {
                    let set = peek(|s| roostr_views::bulk::set(ids.to_vec(), (*rel).clone(), from, to, s));
                    if let Err(why) = set.await {
                        log::error!("a change to several objects: {why:#}");
                        trouble.try_set(why.to_string());
                    }
                }
            })
        });
        Self { shared, changes }
    }
}

impl Cell {
    /// Its value, followed.
    pub(crate) fn value(&self) -> Option<Value> {
        if let Some(bulk) = &self.bulk {
            return bulk.shared.get();
        }
        read(|s| s.store.object(&self.object).and_then(|o| o.field(&self.rel.key).cloned()))
    }

    pub(crate) fn save(&self, value: Value) {
        if let Some(bulk) = &self.bulk {
            let from = bulk.shared.get_untracked();
            bulk.shared.set(Some(value.clone()));
            let _ = bulk.changes.unbounded_send((from, value));
            return;
        }
        act(|s| api::note::set_field(&self.object, &self.rel.key, value, s).detach_and_log_err(&s.rt));
    }

    /// [`save`](Self::save), saying in `trouble` why it failed; several objects at once say it
    /// themselves.
    fn keep(&self, value: Value, trouble: Signal<String>) {
        if self.bulk.is_some() {
            return self.save(value);
        }
        run(act(|s| api::note::set_field(&self.object, &self.rel.key, value, s)), trouble);
    }

    fn remove(&self) {
        act(|s| api::note::delete_field(&self.object, &self.rel.key, s).detach_and_log_err(&s.rt));
    }

    pub(crate) fn space(&self) -> String {
        peek(|s| match s.store.object(&self.object) {
            Some(o) => object_space_id(&s.store, &o.fields),
            // A cell pressed in a table is there before its whole object.
            None => {
                let own = s.store.summary(&self.object).map(|o| o.channel_id.clone());
                own.filter(|space| !space.is_empty()).unwrap_or_else(|| s.nav.space().to_owned())
            }
        })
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
    // What each run should do is asked for from the moment a repeat is being set.
    let repeating = signal(false);
    effect(move || {
        if repeating.get() {
            spawn(async move {
                added.update(|a| {
                    a.insert(INSTRUCTIONS.to_owned());
                });
            });
        }
    });
    let of = id.clone();
    // A Skill with no software can become a question Jev answers.
    let plain_skill = computed(move || read(|s| s.store.object(&of).is_some_and(|o| o.type_key == "skill" && o.field_str("key").is_empty())));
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
                            .text_size(|| words(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(|| theme().muted_foreground)
                            .pt(px(8.0))
                            .pb(px(2.0))
                    }))
                    .child(when(move || role == Role::When && repeats.get(), move || {
                        named("↻".to_owned(), "Repeat".to_owned())
                            .child(view().flex_1().min_w(px(0.0)).min_h(value_line).justify_center().child(crate::repeat::repeat(timed.clone(), repeating)))
                    }))
                    .child(each(
                        move || section.with(|s| s.1.clone()),
                        |rel| (rel.id.clone(), rel.key.clone(), rel.format.clone()),
                        move |rel, _| {
                            row(Cell {
                                object: object.clone(),
                                rel: Rc::new(rel.get_untracked()),
                                locked: rows.with_untracked(|r| r.1),
                                opened: None,
                                bulk: None,
                            })
                        },
                    ))
            },
        ))
        .child(when(move || plain_skill.get(), || view().pt(px(8.0)).child(hint(SKILL_HELP.replace("**", "").replace('`', "")))))
        .child(add(adder, rows, added))
}

/// What each run of a repeat should do.
const INSTRUCTIONS: &str = "repeat_instructions";

type Sections = Vec<(Role, Vec<RelationDef>)>;

fn rows(object: &Object, viewed: &HashSet<String>, added: &HashSet<String>, s: &State) -> Sections {
    let type_key = type_key_of(object, s);
    let relations: Vec<RelationDef> =
        space_relations(&s.store.relations, &object_space_id(&s.store, &object.fields)).into_iter().cloned().collect();
    let own = own_rows(object, &type_key, &relations);
    let own_keys = own.iter().map(|r| r.key.clone()).collect();
    let shown = shown(viewed, object, &type_key, &relations, &own_keys);
    let runs = added.contains(INSTRUCTIONS) || repeat_of(&object.fields).is_some();
    let mut out = sections(&own, &shown, &type_key, |key| {
        added.contains(key) || is_set(&object.fields, key) || (runs && key == INSTRUCTIONS)
    });
    let asked = |s: &(Role, Vec<RelationDef>)| s.1.iter().any(|r| r.key == INSTRUCTIONS);
    let missing = runs && !out.iter().any(asked);
    if let Some((_, when)) = out.iter_mut().find(|s| s.0 == Role::When) {
        if missing {
            let own = relations.iter().find(|r| r.key == INSTRUCTIONS).cloned();
            when.push(own.unwrap_or_else(|| RelationDef {
                key: INSTRUCTIONS.into(),
                name: "Repeat instructions".into(),
                format: "longtext".into(),
                ..RelationDef::default()
            }));
        }
        when.sort_by_key(|r| match r.key.as_str() {
            INSTRUCTIONS => 0,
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
            "object" => object_ids(value).iter().map(|id| label(id, s).1).collect::<Vec<_>>().join(", "),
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
            .w(|| px(if touch() { 126.0 } else { 118.0 }))
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .min_h(value_line)
            .child(crate::shell::icon(move || (icon.clone(), String::new()), 13.0))
            .child(text(name).text_size(|| words(12.5)).number_of_lines(1).flex_1().text_color(|| theme().muted_foreground)),
    )
}

fn row(cell: Cell) -> impl IntoElement {
    let icon = peek(|s| relation_emoji(&s.store, &cell.rel, None, s.nav.space())).unwrap_or_default();
    let gone = cell.clone();
    // What a login's or a computer's software's Status says is found out, not chosen.
    let told = cell.rel.key == "status"
        && peek(|s| s.store.object(&cell.object).is_some_and(|o| matches!(&*o.type_key, "credential" | "capability")));
    named(icon, row_label(&cell.rel))
        .group()
        .bg(crate::find::wash(page_find::prop_name(&cell.rel.key)))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .min_h(value_line)
                .justify_center()
                .bg(crate::find::wash(page_find::prop_value(&cell.rel.key, 0)))
                .child(editor(cell.clone()))
                .child(note(&cell)),
        )
        .child((!cell.rel.read_only && !cell.locked && !told).then(|| {
            button()
                .accessibility_label(format!("Remove {}", row_label(&cell.rel)))
                .opacity(|| if touch() { 1.0_f32 } else { 0.0 })
                .min_w(|| px(if touch() { 28.0 } else { 0.0 }))
                .min_h(|| px(if touch() { 36.0 } else { 0.0 }))
                .items_center()
                .justify_center()
                .group_hover(|s| s.opacity(1.0))
                .on_press(move || gone.remove())
                .child(text("×").text_color(|| theme().muted_foreground))
        }))
}

/// How sure Jev was of a value it set; a press says which Skill asked, and asks again.
fn note(cell: &Cell) -> impl IntoElement {
    let of = cell.clone();
    let note = computed(move || read(|s| judged(s, &*s.store.object(&of.object)?, &of.rel.key)));
    let (object, key) = (cell.object.clone(), cell.rel.key.clone());
    when(move || note.with(Option::is_some), move || {
        let (object, key) = (object.clone(), key.clone());
        let of = move |f: fn(&Judged) -> &String| SharedString::from(note.with(|n| n.as_ref().map(|n| f(n).clone())).unwrap_or_default());
        let asking = signal(false);
        let trouble = signal(String::new());
        popped(signal(false), hint(move || of(|n| &n.text)), move || {
            let (object, key) = (object.clone(), key.clone());
            let ask = move || {
                let task = peek(|s| ask_again(&object, &key, s));
                asking.set(true);
                trouble.set(String::new());
                Owner::detached().run(|| {
                    spawn(async move {
                        if let Err(why) = task.await {
                            trouble.try_set(why.to_string());
                        }
                        asking.try_set(false);
                    })
                });
            };
            let question = move || {
                let skill = note.with_untracked(|n| n.as_ref().map(|n| n.skill_id.clone())).unwrap_or_default();
                act(|s| navigate(Route::Object(skill), s));
            };
            let name = move || SharedString::from(if asking.get() { "Asking…" } else { "Ask again" });
            let buttons = line()
                .child(quiet(name, ask).disabled(move || asking.get()))
                .child(when(move || note.with(|n| n.as_ref().is_some_and(|n| !n.skill_id.is_empty())), move || quiet("Edit question", question)));
            view().w(px(280.0)).p(px(8.0)).gap(px(8.0)).child(hint(move || of(|n| &n.title))).child(buttons).child(says(trouble, true))
        })
    })
}

/// Runs `task` whether or not its view stays open, saying in `trouble` why it failed.
pub(crate) fn run<T: 'static>(task: Task<anyhow::Result<T>>, trouble: Signal<String>) {
    trouble.try_set(String::new());
    Owner::detached().run(|| {
        spawn(async move {
            if let Err(why) = task.await {
                trouble.try_set(why.to_string());
            }
        })
    });
}

/// A property as a row of a page.
pub(crate) fn inline(object: Rc<str>, rel: RelationDef) -> impl IntoElement {
    view().max_w(px(520.0)).child(row(Cell { object, rel: Rc::new(rel), locked: false, opened: None, bulk: None }))
}

pub(crate) fn plain(line: impl IntoReactive<SharedString>) -> Text {
    text(line).text_size(|| words(13.0)).text_color(|| theme().foreground)
}

pub(crate) fn faint(line: &'static str) -> impl IntoElement {
    text(line).text_size(|| words(13.0)).text_color(|| theme().muted_foreground.opacity(0.6))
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
            let (value, save, of) = (cell.clone(), cell.clone(), cell.clone());
            let on = computed(move || value.value().and_then(|v| v.bool_value) == Some(true));
            let more = computed(move || read(|s| alert_hint(&of.rel.key, &s.store.object(&of.object)?.fields)));
            let tick = button()
                .self_start()
                .disabled(fixed)
                .accessibility_label(row_label(&cell.rel))
                .on_press(move || save.save(Value::bool(!on.get_untracked())))
                .child(tick_box(move || on.get()));
            view().child(tick).child(dynamic(move || more.get().map(hint))).into_element()
        }
        "date" => date(cell, fixed).into_element(),
        "tag" | "status" => options(cell, fixed).into_element(),
        _ if cell.rel.key == "served_by" => machine(cell, fixed).into_element(),
        "object" => links(cell, fixed).into_element(),
        _ if fixed => {
            let (value, format) = (cell.clone(), format.clone());
            let shown = computed(move || plain_text(value.value().as_ref()));
            let line = plain(move || SharedString::from(shown.get())).flex_shrink(1.0);
            view().flex_row().items_center().gap(px(4.0)).child(line).child(opener(format, shown)).into_element()
        }
        "url" | "email" | "phone" => {
            let value = cell.clone();
            let stored = computed(move || plain_text(value.value().as_ref()));
            let field = view().flex_1().min_w(px(0.0)).child(written(cell, "Empty"));
            view().flex_row().items_center().gap(px(4.0)).child(field).child(opener(format, stored)).into_element()
        }
        _ if cell.rel.key == "chat_color" => {
            let value = cell.clone();
            let now = computed(move || plain_text(value.value().as_ref()));
            crate::color::picker(now, "Default grey", "", move |hex| cell.save(Value::string(hex))).into_element()
        }
        // In a table, or for several objects, only its path.
        _ if cell.rel.key == "repo_path" && cell.opened.is_none() && cell.bulk.is_none() => project_folder(cell).into_element(),
        _ => written(cell, "Empty").into_element(),
    }
}

/// Opens a web address, writes to an email, calls a number.
fn opener(format: String, value: Memo<String>) -> impl IntoElement {
    let to = computed(move || value.with(|v| href(&format, v)));
    when(move || to.with(Option::is_some), move || {
        button()
            .accessibility_label("Open")
            .px(px(4.0))
            .on_press(move || {
                if let Some(to) = to.get_untracked() {
                    let _ = open_url(to);
                }
            })
            .child(text("↗").text_size(px(14.0)).text_color(|| theme().primary))
    })
}

/// A value that is typed: kept when the field is left. `empty` is what it says with nothing in it.
pub(crate) fn written(cell: Cell, empty: &'static str) -> impl IntoElement {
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
    let (opened, kept) = (cell.opened.is_some(), cell.opened.clone());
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
        .on_submit(move |_: &str| {
            done.done();
            if let Some(kept) = &kept {
                kept();
            }
        })
        .on_blur(move || left.done())
        .on_content_size_change(move |size: &Size<Points>| height.set(px(size.height.0.clamp(20.0, 220.0))))
        .auto_focus(opened)
        .placeholder(empty)
        .label(label)
        .text_size(|| words(13.0))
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
    let of = cell.object.clone();
    let due = cell.rel.key == "due_date" && cell.bulk.is_none();
    let late = computed(move || due && read(|s| s.store.object(&of).is_some_and(|o| overdue(&o.fields, now_ms()))));
    let shown = dynamic(move || {
        Some(match at.get() {
            Some(ms) if late.get() => plain(date_label(ms)).text_color(|| theme().destructive).into_element(),
            Some(ms) => plain(date_label(ms)).into_element(),
            None => faint("Empty").into_element(),
        })
    });
    if fixed {
        return shown.into_element();
    }
    let clear = cell.clone();
    let clear: Rc<dyn Fn()> = Rc::new(move || clear.save(Value::int(0)));
    let open = signal(cell.opened.is_some());
    days(open, shown, at, move |ms| cell.save(Value::int(ms)), Some(clear)).into_element()
}

/// A day, chosen from a calendar under it.
pub(crate) fn day_picker(open: Signal<bool>, at: Memo<Option<i64>>, pick: impl Fn(i64) + 'static, clear: Option<Rc<dyn Fn()>>) -> impl IntoElement {
    let label = move || match at.get() {
        Some(ms) => plain(date_label(ms)).into_element(),
        None => faint("Empty").into_element(),
    };
    days(open, dynamic(label), at, pick, clear)
}

/// Noon of `day`, so no time zone moves it to another.
fn noon(day: chrono::NaiveDate) -> Option<i64> {
    Some(day.and_hms_opt(12, 0, 0)?.and_local_timezone(chrono::Local).earliest()?.timestamp_millis())
}

/// [`day_picker`] with what is shown given.
fn days(open: Signal<bool>, shown: impl IntoElement, at: Memo<Option<i64>>, pick: impl Fn(i64) + 'static, clear: Option<Rc<dyn Fn()>>) -> impl IntoElement {
    let pick = Rc::new(move |ms| {
        open.set(false);
        pick(ms);
    });
    popped(open, shown, move || {
        let (pick, today, clear) = (pick.clone(), pick.clone(), clear.clone());
        view()
            .child(month(at, move |ms| pick(ms)))
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .child(foot("Today", move || {
                        if let Some(noon) = noon(chrono::Local::now().date_naive()) {
                            today(noon);
                        }
                    }))
                    .child(clear.map(|clear| {
                        foot("Clear", move || {
                            open.set(false);
                            clear();
                        })
                    })),
            )
    })
}

/// A month to choose a day from: `pick` gets its noon.
pub(crate) fn month(at: Memo<Option<i64>>, pick: impl Fn(i64) + 'static) -> impl IntoElement {
    let day = move || {
        let Some(at) = at.get().and_then(chrono::DateTime::from_timestamp_millis) else { return Date::default() };
        Date::Single(Some(at.with_timezone(&chrono::Local).date_naive()))
    };
    calendar()
        .value(day)
        .first_day_of_week(1)
        .on_change(move |next: &Date| {
            if let Date::Single(Some(day)) = next
                && let Some(noon) = noon(*day)
            {
                pick(noon);
            }
        })
        .previous_accessibility_label("Previous month")
        .next_accessibility_label("Next month")
        .item_class("rounded-md hover:bg-accent selected:bg-primary selected:text-primary-foreground disabled:opacity-40")
        .render_item(day_cell)
}

fn foot(name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button().p(px(6.0)).on_press(press).child(text(name).text_size(|| words(12.0)).text_color(|| theme().muted_foreground))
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
    let tall = px(if touch() { 40.0 } else { 28.0 });
    view().min_w(px(if touch() { 40.0 } else { 30.0 })).h(tall).items_center().justify_center().child(text(label).text_size(|| words(12.5)))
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

/// `shown`, with a menu under it that a press opens; on a phone the menu is a sheet.
pub(crate) fn popped<C: IntoElement>(open: Signal<bool>, shown: impl IntoElement, menu: impl Fn() -> C + 'static) -> impl IntoElement {
    popped_at(open, Align::Start, shown, menu)
}

/// [`popped`], the menu lined up with `shown` as `align` says.
pub(crate) fn popped_at<C: IntoElement>(
    open: Signal<bool>,
    align: Align,
    shown: impl IntoElement,
    menu: impl Fn() -> C + 'static,
) -> impl IntoElement {
    let menu = Rc::new(menu);
    let under = menu.clone();
    // Opened again while it still goes, it starts afresh.
    let times = std::cell::Cell::new(0u32);
    let opening = computed(move || {
        if open.get() {
            times.set(times.get() + 1);
        }
        times.get()
    });
    let popover = popover()
        .open(move || Some(open.get() && !is_phone()))
        .on_open_change(move |e: &PopoverEvent| {
            if let PopoverEvent::OpenChange(now, OpenChangeReason::TriggerPress | OpenChangeReason::PressOutside | OpenChangeReason::Cancel) = e {
                open.set(*now);
            }
        })
        .placement(Placement::Bottom)
        .align(align)
        .offset(px(4.0))
        .margin(px(8.0))
        .popup_class(match align {
            Align::Start => "transition duration-150 ease-out origin-top-left",
            Align::End => "transition duration-150 ease-out origin-top-right",
            _ => "transition duration-150 ease-out origin-top",
        })
        .popup_starting_class(AWAY)
        .popup_ending_class(AWAY)
        .trigger(view().cursor_pointer().min_h(px(22.0)).justify_center().child(shown))
        .child(dynamic(move || {
            opening.with(|_| ());
            Some(plain_panel().min_w(px(230.0)).child(untracked(&*under)))
        }));
    view().child(popover).child(when(is_phone, move || {
        let menu = menu.clone();
        sheet()
            .open(move || Some(open.get()))
            .on_open_change(move |e: &SheetEvent| {
                if let SheetEvent::OpenChange(now, _) = e {
                    open.set(*now);
                }
            })
            .close_on_swipe(true)
            // Focus in a field would raise the keyboard.
            .auto_focus(is_desktop())
            .popup_class("max-h-[85%] rounded-t-2xl border-t border-border bg-popover")
            .backdrop_class("bg-black/40")
            .child(dynamic(move || {
                Some(
                    view()
                        .flex_shrink(1.0)
                        .child(view().self_center().w(px(36.0)).h(px(4.0)).my(px(8.0)).rounded(px(2.0)).bg(|| theme().border))
                        .child(
                            scroll().flex_grow(0.0).flex_shrink(1.0).keyboard_taps(KeyboardTaps::Handled).child(
                                view().px(px(12.0)).pt(px(4.0)).pb(|| px(safe_area().bottom.0 + 12.0)).child(untracked(&*menu)),
                            ),
                        ),
                )
            }))
    }))
}

/// A search over what can be picked; what is typed can become a new one (`make`).
pub(crate) fn picks(
    all: impl Fn(&str) -> Vec<Pick> + 'static,
    pick: impl Fn(Pick) + 'static,
    make: Option<(String, Rc<dyn Fn(String)>)>,
) -> impl IntoElement {
    picks_with(all, pick, make, None)
}

/// [`picks`] with a ⋯ on each row that changes the thing itself (`edit`).
fn picks_with(
    all: impl Fn(&str) -> Vec<Pick> + 'static,
    pick: impl Fn(Pick) + 'static,
    make: Option<(String, Rc<dyn Fn(String)>)>,
    edit: Option<Rc<dyn Fn(Pick)>>,
) -> impl IntoElement {
    let placeholder = if make.is_some() { "Search, or name a new one…" } else { "Search…" };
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
    // The row that offers a new one goes as soon as there is one by that name, and would take along
    // what is still to be done with it: that is the whole list's.
    let here = Owner::current();
    let offers = make.map(|(what, make)| {
        let make: Rc<dyn Fn(String)> = Rc::new(move |name| here.run(|| make(name)));
        let named = computed(move || {
            let q = query.with(|q| q.trim().to_owned());
            let taken = found.with(|f| f.iter().any(|p| p.name.to_lowercase() == q.to_lowercase()));
            (!q.is_empty() && !taken).then_some(q)
        });
        (what, make, named)
    });
    // The row the arrow keys are on: Return takes it, or the first.
    let on = signal(None::<usize>);
    let (first, made) = (pick.clone(), offers.clone());
    let submit = move |_: &str| match found.with_untracked(|f| f.get(on.get_untracked().unwrap_or(0)).cloned()) {
        Some(p) => first(p),
        None => {
            if let Some((_, make, named)) = &made
                && let Some(name) = named.get_untracked()
            {
                make(name);
            }
        }
    };
    let scroller = element_ref();
    let step = move |by: isize| {
        let len = found.with_untracked(Vec::len);
        let at = on.get_untracked().map_or(if by > 0 { 0 } else { -1 }, |at| at as isize + by);
        if (0..len as isize).contains(&at) {
            on.set(Some(at as usize));
            // As far down the view as it is in the list: always in sight.
            scroller.scroll_to_index(at as u32, Percentage(at as f32 / len as f32), Points(0.0), false);
        }
    };
    let typing = signal(false);
    // One list can be over another: the arrows are the one's that is typed in.
    let arrows = dynamic(move || {
        if typing.get() {
            let keys = KeyOptions { when: When::Always, repeat: true, ..Default::default() };
            on_key_with("down", keys, move |_| step(1));
            on_key_with("up", keys, move |_| step(-1));
        }
        None::<View>
    });
    view()
        .gap(px(3.0))
        .child(arrows)
        .child(
            input()
                .value(move || query.get())
                .on_change(move |q: &str| {
                    query.set(q.to_owned());
                    on.set(None);
                })
                .on_submit(submit)
                .submit_behavior(SubmitBehavior::Submit)
                .on_focus(move || typing.set(true))
                .on_blur(move || typing.set(false))
                // On a phone the keyboard would cover what there is to pick.
                .auto_focus(!is_phone())
                .placeholder(placeholder)
                .label("Search")
                .text_size(|| words(13.0))
                .text_color(|| theme().foreground)
                .px(px(8.0))
                .h(|| px(if touch() { 40.0 } else { 28.0 })),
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
                let more = edit.clone().map(|edit| {
                    button()
                        .accessibility_label(move || SharedString::from(format!("Edit {}", shown.with(|p| p.as_ref().map(|p| p.name.clone()).unwrap_or_default()))))
                        .px(px(8.0))
                        .h(px(30.0))
                        .justify_center()
                        .on_press(move || {
                            if let Some(p) = shown.get_untracked() {
                                edit(p);
                            }
                        })
                        .child(text("⋯").text_color(|| theme().muted_foreground))
                });
                let row = menu_row(move || {
                    if let Some(p) = shown.get_untracked() {
                        pick(p);
                    }
                })
                .bg(move || if on.get() == Some(at.index()) { theme().accent } else { theme().accent.opacity(0.0) })
                .flex_1()
                .min_w(px(0.0))
                .child(dynamic(move || {
                    let p = shown.get()?;
                    let label = match &p.color {
                        Some(color) => pill(p.name.clone(), color),
                        None => named_object(&p.icon, p.name.clone(), false).into_element(),
                    };
                    Some(view().flex_row().flex_1().items_center().justify_between().child(label).child(p.chosen.then(|| plain("✓"))))
                }));
                view().flex_row().items_center().child(row).child(more)
            }).keyboard_taps(KeyboardTaps::Handled)
            .element_ref(&scroller)
            .estimated_item_size(pick_line())
            .h(move || px((found.with(Vec::len) as f32 * pick_line().0).min(if is_phone() { 400.0 } else { 240.0 }))),
        )
}

/// How tall a property's line is at least.
fn value_line() -> Points {
    px(if touch() { 36.0 } else { 24.0 })
}

pub(crate) fn pick_line() -> Points {
    px(menu_line().0.max(30.0))
}

pub(crate) fn menu_row(press: impl Fn() + 'static) -> nsh_base::ButtonElement {
    button()
        .flex_row()
        .items_center()
        .h(pick_line)
        .px(px(8.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .yields()
        .on_press(press)
}

/// An icon and a name; `bad` when something is wrong with it.
pub(crate) fn named_object(icon: &str, name: String, bad: bool) -> impl IntoElement + use<> {
    let mark = if is_image_icon(icon) {
        image(icon.to_owned()).size(px(15.0)).rounded(px(3.0)).into_element()
    } else {
        // Signs are narrower than emoji: the names under each other start at one line.
        view().min_w(|| words(17.0)).items_center().child(text(icon.to_owned()).text_size(|| words(13.0))).into_element()
    };
    view().flex_row().items_center().gap(px(6.0)).flex_shrink(1.0).min_w(px(0.0)).child(mark).child(
        plain(name).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)).text_color(move || if bad { theme().destructive } else { theme().foreground }),
    )
}

fn options(cell: Cell, fixed: bool) -> impl IntoElement {
    let one = cell.rel.format == "status" || cell.rel.max_count == 1;
    let value = cell.clone();
    let chosen = computed(move || string_items(value.value().as_ref()));
    let options = options_of(&cell.rel);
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
    let open = signal(cell.opened.is_some());
    let trouble = signal(String::new());
    let menu = popped(open, dynamic(shown), move || {
        let save = cell.clone();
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
            save.keep(Value::values(next.iter().map(Value::string).collect()), trouble);
        });
        option_picks(cell.rel.clone(), chosen, choose, trouble)
    });
    view().child(menu).child(says(trouble, true)).into_element()
}

/// The options of `rel` as they are now: one may just have been added.
pub(crate) fn options_of(rel: &Rc<RelationDef>) -> Memo<Vec<RelationOption>> {
    let known = rel.clone();
    computed(move || read(|s| s.store.relations.iter().find(|r| r.id == known.id).unwrap_or(&known).options.clone()))
}

/// The options of `rel`, those `chosen` ticked: to choose by name, to add to, to change.
pub(crate) fn option_picks(
    rel: Rc<RelationDef>,
    chosen: Memo<Vec<String>>,
    choose: Rc<dyn Fn(String)>,
    trouble: Signal<String>,
) -> impl IntoElement {
    let options = options_of(&rel);
    let (add, made) = (rel.clone(), choose.clone());
    let make: Rc<dyn Fn(String)> = Rc::new(move |name| {
        let added = act(|s| add_option(&add, &name, s));
        let made = made.clone();
        trouble.set(String::new());
        spawn(async move {
            match added.await {
                Ok(option) => made(option.text),
                Err(why) => trouble.set(why.to_string()),
            }
        });
    });
    let all = move |q: &str| {
        let chosen = chosen.get();
        options.with(|options| {
            let hit = |o: &&RelationOption| o.text.to_lowercase().contains(q);
            let pick = |o: &RelationOption| Pick {
                id: o.id.clone(),
                icon: String::new(),
                name: o.text.clone(),
                color: Some(o.color.clone()),
                chosen: chosen.contains(&o.text),
            };
            options.iter().filter(hit).map(pick).collect()
        })
    };
    // The option being changed, in place of the list.
    let changing = signal(None::<String>);
    let edit: Rc<dyn Fn(Pick)> = Rc::new(move |p| changing.set(Some(p.id)));
    dynamic(move || {
        let (choose, make, edit, rel) = (choose.clone(), make.clone(), edit.clone(), rel.clone());
        Some(match changing.get() {
            Some(id) => untracked(|| option_editor(rel, id, options, trouble, move || changing.set(None))).into_element(),
            None => untracked(|| picks_with(all, move |p| choose(p.name), Some(("option".to_owned(), make)), Some(edit))).into_element(),
        })
    })
}

/// One option's name and color, and deleting it. What it is renamed to is written on every
/// object that has it.
fn option_editor(
    rel: Rc<RelationDef>,
    id: String,
    options: Memo<Vec<RelationOption>>,
    trouble: Signal<String>,
    back: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    let of = id.clone();
    let now = computed(move || options.with(|o| o.iter().find(|o| o.id == of).cloned()).unwrap_or_default());
    let name = computed(move || now.with(|o| o.text.clone()));
    let saving = signal(false);
    let write = Rc::new(move |task: Task<anyhow::Result<()>>| {
        saving.try_set(true);
        trouble.try_set(String::new());
        Owner::detached().run(|| {
            spawn(async move {
                if let Err(why) = task.await {
                    trouble.try_set(why.to_string());
                }
                saving.try_set(false);
            })
        });
    });
    let typed = {
        let (rel, id, write) = (rel.clone(), id.clone(), write.clone());
        Typed::new(name, move |to| {
            let changed = !to.trim().is_empty() && now.try_get().is_none_or(|o| o.text != to.trim());
            if changed {
                write(act(|s| rename_option(&rel, &id, &to, s)));
            }
            changed
        })
    };
    let (shown, left, done) = (typed.clone(), typed.clone(), typed.clone());
    let field = input()
        .value(move || shown.get().unwrap_or_else(|| name.get()))
        .on_change(move |t: &str| typed.set(t.to_owned()))
        .on_submit(move |_: &str| done.done())
        .on_blur(move || left.done())
        .label("Option name")
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(|| theme().muted)
        .text_size(|| words(13.0))
        .text_color(|| theme().popover_foreground);
    let colors: Vec<AnyElement> = TAG_COLORS
        .iter()
        .map(|c| {
            let (rel, id, write) = (rel.clone(), id.clone(), write.clone());
            button()
                .size(px(20.0))
                .rounded(px(10.0))
                .bg(hue(c.hue).shade(500))
                .border_2()
                .border_color(move || if now.with(|o| o.color == c.name) { theme().foreground } else { theme().popover })
                .accessibility_label(c.name)
                .on_press(move || write(act(|s| set_option_color(&rel, &id, c.name, s))))
                .into_element()
        })
        .collect();
    let gone = back.clone();
    let delete = move || {
        let (rel, id, write, gone) = (rel.clone(), id.clone(), write.clone(), gone.clone());
        sure("Delete option", "Delete it from every object?", move || {
            write(act(|s| delete_option(&rel, &id, s)));
            gone();
        })
    };
    view()
        .w(px(240.0))
        .p(px(4.0))
        .gap(px(8.0))
        .child(menu_row(back).child(plain("‹ Options")))
        .child(field)
        .child(view().flex_row().flex_wrap().gap(px(5.0)).child(colors))
        // A rename still being written would put the option back.
        .child(when(move || saving.get(), || hint("Saving…")).otherwise(delete))
}

/// Adds one of the space's properties, or a new one.
fn add(object: Rc<str>, rows: Memo<(Sections, bool)>, added: Signal<HashSet<String>>) -> impl IntoElement {
    let open = signal(false);
    let sign = text("+ Add property").text_size(|| words(12.5)).text_color(|| theme().muted_foreground);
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

/// What the new property `name` holds, and for objects of which types: then it is made in `space`.
pub(crate) fn formats(name: String, space: String, made: impl Fn(RelationDef) + Clone + 'static) -> impl IntoElement {
    let trouble = signal(String::new());
    let limiting = signal(false);
    let create = {
        let (name, space) = (name.clone(), space.clone());
        Rc::new(move |format: &str, types: &[String]| {
            let created = act(|s| create_relation(&name, format, types, &space, s));
            let made = made.clone();
            trouble.set(String::new());
            spawn(async move {
                match created.await {
                    Ok(rel) => made(rel),
                    Err(why) => trouble.set(why.to_string()),
                }
            });
        })
    };
    let body = dynamic(move || {
        let create = create.clone();
        if limiting.get() {
            let types = signal(Vec::new());
            let flip = move |id: String| types.update(|t| flipped(t, id));
            let make = quiet("Create", move || create("object", &types.get_untracked()));
            let ticks = untracked(|| type_ticks(space.clone(), move || types.get(), flip));
            return Some(view().gap(px(6.0)).child(ticks).child(view().px(px(8.0)).pb(px(6.0)).child(make)).into_element());
        }
        let rows = FORMAT_NAMES.iter().map(|(format, called)| {
            let create = create.clone();
            menu_row(move || if *format == "object" { limiting.set(true) } else { create(format, &[]) })
                .gap(px(8.0))
                .child(plain(format_glyph(format).to_owned()).w(px(20.0)))
                .child(plain((*called).to_owned()))
                .into_element()
        });
        Some(view().child(rows.collect::<Vec<_>>()).into_element())
    });
    let head = plain(format!("{name} holds")).px(px(8.0)).py(px(6.0)).text_color(|| theme().muted_foreground);
    view().child(head).child(body).child(says(trouble, true))
}

/// Puts `id` into `ids`, or takes it out.
pub(crate) fn flipped(ids: &mut Vec<String>, id: String) {
    match ids.iter().position(|i| *i == id) {
        Some(at) => drop(ids.remove(at)),
        None => ids.push(id),
    }
}

/// The types of `space`, ticked where an object property links only those.
pub(crate) fn type_ticks(space: String, chosen: impl Fn() -> Vec<String> + Clone + 'static, flip: impl Fn(String) + 'static) -> impl IntoElement {
    let any = chosen.clone();
    let all = move |q: &str| {
        let chosen = chosen();
        types_of(&space, q).into_iter().map(|(id, _, p)| Pick { chosen: chosen.contains(&id), id, ..p }).collect()
    };
    let says = move || SharedString::from(if any().is_empty() { "Any object can be linked. Pick types to link only those." } else { "Only these types can be linked." });
    view().child(picks(all, move |p| flip(p.id), None)).child(view().px(px(8.0)).child(hint(says)))
}

/// The types of `space` whose name has `q`: each one's id and key, and how it is picked by key.
pub(crate) fn types_of(space: &str, q: &str) -> Vec<(String, String, Pick)> {
    read(|s| {
        let here = s.store.types.iter().filter(|t| t.space.is_empty() || t.space == space);
        let row = |t: &TypeDef| {
            let name = if t.name.is_empty() { &t.key } else { &t.name };
            let icon = if t.icon.is_empty() { type_glyph(&s.store, &t.key, space) } else { t.icon.clone() };
            (t.id.clone(), t.key.clone(), Pick { id: t.key.clone(), icon, name: name.clone(), color: None, chosen: false })
        };
        here.map(row).filter(|t| t.2.name.to_lowercase().contains(q)).collect()
    })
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
                .text_size(|| words(13.0))
                .text_color(|| theme().foreground)
                .on_submit(move |t: &str| {
                    let t = t.trim();
                    name.set((!t.is_empty()).then(|| t.to_owned()));
                })
                .into_element(),
        })
    })
}
