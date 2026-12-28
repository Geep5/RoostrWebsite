//! A view's settings, as a menu: its name, how it shows its records and which of them, and what
//! a new one starts as.

use std::cell::Cell;
use std::rc::Rc;

use nsh_base::{input, theme};
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, AccessibilityState, Checked};
use roostr_core::relations::create_relation;
use roostr_core::types::{RelationDef, is_system_type};
use roostr_props::rows::allowed_type_keys;
use roostr_views::config::{self, Col, filter_keys, label_of};
use roostr_views::query::{DataViewKind, type_name};
use roostr_views::templates as rules;
use roostr_views::view::{CardSize, Change, Cover, Layout, ListSize, View as Shown};

use crate::controls::{prop, types_named};
use crate::filters::{self, wide};
use crate::live::{Typed, act, computed, peek, read};
use crate::props::{Pick, formats, make_property, menu_row, pick_line, picks, plain};
use crate::settings::says;
use crate::shell::{is_phone, touch, words};
use crate::sidebar::{ghost, landing};
use crate::signs::{Sign, sign};
use crate::views_bar::{self, Asked, back, rule};
use crate::{board, sorts, templates};

/// What of a view its layout page can ask for a choice of.
#[derive(Clone, Copy, PartialEq)]
enum Choice {
    ListSize,
    CardSize,
    Cover,
    Group,
    Date,
    End,
    PageLimit,
}

/// The page of the menu that shows.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Top,
    Layout,
    Choice(Choice),
    Groups,
    Properties,
    Filter,
    Sort,
    Type,
    Template,
}

/// The view being set.
#[derive(Clone)]
struct Set {
    id: Rc<str>,
    on: Rc<str>,
    kind: DataViewKind,
    seen: Memo<Shown>,
    relations: Memo<Vec<RelationDef>>,
    at: Signal<At>,
}

impl Set {
    fn change(&self, change: Change) {
        views_bar::change(&self.id, &self.on, move |_| vec![change]);
    }

    fn go(&self, to: At) -> impl Fn() + use<> {
        let at = self.at;
        move || at.set(to)
    }

    /// How `key` is called.
    fn called(&self, key: &str) -> String {
        if key.is_empty() { "Select".to_owned() } else { self.relations.with(|r| dated(key).map_or_else(|| label_of(r, key), str::to_owned)) }
    }
}

/// The dates every record has.
const DATES: [(&str, &str); 2] = [("createdDate", "Created date"), ("modifiedDate", "Modified date")];

fn dated(key: &str) -> Option<&'static str> {
    DATES.iter().find(|d| d.0 == key).map(|d| d.1)
}

/// The settings of the view of `id` that is open.
pub(crate) fn menu(id: Rc<str>, kind: DataViewKind, asked: Asked) -> impl IntoElement {
    let (seen, relations) = (views_bar::open_view(&id), views_bar::relations(&id));
    let which = computed(move || seen.with(|v| v.id.clone()));
    let at = signal(At::Top);
    sheet().child(dynamic(move || {
        let set = Set { id: id.clone(), on: which.get().into(), kind, seen, relations, at };
        let page = at.get();
        let home = set.go(At::Top);
        Some(untracked(|| match page {
            At::Top => top(set, asked).into_element(),
            At::Layout => layout(set).into_element(),
            At::Choice(what) => choice(set, what).into_element(),
            At::Groups => paged("Groups", home, board::columns_menu(set.id)),
            At::Properties => paged("Properties", home, properties(set.id)),
            At::Filter => paged("Filter", home, filters::menu(set.id)),
            At::Sort => paged("Sort", home, sorts::menu(set.id)),
            At::Type => paged("Default type", set.go(At::Top), default_type(set.id, home)),
            At::Template => paged("Default template", set.go(At::Top), default_template(set.id, set.kind, home)),
        }))
    }))
}

/// The menu's own width, whatever its page.
fn sheet() -> View {
    view().w(|| wide(350.0))
}

fn paged(name: &'static str, to: impl Fn() + 'static, body: impl IntoElement) -> AnyElement {
    view().child(back(name, to)).child(body).into_element()
}

/// A line that leads to another page, saying what is chosen there.
pub(crate) fn leads(name: &'static str, now: impl Fn() -> String + 'static, press: impl Fn() + 'static) -> impl IntoElement {
    menu_row(press)
        .gap(px(6.0))
        .child(plain(name))
        .child(
            text(move || SharedString::from(now()))
                .text_size(|| words(13.0))
                .number_of_lines(1)
                .flex_1()
                .text_right()
                .text_color(|| theme().muted_foreground),
        )
        .child(sign(Sign::Right, 16.0, || theme().muted_foreground))
}

/// A line that is on or off.
fn turns(name: &'static str, on: impl Fn() -> bool + Copy + 'static, press: impl Fn(bool) + 'static) -> impl IntoElement {
    switch_row(on, press).label(name).child(plain(name).flex_1()).child(track(on))
}

fn switch_row(on: impl Fn() -> bool + Copy + 'static, press: impl Fn(bool) + 'static) -> View {
    view()
        .role(AccessibilityRole::Switch)
        .accessibility_state(move || AccessibilityState {
            checked: Some(if on() { Checked::True } else { Checked::False }),
            ..AccessibilityState::default()
        })
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(pick_line)
        .px(px(8.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .cursor_pointer()
        .on_press(move || press(!untracked(on)))
}

/// A switch, as it looks.
fn track(on: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    let size = |phone: f32, else_: f32| move || px(if touch() { phone } else { else_ });
    view()
        .flex_shrink(0.0)
        .w(size(40.0, 28.0))
        .h(size(24.0, 16.0))
        .p(px(2.0))
        .rounded(px(12.0))
        .flex_row()
        .bg(move || if on() { theme().primary } else { theme().muted_foreground.opacity(0.4) })
        .child(when(on, || view().flex_1()))
        .child(view().size(size(20.0, 12.0)).rounded(px(10.0)).bg(|| AdaptiveColor::from(white())))
}

fn top(set: Set, asked: Asked) -> impl IntoElement {
    let Set { seen, relations, .. } = set;
    let kanban = computed(move || seen.with(|v| v.layout == Layout::Kanban));
    let shown = move || {
        let names: Vec<String> = relations.with(|r| seen.with(|v| v.shown().map(|c| label_of(r, &c.key)).collect()));
        let more = names.len().saturating_sub(2);
        let first = names.into_iter().take(2).collect::<Vec<_>>().join(", ");
        if more > 0 { format!("{first}, +{more}") } else { first }
    };
    let applied = |n: usize| if n == 0 { String::new() } else { format!("{n} applied") };
    let several = {
        let all = views_bar::views(&set.id);
        computed(move || all.with(Vec::len) > 1)
    };
    let groups = set.clone();
    let types = set.clone();
    let templates = set.clone();
    let act_on = move |mark: Sign, name: &'static str, press: Box<dyn Fn()>| {
        menu_row(move || {
            asked.open.set(false);
            press();
        })
        .gap(px(8.0))
        .child(sign(mark, 20.0, || theme().muted_foreground))
        .child(plain(name))
    };
    let (twin, gone) = ((set.id.clone(), set.on.clone()), (set.id.clone(), set.on.clone()));
    sheet()
        .child(name(&set, asked))
        .child(leads("Layout", move || seen.with(|v| v.layout.name().to_owned()), set.go(At::Layout)))
        .child(when(move || kanban.get(), move || leads("Groups", String::new, groups.go(At::Groups))))
        .child(leads("Properties", shown, set.go(At::Properties)))
        .child(rule())
        .child(leads("Filter", move || applied(seen.with(|v| v.filters.len())), set.go(At::Filter)))
        .child(leads("Sort", move || applied(seen.with(|v| v.sorts.len())), set.go(At::Sort)))
        .child(rule())
        .child(typed_here(&types.id, types.kind).then(|| {
            let of = types.id.clone();
            leads("Default type", move || default_type_name(&of), types.go(At::Type))
        }))
        .child(leads("Default template", template_name(templates.id.clone(), templates.kind), templates.go(At::Template)))
        .child(rule())
        .child(act_on(Sign::Copy, "Duplicate view", Box::new(move || views_bar::duplicate(&twin.0, &twin.1, asked))))
        .child(when(move || several.get(), move || {
            let gone = gone.clone();
            act_on(Sign::Bin, "Remove view", Box::new(move || views_bar::remove(&gone.0, &gone.1)))
        }))
}

/// The view's name; without one it is called as its layout.
fn name(set: &Set, asked: Asked) -> impl IntoElement {
    let seen = set.seen;
    // Being named, it says how it is called now, to be typed over.
    let naming = asked.naming.get_untracked();
    let own = computed(move || seen.with(|v| if !naming && v.name == v.layout.name() { String::new() } else { v.name.clone() }));
    let (id, on) = (set.id.clone(), set.on.clone());
    let typed = Typed::new(own, move |name| {
        // It is written once the field is gone, too: the view is asked for its name there.
        views_bar::change(&id, &on, move |v| {
            let same = v.name == name.trim() || (name.trim().is_empty() && v.name == v.layout.name());
            if same { Vec::new() } else { vec![Change::Name(name.trim().to_owned())] }
        });
        true
    });
    let (now, left, done) = (typed.clone(), typed.clone(), typed.clone());
    let focus = naming || !untracked(touch);
    view()
        .mx(px(8.0))
        .mt(px(4.0))
        .mb(px(8.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(|| theme().border)
        .child(text("View name").text_size(|| words(12.0)).text_color(|| theme().muted_foreground))
        .child(
            input()
                .value(move || now.get().unwrap_or_else(|| own.get()))
                .on_change(move |t: &str| typed.set(t.to_owned()))
                .on_submit(move |_: &str| {
                    done.done();
                    asked.open.set(false);
                })
                .on_blur(move || left.done())
                .auto_focus(focus)
                .select_text_on_focus(naming)
                .placeholder(move || seen.with(|v| v.layout.name().to_owned()))
                .label("View name")
                .text_size(|| words(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(|| theme().foreground)
                .h(px(24.0)),
        )
}

/// How the view shows its records: the layouts, and under them what the chosen one can be set to.
fn layout(set: Set) -> impl IntoElement {
    let seen = set.seen;
    let now = computed(move || seen.with(|v| v.layout));
    // Counts the presses: only the last one counts once what goes with its layout is known.
    let last = Rc::new(Cell::new(0u32));
    let tiles: Vec<AnyElement> = Layout::ALL
        .iter()
        .map(|layout| {
            let layout = *layout;
            let on = move || now.get() == layout;
            let (to, last) = (set.clone(), last.clone());
            let ink = move || if on() { theme().primary } else { theme().muted_foreground };
            view()
                .role(AccessibilityRole::Radio)
                .label(layout.name())
                .accessibility_state(move || AccessibilityState { checked: Some(if on() { Checked::True } else { Checked::False }), ..AccessibilityState::default() })
                // Three in a line.
                .w(|| px(if is_phone() { (window().width.0 - 24.0 - 32.0) / 3.0 } else { 106.0 }))
                .h(|| px(if is_phone() { 96.0 } else { 88.0 }))
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .rounded(px(8.0))
                .border(move || px(if on() { 2.0 } else { 1.0 }))
                .border_color(move || if on() { theme().primary } else { theme().border })
                .hover(|s| s.bg(|| theme().accent))
                .cursor_pointer()
                .on_press(move || {
                    let relations = to.relations.get_untracked();
                    let (id, on, last) = (to.id.clone(), to.on.clone(), last.clone());
                    last.set(last.get() + 1);
                    let press = last.get();
                    views_bar::knowing(&to.id, layout, &relations.clone(), move |known| {
                        if last.get() == press {
                            views_bar::change(&id, &on, move |v| v.as_layout(layout, &relations, &known));
                        }
                    });
                })
                .child(sign(Sign::Layout(layout), 40.0, ink))
                .child(text(layout.name()).text_size(|| words(12.0)).text_color(ink))
                .into_element()
        })
        .collect();
    let back_to = set.go(At::Top);
    view()
        .child(back("Layout", back_to))
        .child(view().flex_row().flex_wrap().gap(px(8.0)).px(px(8.0)).child(tiles))
        .child(rule())
        .child(dynamic(move || {
            let (set, layout) = (set.clone(), now.get());
            Some(untracked(|| sheet().children(options(set, layout))))
        }))
}

/// What a view of this `layout` can be set to.
fn options(set: Set, layout: Layout) -> Vec<AnyElement> {
    use Layout::*;
    let seen = set.seen;
    let pick = |name: &'static str, what: Choice| {
        let of = set.clone();
        leads(name, move || chosen(&of, what), set.go(At::Choice(what))).into_element()
    };
    let flip = |name: &'static str, on: fn(&Shown) -> bool, change: fn(bool) -> Change| {
        let set = set.clone();
        turns(name, move || seen.with(on), move |to| set.change(change(to))).into_element()
    };
    let mut out = Vec::new();
    match layout {
        Table => out.push(flip("Wrap content", |v| v.wrap, Change::Wrap)),
        List => out.push(pick("Size", Choice::ListSize)),
        Gallery => out.push(pick("Card size", Choice::CardSize)),
        _ => {}
    }
    if matches!(layout, Gallery | Kanban) {
        out.push(pick("Cover", Choice::Cover));
        out.push(flip("Fit media", |v| v.cover_fit, Change::CoverFit));
    }
    match layout {
        Kanban => {
            out.push(pick("Group by", Choice::Group));
            out.push(flip("Color columns", |v| v.group_colors, Change::GroupColors));
        }
        Calendar => out.push(pick("Date property", Choice::Date)),
        Timeline => {
            out.push(pick("Start date", Choice::Date));
            out.push(pick("End date", Choice::End));
        }
        _ => {}
    }
    if layout != Graph {
        out.push(flip("Show icon", |v| !v.hide_icon, |on| Change::HideIcon(!on)));
    }
    if matches!(layout, Gallery | Kanban) {
        out.push(pick("Page limit", Choice::PageLimit));
    }
    out
}

fn list_size(size: ListSize) -> &'static str {
    match size {
        ListSize::Compact => "Compact",
        ListSize::Regular => "Regular",
    }
}

fn card_size(size: CardSize) -> &'static str {
    match size {
        CardSize::Small => "Small",
        CardSize::Medium => "Medium",
        CardSize::Large => "Large",
    }
}

/// What is chosen now, in words.
fn chosen(set: &Set, what: Choice) -> String {
    set.seen.with(|v| match what {
        Choice::ListSize => list_size(v.list_size).to_owned(),
        Choice::CardSize => card_size(v.card_size).to_owned(),
        Choice::Cover => match &v.cover {
            Cover::Object => "Object cover".to_owned(),
            Cover::None => "None".to_owned(),
            Cover::Property(key) => set.called(key),
        },
        Choice::Group => set.called(&v.group),
        Choice::Date => set.called(&v.date),
        Choice::End => set.called(&v.end),
        Choice::PageLimit => views_bar::page_size(v).to_string(),
    })
}

fn choice(set: Set, what: Choice) -> impl IntoElement {
    let seen = set.seen;
    let of = set.clone();
    // One of a few, each with the change that chooses it.
    let few = move |rows: Vec<(String, Change)>| {
        let rows = rows.into_iter().map(|(name, change)| {
            let (to, called) = (of.clone(), name.clone());
            let on = of.clone();
            menu_row(move || {
                to.change(change.clone());
                to.at.set(At::Layout);
            })
            .gap(px(6.0))
            .child(plain(name).number_of_lines(1).flex_1())
            .child(when(move || chosen(&on, what) == called, || sign(Sign::Check, 20.0, || theme().primary)))
            .into_element()
        });
        sheet().child(rows.collect::<Vec<_>>()).into_element()
    };
    let (name, body) = match what {
        Choice::ListSize => ("Size", few(ListSize::ALL.iter().rev().map(|s| (list_size(*s).to_owned(), Change::ListSize(*s))).collect())),
        Choice::CardSize => ("Card size", few(CardSize::ALL.iter().map(|s| (card_size(*s).to_owned(), Change::CardSize(*s))).collect())),
        Choice::PageLimit => {
            let limits = seen.with_untracked(|v| v.layout.page_limits());
            ("Page limit", few(limits.iter().map(|n| (n.to_string(), Change::PageLimit(*n))).collect()))
        }
        Choice::Cover => {
            let mut rows = vec![("None".to_owned(), Change::Cover(Cover::None)), ("Object cover".to_owned(), Change::Cover(Cover::Object))];
            // Pictures are files: only what can link one holds any.
            let files = set.relations.with_untracked(|all| {
                peek(|s| {
                    let holds = |r: &&RelationDef| {
                        let types = allowed_type_keys(s, r);
                        r.format == "object" && !r.hidden && (types.is_empty() || types.iter().any(|t| t == "file"))
                    };
                    all.iter().filter(holds).map(|r| (label_of(all, &r.key), Change::Cover(Cover::Property(r.key.clone())))).collect::<Vec<_>>()
                })
            });
            rows.extend(files);
            ("Cover", few(rows))
        }
        Choice::Group => ("Group by", by_property(set.clone(), what)),
        Choice::Date => {
            let timeline = seen.with_untracked(|v| v.layout == Layout::Timeline);
            (if timeline { "Start date" } else { "Date property" }, by_property(set.clone(), what))
        }
        Choice::End => ("End date", by_property(set.clone(), what)),
    };
    paged(name, set.go(At::Layout), body)
}

/// The properties a board can group by, or the dates a record can stand at; or a new one.
fn by_property(set: Set, what: Choice) -> AnyElement {
    let Set { seen, relations, at, .. } = set;
    let board = what == Choice::Group;
    let change = move |key: String| match what {
        Choice::Group => Change::Group(key),
        Choice::End => Change::End(key),
        _ => Change::Date(key),
    };
    let all = move |q: &str| {
        seen.with(|v| {
            let on = match what {
                Choice::Group => &v.group,
                Choice::End => &v.end,
                _ => &v.date,
            };
            relations.with(|r| {
                let mut out: Vec<Pick> = v.layout.groupings(r).into_iter().filter(|d| dated(&d.key).is_none()).map(|d| prop(&d.key, r, d.key == *on)).collect();
                if !board {
                    out.extend(DATES.map(|(key, name)| Pick { id: key.into(), icon: "🗓️".into(), name: name.into(), color: None, chosen: on == key }));
                }
                out.retain(|p| p.name.to_lowercase().contains(q));
                out
            })
        })
    };
    let trouble = signal(String::new());
    let (called, format) = if board { ("tag property", "tag") } else { ("date property", "date") };
    let (to, space) = (set.clone(), views_bar::space(&set.id));
    let new: Rc<dyn Fn(String)> = Rc::new(move |name: String| {
        let created = act(|s| create_relation(&name, format, &[], &space, s));
        let to = to.clone();
        spawn(async move {
            match created.await {
                Ok(rel) => {
                    to.change(change(rel.key));
                    at.set(At::Layout);
                }
                Err(why) => trouble.set(why.to_string()),
            }
        });
    });
    let pick = move |p: Pick| {
        set.change(change(p.id));
        at.set(At::Layout);
    };
    view().child(picks(all, pick, Some((called.to_owned(), new)))).child(says(trouble, true)).into_element()
}

/// Whether the view itself says what type New makes.
pub(crate) fn typed_here(id: &str, kind: DataViewKind) -> bool {
    match kind {
        DataViewKind::Type => false,
        DataViewKind::Query => peek(|s| s.store.object(id).is_some_and(|o| config::sources(&o.fields).is_empty())),
        DataViewKind::Collection => true,
    }
}

const SPACE_S: &str = "The space's own";

/// What New makes in the open view of `id`.
pub(crate) fn default_type_name(id: &Rc<str>) -> String {
    let seen = views_bar::open_view(id);
    let key = seen.with(|v| v.default_type.clone());
    if key.is_empty() { SPACE_S.to_owned() } else { read(|s| type_name(s, &key)) }
}

/// The type New makes in the open view: one of the space's, or whatever that makes by itself.
pub(crate) fn default_type(id: Rc<str>, done: impl Fn() + 'static) -> impl IntoElement {
    let seen = views_bar::open_view(&id);
    let all = move |q: &str| {
        let on = seen.with(|v| v.default_type.clone());
        let mut out: Vec<Pick> = read(|s| types_named(q, &[on.clone()], s)).into_iter().filter(|p| !is_system_type(&p.id)).collect();
        if SPACE_S.to_lowercase().contains(q) {
            out.insert(0, Pick { id: String::new(), icon: String::new(), name: SPACE_S.to_owned(), color: None, chosen: on.is_empty() });
        }
        out
    };
    picks(all, move |p| {
        let on = seen.with_untracked(|v| v.id.clone());
        // A template belongs to its type.
        views_bar::change(&id, &on, move |v| match v.default_type == p.id {
            true => Vec::new(),
            false => vec![Change::DefaultType(p.id), Change::DefaultTemplate(String::new())],
        });
        done();
    }, None)
}

const TYPE_S: &str = "The type's own";

/// The type whose templates New can start from in the open view of `id`.
pub(crate) fn type_made(id: Rc<str>, kind: DataViewKind) -> Memo<Option<String>> {
    computed(move || read(|s| views_bar::shown(&id, s).and_then(|o| rules::type_of(&o, kind, s))))
}

/// The template New starts from in the open view of `id`.
pub(crate) fn template_name(id: Rc<str>, kind: DataViewKind) -> impl Fn() -> String + 'static {
    let seen = views_bar::open_view(&id);
    let all = templates::listed(type_made(id, kind));
    move || {
        let on = seen.with(|v| v.default_template.clone());
        all.with(|all| all.iter().find(|t| t.id == on).map(templates::named)).unwrap_or_else(|| TYPE_S.to_owned())
    }
}

pub(crate) fn default_template(id: Rc<str>, kind: DataViewKind, done: impl Fn() + 'static) -> impl IntoElement {
    let seen = views_bar::open_view(&id);
    let found = templates::listed(type_made(id.clone(), kind));
    let all = move |q: &str| {
        let on = seen.with(|v| v.default_template.clone());
        let pick = |id: &str, name: String| Pick { id: id.to_owned(), icon: String::new(), name, color: None, chosen: on == id };
        let mut out = vec![pick("", TYPE_S.to_owned())];
        found.with(|all| out.extend(all.iter().map(|t| pick(&t.id, templates::named(t)))));
        out.retain(|p| p.name.to_lowercase().contains(q));
        out
    };
    picks(all, move |p| {
        let on = seen.with_untracked(|v| v.id.clone());
        views_bar::change(&id, &on, move |_| vec![Change::DefaultTemplate(p.id)]);
        done();
    }, None)
}

/// A property being dragged to another place in the view.
#[derive(Clone)]
struct Moving(String);

/// The view's properties in its order, then those it doesn't have yet, hidden.
fn every(view: &Shown, relations: &[RelationDef]) -> Vec<Col> {
    let has = |key: &str| key == "name" || view.columns.iter().any(|c| c.key == key);
    let rest = filter_keys(relations).into_iter().filter(|key| !has(key));
    let rest: Vec<Col> = rest.map(|key| Col { visible: false, ..Col::new(key) }).collect();
    view.columns.iter().filter(|c| c.key != "name").cloned().chain(rest).collect()
}

/// `view`'s properties with `key` at the place `to` says of the list without it.
fn put(view: &Shown, relations: &[RelationDef], key: &str, to: impl FnOnce(&[Col], usize) -> Option<usize>) -> Vec<Change> {
    let mut cols = every(view, relations);
    let Some(from) = cols.iter().position(|c| c.key == key) else { return Vec::new() };
    let moved = cols.remove(from);
    let Some(to) = to(&cols, from) else { return Vec::new() };
    cols.insert(to.min(cols.len()), moved);
    // Of the hidden ones only those the view has, or that stand before one it has.
    let kept = |c: &Col| c.key == key || view.columns.iter().any(|v| v.key == c.key);
    cols.truncate(cols.iter().rposition(kept).map_or(0, |at| at + 1));
    vec![Change::Columns(cols, view.name_column.clone())]
}

/// Which properties the open view of `id` shows, in which order, and a new one.
pub(crate) fn properties(id: Rc<str>) -> impl IntoElement {
    let naming = signal(None::<Option<String>>);
    dynamic(move || {
        let of = id.clone();
        let show = move |key: String| {
            views_bar::change(&of, &peek_open(&of), move |v| {
                vec![Change::Columns(config::with_shown(v.columns.clone(), &key, true), v.name_column.clone())]
            });
            naming.set(None);
        };
        Some(match naming.get() {
            None => untracked(|| listed(id.clone(), naming)).into_element(),
            Some(Some(name)) => formats(name, views_bar::space(&id), move |rel| show(rel.key)).into_element(),
            Some(None) => make_property(move |id| {
                if let Some(key) = peek(|s| s.store.relations.iter().find(|r| r.id == id).map(|r| r.key.clone())) {
                    show(key);
                }
            })
            .into_element(),
        })
    })
}

/// The view of `id` that is open now.
fn peek_open(id: &Rc<str>) -> String {
    views_bar::open_view(id).with_untracked(|v| v.id.clone())
}

/// How tall the list of properties gets: on a phone what a sheet leaves it, so that a new one can
/// be added without going to its end.
fn list_room() -> Points {
    px(if is_phone() { window().height.0 * 0.85 - safe_area().bottom.0 - 220.0 } else { 336.0 })
}

fn listed(id: Rc<str>, naming: Signal<Option<Option<String>>>) -> impl IntoElement {
    let (seen, relations, fixed) = (views_bar::open_view(&id), views_bar::relations(&id), views_bar::fixed(&id));
    let query = signal(String::new());
    let cols = computed(move || {
        let q = query.with(|q| q.trim().to_lowercase());
        relations.with(|r| {
            let named = |c: &Col| label_of(r, &c.key).to_lowercase().contains(&q);
            seen.with(|v| every(v, r).into_iter().filter(named).map(|c| (c.key, c.visible)).collect::<Vec<_>>())
        })
    });
    let unknown = computed(move || {
        let q = query.with(|q| q.trim().to_owned());
        let taken = relations.with(|r| q.eq_ignore_ascii_case("name") || r.iter().any(|r| r.name.eq_ignore_ascii_case(&q)));
        (!q.is_empty() && !taken).then_some(q)
    });
    let new = move || {
        if let Some(name) = unknown.get_untracked() {
            naming.set(Some(Some(name)));
        }
    };
    let set = Rc::new(move |f: Box<dyn FnOnce(&Shown, &[RelationDef]) -> Vec<Change>>| {
        let relations = relations.get_untracked();
        views_bar::change(&id, &peek_open(&id), move |v| f(v, &relations));
    });
    let turn = |key: String, to: bool| -> Box<dyn FnOnce(&Shown, &[RelationDef]) -> Vec<Change>> {
        Box::new(move |v, _| vec![Change::Columns(config::with_shown(v.columns.clone(), &key, to), v.name_column.clone())])
    };
    let first = set.clone();
    let row = move |key: String, on: Memo<bool>| {
        let shown = prop(&key, &relations.get_untracked(), false);
        let (flip, moves, drops) = (set.clone(), set.clone(), set.clone());
        let (a, b, target) = (key.clone(), key.clone(), key.clone());
        let focused = views_bar::nudged(move |on| {
            if !fixed.get_untracked() {
                let key = b.clone();
                moves(Box::new(move |v, r| put(v, r, &key, |_, from| if on { Some(from + 1) } else { from.checked_sub(1) })));
            }
        });
        let line = switch_row(move || on.get(), move |to| flip(turn(a.clone(), to)))
        .label(shown.name.clone())
        .disabled(move || fixed.get())
        .on_focus(move || focused.set(true))
        .on_blur(move || focused.set(false))
        .child(sign(Sign::Grip, 20.0, || theme().muted_foreground))
        .child(crate::props::named_object(&shown.icon, shown.name.clone(), false))
        .child(view().flex_1())
        .child(track(move || on.get()))
        .drag_value(DragValue::new(Moving(key)))
        .drag_preview(ghost(shown.icon, shown.name));
        landing(line, false, |_: &Moving| true, move |m: Moving, after| {
            let target = target.clone();
            drops(Box::new(move |v, r| {
                put(v, r, &m.0, |others, _| others.iter().position(|c| c.key == target).map(|at| at + usize::from(after)))
            }));
        })
    };
    view()
        .w(|| wide(350.0))
        .child(
            input()
                .value(move || query.get())
                .on_change(move |q: &str| query.set(q.to_owned()))
                .on_submit(move |_: &str| {
                    // Return turns the first one found, or makes the one named.
                    match cols.with_untracked(|c| c.first().cloned()) {
                        Some((key, on)) if query.with_untracked(|q| !q.trim().is_empty()) => first(turn(key, !on)),
                        Some(_) => {}
                        None => new(),
                    }
                })
                .auto_focus(untracked(|| !touch()))
                .placeholder("Search…")
                .label("Search")
                .text_size(|| words(13.0))
                .text_color(|| theme().foreground)
                .px(px(8.0))
                .h(|| px(if touch() { 40.0 } else { 28.0 })),
        )
        .child(
            scroll().flex_grow(0.0).keyboard_taps(KeyboardTaps::Handled).max_h(list_room).child(
                view()
                    .child(when(move || query.with(|q| "name".contains(&q.trim().to_lowercase())), || {
                        view().flex_row().items_center().h(pick_line).pl(px(34.0)).child(crate::props::named_object("Aa", "Name".to_owned(), false))
                    }))
                    .child(each(move || cols.get(), |c| c.0.clone(), move |c, _| row(c.with_untracked(|c| c.0.clone()), computed(move || c.with(|c| c.1))))),
            ),
        )
        .child(rule())
        .child(
            menu_row(move || match unknown.get_untracked() {
                Some(name) => naming.set(Some(Some(name))),
                None => naming.set(Some(None)),
            })
            .gap(px(6.0))
            .child(sign(Sign::Plus, 20.0, || theme().muted_foreground))
            .child(plain(move || {
                SharedString::from(unknown.get().map_or_else(|| "Add property".to_owned(), |name| format!("New property “{name}”")))
            })),
        )
}
