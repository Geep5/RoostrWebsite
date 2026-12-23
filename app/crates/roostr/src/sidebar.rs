//! What the open space holds: its pins with what is in each, then what was edited lately, the
//! space's types and its properties. All of it is one list, so only the lines on screen are made.
//! A wide window has it as its sidebar, a phone as the space's home.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use nsh_base::{button, checkbox, input, theme};
use nsh_core::prelude::*;
use nsh_core::{ObjectPosition, PositionAxis};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{object_icon, type_icon};
use roostr_core::relations::{format_glyph, is_reserved_key, object_space_id, space_relations};
use roostr_core::types::{Fields, Object, QueryRow, Value, is_system_type};
use roostr_core::lite_ui::Notice;
use roostr_core::{State, api, collection, cover, create, lite, lite_ui, pins};
use roostr_views::board;
use roostr_views::config;
use roostr_views::pinned::{
    self, GALLERY_LIMIT, gallery_columns, is_set, link_targets, manual_order, month, query_body, space_rels,
};
use roostr_views::query::{find_rel, row_icon, row_name};

use crate::live::{act, later, peek, read};
use crate::palette::{self, Palette};
use crate::props::{menu_row, popped};
use crate::shell::{card, icon, listed, tool};
use crate::table::follow_commits;
use crate::{files, props};

const WIDTH: &str = "sidebar-width";
const FOLDED: &str = "section-collapsed";
const RECENT: usize = 8;

/// How big the lines are drawn.
#[derive(Clone, Copy)]
pub(crate) struct Size {
    line: f32,
    text: f32,
    small: f32,
    sign: f32,
    /// What is pressed inside a line: a tick, a fold, a +.
    part: f32,
    /// How far a pin's records stand in.
    inset: f32,
}

const POINTER: Size = Size { line: 28.0, text: 13.0, small: 12.0, sign: 14.0, part: 16.0, inset: 34.0 };
/// Lines tall enough for a finger.
pub(crate) const FINGER: Size = Size { line: 44.0, text: 16.0, small: 13.0, sign: 18.0, part: 24.0, inset: 42.0 };

/// What the lines are drawn with.
#[derive(Clone, Copy)]
struct Shown {
    size: Size,
    width: Memo<f32>,
    holds: Holds,
    /// Folds pressed here, shown before the store has them.
    folds: Signal<HashMap<String, bool>>,
    shut: Signal<HashMap<String, bool>>,
}

/// What a pin holds: its object and the records it shows.
#[derive(Clone)]
struct Held {
    object: Arc<Object>,
    rows: Rc<Vec<QueryRow>>,
}

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.object, &other.object) && self.rows == other.rows
    }
}

#[derive(Clone, PartialEq)]
struct Entry {
    id: String,
    icon: String,
    name: String,
    /// A task's tick.
    done: Option<bool>,
    /// Roostr's own: it can't be deleted.
    locked: bool,
}

/// A pinned object's cover and how far down it is looked at.
type Cover = (String, f32);

/// A line of the sidebar.
#[derive(Clone, PartialEq)]
enum Line {
    /// A pinned object; `open` is `None` when it holds nothing to show.
    Pin { id: String, open: Option<bool>, cover: Option<Cover> },
    /// A record of a pin; `moves` when the pin's records keep the order given them.
    Record { pin: String, entry: Entry, moves: bool },
    /// A gallery's records with their covers, and how many it doesn't show.
    Cards { pin: String, cards: Vec<(Entry, Option<Cover>)>, more: usize },
    /// A board's column and how many are in it.
    Column { pin: String, name: String, count: usize },
    Month { pin: String },
    /// A query's records, while this device doesn't have all of its space.
    Partial { pin: String, space: String },
    Section { name: &'static str, open: bool },
    Object(Entry),
    Note(String),
    Gap(u32),
}

impl Line {
    fn key(&self) -> String {
        match self {
            Line::Pin { id, .. } => format!("pin:{id}"),
            Line::Record { pin, entry, .. } => format!("rec:{pin}:{}", entry.id),
            Line::Cards { pin, .. } => format!("cards:{pin}"),
            Line::Column { pin, name, .. } => format!("col:{pin}:{name}"),
            Line::Month { pin } => format!("month:{pin}"),
            Line::Partial { pin, .. } => format!("partial:{pin}"),
            Line::Section { name, .. } => format!("section:{name}"),
            Line::Object(entry) => format!("obj:{}", entry.id),
            Line::Note(line) => format!("note:{line}"),
            Line::Gap(n) => format!("gap:{n}"),
        }
    }
}

/// What a drag in the sidebar carries.
#[derive(Clone, PartialEq)]
pub(crate) enum Carried {
    Space(String),
    Pin(String),
    Record { pin: String, id: String },
}

type Holds = Signal<HashMap<String, Held>>;

fn pinned_ids(s: &State) -> Vec<String> {
    let pins = s.store.space(s.nav.space()).map(|c| c.pinned_ids.clone()).unwrap_or_default();
    pins.into_iter().filter(|id| s.store.summary(id).is_some()).collect()
}

pub(crate) fn sidebar() -> impl IntoElement {
    let width = signal(peek(|s| s.ui.get::<f32>(WIDTH)).unwrap_or(240.0).clamp(180.0, 460.0));
    let from = signal(0.0f32);
    let grip = view()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .right(px(0.0))
        .w(px(5.0))
        .cursor(Cursor::EwResize)
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| from.set(width.get_untracked()))
        .on_responder_move(move |e: &ResponderEvent| {
            width.set((from.get_untracked() + e.gesture.delta.x.0).clamp(180.0, 460.0));
        })
        .on_responder_release(move |_: &ResponderEvent| act(|s| s.ui.set(WIDTH, &width.get_untracked())));
    card()
        .test_id("sidebar")
        .w(move || px(width.get()))
        .child(head())
        .child(notice())
        .child(contents(POINTER, move || width.get()))
        .child(grip)
}

/// The list itself, for a place `width` points wide.
pub(crate) fn contents(size: Size, width: impl Fn() -> f32 + 'static) -> List {
    let shown = Shown {
        size,
        width: computed(width),
        holds: signal(HashMap::new()),
        folds: signal(HashMap::new()),
        shut: signal(peek(|s| s.ui.get(FOLDED)).unwrap_or_default()),
    };
    let Shown { holds, folds, shut, .. } = shown;
    let pins = computed(|| read(pinned_ids));
    let lines = computed(move || {
        let (holds, folds, shut) = (holds.get(), folds.get(), shut.get());
        read(|s| lines(s, &holds, &folds, &shut))
    });
    list(move || lines.with(Vec::len), move |at| {
        let line = computed(move || lines.with(|l| l.get(at.index()).cloned()));
        dynamic(move || {
            let line = line.get()?;
            Some(untracked(|| draw(line, shown)))
        })
    })
    .keys(move || lines.with(|l| l.iter().map(Line::key).collect::<Vec<_>>()))
    .estimated_item_size(px(size.line))
    .flex_1()
    // One loader a pin; it draws nothing.
    .footer(view().child(each(pins, Clone::clone, move |pin, _| {
        hold(pin.get_untracked(), holds);
        view()
    })))
}

fn head() -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .pl(px(14.0))
        .pr(px(8.0))
        .py(px(9.0))
        .child(
            text(|| read(|s| s.store.space(s.nav.space()).map(|c| c.name.clone()).unwrap_or_default()))
                .font_weight(FontWeight::BOLD)
                .number_of_lines(1)
                .flex_1(),
        )
        .child(tool("⋯", "Space settings", || {
            let space = peek(|s| s.nav.space().to_owned());
            go(&space);
        }))
        .child(tool("⌕", "Search", || palette::open(Palette::Find)))
        .child(tool("+", "Create", || palette::open(Palette::Make)))
}

/// What a device that holds only part of the account says about this space.
pub(crate) fn notice() -> impl IntoElement {
    let notice = computed(|| read(|s| lite_ui::ready_notice(s.nav.space(), s)));
    dynamic(move || Some(noticed(notice.get()?)))
}

fn noticed(notice: Notice) -> impl IntoElement {
    let button = notice.action.map(|action| {
        let label = action.label();
        menu_row(move || act(|s| action.run(s))).child(text(label).text_size(px(12.0)).text_color(|| theme().primary))
    });
    view().px(px(14.0)).pb(px(8.0)).gap(px(6.0)).child(small(notice.text)).child(button)
}

/// Keeps what pin `id` holds up to date while it is shown.
fn hold(id: String, holds: Holds) {
    let of = id.clone();
    later(move |s| s.store.ensure_object(&of));
    let owner = Owner::current();
    let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let load = move || {
        let (id, asked) = (id.clone(), asked.clone());
        let task = async move {
            let Ok(object) = act(|s| s.store.fetch_object(&id)).await else { return };
            let body = act(|s| {
                fill(&object, &mut asked.borrow_mut(), s);
                query_body(s, &object)
            });
            let mut rows = match body {
                Some(body) => match act(|s| api::query(body, s)).await {
                    Ok(found) => found.records,
                    Err(why) => return log::error!("a pin's records: {why:#}"),
                },
                None => Vec::new(),
            };
            if let Some(order) = manual_order(&object) {
                collection::sort_by_members(&mut rows, &order);
            }
            let next = Held { object: Arc::new(object), rows: Rc::new(rows) };
            let same = holds.with_untracked(|h| h.get(&id).is_some_and(|h| *h.object == *next.object && h.rows == next.rows));
            if !same {
                holds.update(|h| {
                    h.insert(id, next);
                });
            }
        };
        owner.run(|| spawn(task));
    };
    load();
    follow_commits(load);
}

/// A device holding only part of the account asks for what this pin shows.
fn fill(object: &Object, asked: &mut Vec<String>, s: &mut State) {
    if lite::status(s).is_none() {
        return;
    }
    let ids = match object.type_key.as_str() {
        "collection" => pinned::members(object),
        _ if is_set(object) => {
            let space = object_space_id(&s.store, &object.fields);
            if !lite_ui::space_held(&space, s) {
                lite_ui::ensure_space(&space, s);
            }
            return;
        }
        _ => link_targets(object),
    };
    if !ids.is_empty() && ids != *asked {
        asked.clone_from(&ids);
        lite_ui::fetch(ids, s);
    }
}

fn lines(s: &State, holds: &HashMap<String, Held>, folds: &HashMap<String, bool>, shut: &HashMap<String, bool>) -> Vec<Line> {
    let mut out = Vec::new();
    for (n, id) in pinned_ids(s).into_iter().enumerate() {
        let held = holds.get(&id);
        let calendar = |h: &Held| is_set(&h.object) && config::view_type(&h.object.fields) == "calendar";
        let partial = held.and_then(|h| partly(s, &h.object));
        let holds_any = partial.is_some() || held.is_some_and(|h| !h.rows.is_empty() || calendar(h));
        let folded = folds.get(&id).copied().unwrap_or_else(|| {
            s.store.object(&id).is_none_or(|o| pins::collapsed(&o.fields).unwrap_or(false))
        });
        if n > 0 && matches!(out.last(), Some(Line::Record { .. } | Line::Cards { .. } | Line::Column { .. } | Line::Month { .. } | Line::Partial { .. })) {
            out.push(Line::Gap(n as u32));
        }
        let cover = held.and_then(|h| covered(&h.object.fields));
        out.push(Line::Pin { id: id.clone(), open: holds_any.then_some(!folded), cover });
        match (held.filter(|_| holds_any && !folded), partial) {
            (Some(_), Some(space)) => out.push(Line::Partial { pin: id, space }),
            (Some(held), None) => records(s, &id, held, &mut out),
            (None, _) => {}
        }
    }
    let space = s.nav.space();
    let section = |name: &'static str, out: &mut Vec<Line>| {
        let open = !shut.get(name).copied().unwrap_or(false);
        out.push(Line::Section { name, open });
        open
    };
    if section("recent", &mut out) {
        let pins = s.store.space(space).map(|c| c.pinned_ids.as_slice()).unwrap_or_default();
        let from = out.len();
        let recent = s.store.summaries.iter().filter(|o| {
            o.channel_id == space && !is_system_type(&o.type_key) && !pins.contains(&o.id)
        });
        out.extend(recent.take(RECENT).map(|o| {
            Line::Object(Entry {
                id: o.id.clone(),
                icon: object_icon(&s.store, &o.icon, &o.type_key, space),
                name: or_untitled(&o.name),
                done: (s.store.layout_of(&o.type_key) == "task").then_some(o.done == Some(true)),
                locked: false,
            })
        }));
        if out.len() == from {
            out.push(Line::Note("Nothing yet".to_owned()));
        }
    }
    if section("types", &mut out) {
        out.extend(s.store.types.iter().filter(|t| t.space == space).map(|t| {
            Line::Object(Entry {
                id: t.id.clone(),
                icon: if t.icon.is_empty() { type_icon(&s.store, &t.key, space) } else { t.icon.clone() },
                name: if t.name.is_empty() { t.key.clone() } else { t.name.clone() },
                done: None,
                locked: t.builtin,
            })
        }));
    }
    if section("props", &mut out) {
        let mut found: Vec<Entry> = space_relations(&s.store.relations, space)
            .into_iter()
            .filter(|r| !r.hidden && !is_reserved_key(&r.key))
            .map(|r| Entry {
                id: r.id.clone(),
                icon: r.icon_emoji.clone().filter(|i| !i.is_empty()).unwrap_or_else(|| format_glyph(&r.format).to_string()),
                name: if r.name.is_empty() { r.key.clone() } else { r.name.clone() },
                done: None,
                locked: s.store.builtin_ids.contains(&r.id),
            })
            .collect();
        found.sort_by_key(|e| e.name.to_lowercase());
        out.extend(found.into_iter().map(Line::Object));
    }
    out
}

fn covered(fields: &Fields) -> Option<Cover> {
    Some((cover::cover_file(fields)?, cover::cover_y(fields)))
}

/// The space a query looks in, while this device holds only part of it.
fn partly(s: &State, object: &Object) -> Option<String> {
    if !is_set(object) || object.type_key == "collection" {
        return None;
    }
    let space = object_space_id(&s.store, &object.fields);
    (!lite_ui::space_held(&space, s)).then_some(space)
}

fn or_untitled(name: &str) -> String {
    if name.is_empty() { "Untitled".to_owned() } else { name.to_owned() }
}

/// The lines of what a pin holds, as its object's view shows it.
fn records(s: &State, pin: &str, held: &Held, out: &mut Vec<Line>) {
    let fields = &held.object.fields;
    let entry = |r: &QueryRow| Entry {
        id: r.id.clone(),
        icon: row_icon(s, r),
        name: row_name(r),
        done: (s.store.layout_of(&r.type_key) == "task")
            .then(|| r.fields.get("done").and_then(|v| v.bool_value) == Some(true)),
        locked: false,
    };
    match config::view_type(fields) {
        "calendar" if is_set(&held.object) => out.push(Line::Month { pin: pin.to_owned() }),
        "kanban" if is_set(&held.object) => {
            let relations = space_rels(s, &held.object);
            let Some(rel) = find_rel(&relations, config::group_key(fields)) else { return };
            out.extend(board::columns(rel).into_iter().filter_map(|column| {
                let count = board::cards_for(&held.rows, rel, &column).len();
                (count > 0).then(|| Line::Column { pin: pin.to_owned(), name: column.name, count })
            }));
        }
        "gallery" if is_set(&held.object) => {
            let cards = held.rows.iter().take(GALLERY_LIMIT).map(|r| (entry(r), covered(&r.fields))).collect();
            out.push(Line::Cards { pin: pin.to_owned(), cards, more: held.rows.len().saturating_sub(GALLERY_LIMIT) });
        }
        _ => {
            let moves = manual_order(&held.object).is_some();
            out.extend(held.rows.iter().map(|r| Line::Record { pin: pin.to_owned(), entry: entry(r), moves }));
        }
    }
}

fn draw(line: Line, shown: Shown) -> AnyElement {
    let Shown { size, holds, shut, .. } = shown;
    match line {
        Line::Pin { id, open, cover } => pin(id, open, cover, shown).into_element(),
        Line::Record { pin, entry, moves } => {
            let id = entry.id.clone();
            let row = object_row(entry.clone(), size.inset, size);
            if !moves {
                return row.into_element();
            }
            let carried = Carried::Record { pin: pin.clone(), id: id.clone() };
            dropping(
                row.drag_value(DragValue::new(carried)).drag_preview(ghost(entry.icon, entry.name)),
                move |c| matches!(c, Carried::Record { pin: p, .. } if *p == pin),
                move |c, below| {
                    if let Carried::Record { pin, id: moved } = c {
                        reorder(&pin, &moved, &id, below, holds);
                    }
                },
            )
            .into_element()
        }
        Line::Cards { pin, cards, more } => gallery(pin, cards, more, shown).into_element(),
        Line::Column { pin, name, count } => press_row(pin, size.inset + 10.0, size)
            .child(text(name).text_size(px(size.text - 0.5)).number_of_lines(1).flex_1().text_color(|| theme().muted_foreground))
            .child(small(count.to_string()))
            .into_element(),
        Line::Month { pin } => calendar(pin, holds).into_element(),
        Line::Partial { space, .. } => partial(space, size).into_element(),
        Line::Section { name, open } => section(name, open, shut, size).into_element(),
        Line::Object(entry) => object_row(entry, 8.0, size).into_element(),
        Line::Note(line) => view().px(px(16.0)).py(px(4.0)).child(small(line)).into_element(),
        Line::Gap(_) => view().h(px(6.0)).into_element(),
    }
}

/// How far the space a query needs has come, over bars where its records will be.
fn partial(space: String, size: Size) -> impl IntoElement {
    let line = computed({
        let space = space.clone();
        move || read(|s| lite_ui::loading_line(&space, s))
    });
    let bar = |part: f32| view().h(px(9.0)).w(relative(part)).rounded(px(5.0)).bg(|| theme().muted).animate_pulse();
    view().pl(px(size.inset - 14.0)).py(px(4.0)).child(dynamic(move || {
        Some(match line.get() {
            Some(line) => view()
                .role(AccessibilityRole::Status)
                .px(px(14.0))
                .gap(px(8.0))
                .child(small(line))
                .child(bar(0.8))
                .child(bar(0.55))
                .into_element(),
            None => noticed(read(|s| lite_ui::space_notice(&space, s))?).into_element(),
        })
    }))
}

fn small(line: impl Into<SharedString>) -> impl IntoElement {
    text(line.into()).text_size(px(12.0)).text_color(|| theme().muted_foreground)
}

fn go(id: &str) {
    act(|s| navigate(Route::Object(id.to_owned()), s));
}

fn is_open(id: &str) -> impl Fn() -> bool + Clone + 'static {
    let id: Rc<str> = id.into();
    let open = computed(move || read(|s| s.nav.route().object_id() == Some(&*id)));
    move || open.get()
}

/// A line that opens `id`, marked while it is the page shown.
fn press_row(id: String, inset: f32, size: Size) -> View {
    let open = is_open(&id);
    view()
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .h(px(size.line))
        .mx(px(8.0))
        .pl(px(inset))
        .pr(px(8.0))
        .rounded(px(7.0))
        .bg(move || if open() { theme().accent } else { theme().background })
        .hover(|s| s.bg(|| theme().accent))
        .on_press(move || go(&id))
}

fn object_row(entry: Entry, inset: f32, size: Size) -> View {
    let shown = (entry.icon, entry.name.clone());
    let mark = match entry.done {
        Some(done) => tick(entry.id.clone(), &entry.name, done, size).into_element(),
        None => view().w(px(size.sign + 3.0)).items_center().child(icon(move || shown.clone(), size.sign)).into_element(),
    };
    let lock = entry.locked.then(|| {
        text("🔒").text_size(px(size.small - 3.0)).opacity(0.55).label("Comes with Roostr, can't be deleted")
    });
    press_row(entry.id, inset, size)
        .child(mark)
        .child(text(entry.name).text_size(px(size.text)).number_of_lines(1).flex_1())
        .child(lock)
}

fn tick(id: String, name: &str, done: bool, size: Size) -> impl IntoElement {
    let ticked = signal(done);
    checkbox()
        .checked(move || ticked.get())
        .on_change(move |on: &bool| {
            ticked.set(*on);
            act(|s| api::note::set_field(&id, "done", Value::bool(*on), s).detach_and_log_err(&s.rt));
        })
        .accessibility_label(format!("{name} is done"))
        .size(px(size.part - 1.0))
        .items_center()
        .justify_center()
        .rounded(px(size.part / 4.0))
        .border_1()
        .border_color(|| theme().muted_foreground)
        .child(when(move || ticked.get(), move || text("✓").text_size(px(size.part * 0.62)).text_color(|| theme().primary)))
}

pub(crate) fn ghost(sign: String, name: String) -> impl IntoElement {
    let named = name.clone();
    view()
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .h(px(30.0))
        .px(px(10.0))
        .max_w(px(240.0))
        .rounded(px(7.0))
        .bg(|| theme().accent)
        .child(icon(move || (sign.clone(), named.clone()), 14.0))
        .child(text(name).text_size(px(13.0)).number_of_lines(1))
}

/// `row`, taking what `takes` says; a line shows whether it lands above or below.
pub(crate) fn dropping(row: View, takes: impl Fn(&Carried) -> bool + 'static, put: impl Fn(Carried, bool) + 'static) -> View {
    let side = signal(None::<bool>);
    let below = |e: &DragEvent| e.position.y.0 > e.size.height.0 / 2.0;
    let mark = move |at: bool| {
        view()
            .absolute()
            .left(px(10.0))
            .right(px(10.0))
            .h(px(2.0))
            .rounded(px(1.0))
            .bg(|| theme().primary)
            .opacity(move || if side.get() == Some(at) { 1.0_f32 } else { 0.0 })
    };
    view()
        .can_drop(move |v: &DragValue| v.downcast_ref::<Carried>().is_some_and(&takes))
        .on_drag_over(move |e: &DragEvent| {
            if side.get_untracked() != Some(below(e)) {
                side.set(Some(below(e)));
            }
        })
        .on_drag_leave(move |_: &DragEvent| side.set(None))
        .on_drop(move |e: &DragEvent| {
            side.set(None);
            if let Some(carried) = e.value.downcast_ref::<Carried>() {
                put(carried.clone(), below(e));
            }
        })
        .child(row)
        .child(mark(false).top(px(-1.0)))
        .child(mark(true).bottom(px(-1.0)))
}

fn pin(id: String, open: Option<bool>, cover: Option<Cover>, Shown { size, folds, .. }: Shown) -> impl IntoElement {
    let (of, held, target) = (id.clone(), id.clone(), id.clone());
    let shown = computed(move || read(|s| listed(&of, s)));
    let name = move || shown.with(|s| s.1.clone());
    let arrow = match open {
        Some(open) => button()
            .size(px(size.part))
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .hover(|s| s.bg(|| theme().muted))
            .accessibility_label(if open { "Fold" } else { "Unfold" })
            .on_press(move || {
                folds.update(|f| {
                    f.insert(held.clone(), open);
                });
                act(|s| {
                    api::note::set_field(&held, pins::COLLAPSED_KEY, Value::bool(open), s).detach_and_log_err(&s.rt);
                });
            })
            .child(text("›").text_size(px(size.sign + 1.0)).rotate(Radians(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 })).text_color(|| theme().muted_foreground))
            .into_element(),
        None => view().w(px(size.part)).into_element(),
    };
    let (sign, called) = shown.get_untracked();
    let row = press_row(id.clone(), 0.0, size)
        .overflow_hidden()
        .child(cover.map(|cover| behind(cover).left(px(0.0)).right(px(0.0)).opacity(0.35)))
        .child(arrow)
        .child(icon(move || shown.get(), size.sign + 1.0))
        .child(text(name).text_size(px(size.text)).font_weight(FontWeight::MEDIUM).number_of_lines(1).flex_1())
        .drag_value(DragValue::new(Carried::Pin(id)))
        .drag_preview(ghost(sign, called));
    dropping(row, |c| matches!(c, Carried::Pin(_)), move |c, below| {
        if let Carried::Pin(moved) = c {
            act(|s| {
                if let Some(space) = s.store.space(s.nav.space()).cloned() {
                    pins::move_pin(&space, &moved, &target, below, s).detach_and_log_err(&s.rt);
                }
            });
        }
    })
}

/// A collection's record let go beside another: shown there at once, and written to its members.
fn reorder(pin: &str, moved: &str, target: &str, below: bool, holds: Holds) {
    let Some(held) = holds.with_untracked(|h| h.get(pin).cloned()) else { return };
    let Some(next) = manual_order(&held.object).and_then(|m| collection::moved(&m, moved, target, below)) else {
        return;
    };
    let value = Value::values(next.iter().map(Value::string).collect());
    let mut rows = (*held.rows).clone();
    collection::sort_by_members(&mut rows, &next);
    let mut object = held.object;
    Arc::make_mut(&mut object).fields.insert("collectionIds".into(), value.clone());
    holds.update(|h| {
        h.insert(pin.to_owned(), Held { object, rows: Rc::new(rows) });
    });
    act(|s| api::note::set_field(pin, "collectionIds", value, s).detach_and_log_err(&s.rt));
}

/// A cover as a picture behind something, its place across set by the caller.
fn behind((file, y): Cover) -> View {
    let picture = files::picture(&file);
    let at = ObjectPosition::new(PositionAxis::CENTER, PositionAxis::start(relative(y)));
    view().absolute().top(px(0.0)).bottom(px(0.0)).child(dynamic(move || {
        Some(image(picture()?).object_fit(ResizeMode::Cover).object_position(at).size_full())
    }))
}

/// A pinned gallery: its records as cards, as many side by side as their names leave room for,
/// and a last card counting the rest.
fn gallery(pin: String, cards: Vec<(Entry, Option<Cover>)>, more: usize, Shown { size, width, .. }: Shown) -> impl IntoElement {
    let needs: Vec<f32> = cards
        .iter()
        .map(|(entry, cover)| {
            // About as wide as its letters; a card with a cover is tall enough for two lines.
            let name = entry.name.chars().count() as f32 * size.small * 0.55;
            size.sign + 26.0 + if cover.is_some() { name / 2.0 } else { name }
        })
        .collect();
    let columns = computed(move || gallery_columns(width.get() - size.inset - 6.0, &needs));
    view().pl(px(size.inset - 2.0)).pr(px(8.0)).pb(px(6.0)).child(dynamic(move || {
        let columns = columns.get();
        let mut made: Vec<AnyElement> =
            cards.iter().cloned().map(|(entry, cover)| small_card(entry, cover, size).into_element()).collect();
        if more > 0 {
            let pin = pin.clone();
            made.push(
                card_shape(34.0, size)
                    .items_center()
                    .border_color(|| theme().border)
                    .on_press(move || go(&pin))
                    .child(small(format!("+{more} more")))
                    .into_element(),
            );
        }
        // A short last row keeps its cards as wide as the others.
        while !made.len().is_multiple_of(columns) {
            made.push(view().flex_1().into_element());
        }
        let mut made = made.into_iter();
        let mut rows = Vec::new();
        while made.len() > 0 {
            let row: Vec<AnyElement> = made.by_ref().take(columns).collect();
            rows.push(view().flex_row().gap(px(8.0)).child(row).into_element());
        }
        Some(view().gap(px(8.0)).child(rows))
    }))
}

fn card_shape(tall: f32, size: Size) -> View {
    view()
        .flex_1()
        .min_w(px(0.0))
        .h(px(tall.max(size.line)))
        .justify_center()
        .rounded(px(8.0))
        .overflow_hidden()
        .bg(|| theme().muted)
        .border_1()
}

/// A record of a pinned gallery: its cover peeks out from the right.
fn small_card(entry: Entry, cover: Option<Cover>, size: Size) -> impl IntoElement {
    let open = is_open(&entry.id);
    let tall = cover.is_some();
    let shown = (entry.icon, entry.name.clone());
    let id = entry.id;
    card_shape(if tall { 56.0 } else { 34.0 }, size)
        .border_color(move || if open() { theme().primary } else { theme().border })
        .on_press(move || go(&id))
        .child(cover.map(|cover| behind(cover).right(px(0.0)).w(relative(0.5)).opacity(0.7)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .child(icon(move || shown.clone(), size.sign))
                .child(text(entry.name).text_size(px(size.small)).number_of_lines(if tall { 2 } else { 1 }).flex_1()),
        )
}

const DAYS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];

/// A month, the days that have a record dotted.
fn calendar(pin: String, holds: Holds) -> impl IntoElement {
    let off = signal(0i32);
    let of = pin.clone();
    let step = move |sign: &'static str, name: &'static str, by: i32| tool(sign, name, move || off.set(off.get_untracked() + by));
    let small_day = |n: String, faint: bool, today: bool, marked: bool| {
        view()
            .flex_1()
            .h(px(24.0))
            .items_center()
            .justify_center()
            .child(
                text(n)
                    .text_size(px(11.0))
                    .font_weight(if today { FontWeight::BOLD } else { FontWeight::NORMAL })
                    .text_color(move || if today { theme().primary } else { theme().foreground })
                    .opacity(if faint { 0.35 } else { 1.0 }),
            )
            .child(view().absolute().bottom(px(1.0)).size(px(3.0)).rounded(px(2.0)).bg(|| theme().primary).opacity(if marked { 1.0 } else { 0.0 }))
            .into_element()
    };
    dynamic(move || {
        let (name, year, days) = holds.with(|h| {
            let held = h.get(&of)?;
            Some(month(&held.rows, config::date_key(&held.object.fields), off.get()))
        })?;
        let open = pin.clone();
        let weeks: Vec<AnyElement> = days
            .chunks(7)
            .map(|week| {
                let days: Vec<AnyElement> =
                    week.iter().map(|d| small_day(d.n.to_string(), !d.cur, d.today, d.marked)).collect();
                view().flex_row().child(days).into_element()
            })
            .collect();
        let names: Vec<AnyElement> = DAYS.iter().map(|d| small_day((*d).to_owned(), true, false, false)).collect();
        Some(
            view()
                .pl(px(20.0))
                .pr(px(10.0))
                .pb(px(4.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .child(
                            button()
                                .flex_1()
                                .px(px(6.0))
                                .on_press(move || go(&open))
                                .child(text(format!("{name} {year}")).text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD)),
                        )
                        .child(step("‹", "Month before", -1))
                        .child(step("›", "Month after", 1)),
                )
                .child(view().flex_row().child(names))
                .child(weeks),
        )
    })
}

fn section(key: &'static str, open: bool, shut: Signal<HashMap<String, bool>>, size: Size) -> impl IntoElement {
    let name = match key {
        "recent" => "Recently edited",
        "types" => "Types",
        _ => "Properties",
    };
    let fold = move || {
        shut.update(|f| {
            f.insert(key.to_owned(), open);
        });
        act(|s| s.ui.set(FOLDED, &shut.get_untracked()));
    };
    view()
        .flex_row()
        .items_center()
        .pt(px(14.0))
        .pb(px(3.0))
        .pl(px(16.0))
        .pr(px(10.0))
        .child(
            button()
                .flex_1()
                .accessibility_state(AccessibilityState { expanded: Some(open), ..Default::default() })
                .min_h(px(size.part))
                .justify_center()
                .on_press(fold)
                .child(text(name).text_size(px(size.small)).font_weight(FontWeight::MEDIUM).text_color(|| theme().muted_foreground)),
        )
        .child(match key {
            "types" => add("New type", "Type name", |name, s| create::new_type(&name, &s.nav.space().to_owned(), s), size).into_element(),
            "props" => new_property(size).into_element(),
            _ => view().into_element(),
        })
}

fn plus(label: &'static str, size: Size) -> impl IntoElement {
    view()
        .label(label)
        .size(px(size.part + 4.0))
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .hover(|s| s.bg(|| theme().accent))
        .child(text("+").text_size(px(size.sign)).text_color(|| theme().muted_foreground))
}

/// A + that asks for a name, makes the thing and opens it.
fn add(
    label: &'static str,
    hint: &'static str,
    make: impl Fn(String, &mut State) -> roostr_rt::Task<anyhow::Result<String>> + Clone + 'static,
    size: Size,
) -> impl IntoElement {
    let open = signal(false);
    popped(open, plus(label, size), move || {
        let why = signal(String::new());
        let make = make.clone();
        view()
            .p(px(8.0))
            .gap(px(6.0))
            .child(
                input()
                    .auto_focus(true)
                    .label(label)
                    .placeholder(hint)
                    .h(px(32.0))
                    .px(px(8.0))
                    .rounded(px(7.0))
                    .bg(|| theme().muted)
                    .text_size(px(13.0))
                    .text_color(|| theme().foreground)
                    .on_submit(move |name: &str| {
                        let made = act(|s| make(name.to_owned(), s));
                        spawn(async move {
                            match made.await {
                                Ok(id) => {
                                    open.set(false);
                                    go(&id);
                                }
                                Err(error) => why.set(error.to_string()),
                            }
                        });
                    }),
            )
            .child(when(move || why.with(|w| !w.is_empty()), move || {
                text(move || SharedString::from(why.get())).text_size(px(12.0)).text_color(|| theme().destructive)
            }))
    })
}

fn new_property(size: Size) -> impl IntoElement {
    let open = signal(false);
    popped(open, plus("New property", size), move || {
        props::make_property(move |id| {
            open.set(false);
            go(&id);
        })
    })
}

#[cfg(test)]
mod tests {
    use roostr_core::types::{LiteStatus, ObjectSummary, Space};
    use roostr_core::TypeDef;

    use super::*;

    /// A space with one pinned query that shows a gallery of ten records.
    fn space() -> (State, HashMap<String, Held>) {
        let mut s = State::unopened();
        // Alone, it writes nothing down.
        s.nav.set_alone();
        s.nav.use_space("space", &mut s.ui);
        s.store.channels = vec![Space { id: "space".into(), pinned_ids: vec!["pin".into()], ..Space::default() }];
        let pin = ObjectSummary { id: "pin".into(), channel_id: "space".into(), ..ObjectSummary::default() };
        s.store.summaries = vec![pin];
        let kind = |id: &str, builtin| TypeDef {
            id: id.into(),
            key: id.into(),
            name: String::new(),
            icon: String::new(),
            layout: "page".into(),
            default_template_id: String::new(),
            space: "space".into(),
            builtin,
        };
        s.store.types = vec![kind("page", true), kind("recipe", false)];
        let fields = [("viewType", Value::string("gallery")), ("channel", Value::string("space")), ("cover", Value::link("file", "cover"))];
        let object = Object {
            id: "pin".into(),
            type_key: "query".into(),
            fields: fields.map(|(k, v)| (k.to_owned(), v)).into_iter().collect(),
            ..Object::default()
        };
        let rows = (0..10).map(|n| QueryRow { id: format!("r{n}"), ..QueryRow::default() }).collect();
        (s, HashMap::from([("pin".to_owned(), Held { object: Arc::new(object), rows: Rc::new(rows) })]))
    }

    #[test]
    fn a_gallery_counts_what_it_does_not_show_and_the_built_in_is_marked() {
        let (s, holds) = space();
        let open = HashMap::from([("pin".to_owned(), false)]);
        let lines = lines(&s, &holds, &open, &HashMap::new());
        let gallery = lines.iter().find_map(|l| match l {
            Line::Cards { cards, more, .. } => Some((cards.len(), *more)),
            _ => None,
        });
        assert_eq!(gallery, Some((8, 2)));
        assert!(matches!(&lines[0], Line::Pin { cover: Some((file, _)), .. } if file == "file"));
        let locked: Vec<_> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Object(e) => Some((e.name.as_str(), e.locked)),
                _ => None,
            })
            .collect();
        assert_eq!(locked, [("page", true), ("recipe", false)]);
    }

    #[test]
    fn a_query_over_a_space_that_is_not_all_here_shows_no_records() {
        let (mut s, holds) = space();
        let open = HashMap::from([("pin".to_owned(), false)]);
        s.store.status.lite = Some(LiteStatus::default());
        let partly = lines(&s, &holds, &open, &HashMap::new());
        assert!(partly.contains(&Line::Partial { pin: "pin".into(), space: "space".into() }));
        assert!(!partly.iter().any(|l| matches!(l, Line::Cards { .. })));
        s.store.status.lite = Some(LiteStatus { full_spaces: vec!["space".into()], ..LiteStatus::default() });
        assert!(lines(&s, &holds, &open, &HashMap::new()).iter().any(|l| matches!(l, Line::Cards { .. })));
    }
}
