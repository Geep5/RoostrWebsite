//! A query's, a collection's or a type's records: what is asked for, the layout that shows them,
//! and the table.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use nsh_base::{input, theme, tooltip};
use nsh_core::element::palette::{self, Hue};
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, AccessibilityState, Checked, MouseEvent, PressEvent, TouchEvent};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::is_image_icon;
use roostr_core::page_find::{self, cell_of};
use roostr_core::relations::{current_space_id, object_space_id};
use roostr_core::serving::{MachineRow, machine_name};
use roostr_core::types::{QueryRow, RelationDef, Value, field_str, is_locked_tool};
use roostr_core::{State, StoreEvent, api, lite, lite_ui, options};
use roostr_views::config::{self, Align as Side, Col, Formula};
use roostr_views::input::ViewInput;
use roostr_views::load::{Ask, Loaded};
use roostr_views::query::{DataViewKind, row_name, scoped_relations};
use roostr_views::rows::format_of;
use roostr_views::total::Total;
use roostr_views::view::{Layout, View as Shape};

use crate::band::{Band, Places};
use crate::cards::{Cards, cover_keys, lead, record};
use crate::cells::{self, On, changeable, changes_at, line_of, value};
use crate::column::{Columns, head_line, name_property, padded, sided};
use crate::controls::{bar_line, controls, make};
use crate::live::{act, computed, later, peek, read};
use crate::motion::{Met, curtain, springs, tap, tick_mark};
use crate::pinned::Page;
use crate::props::{Pick, picks, popped};
use crate::rows::{Menu, Picked, pick_box, spot};
use crate::settings::{hint, quiet, says};
use crate::shell::{is_phone, margin, touch};
use crate::signs::{Sign, sign};
use crate::views_bar;

/// What is asked for where a layout shows every record.
const EVERY: usize = 5000;
/// How tall a table's row is at least, and a phone's lines of one: its name, and its cells.
const ROW: f32 = 48.0;
const PHONE_LINE: f32 = 44.0;
/// Commits come in bursts; the rows are asked for once per burst.
const SETTLE: Duration = Duration::from_millis(400);

/// Counts what was written, here or on another device.
#[derive(Default)]
struct Commits(u64);

pub(crate) fn commits() -> Memo<u64> {
    computed(|| read(|s| s.get::<Commits>().map_or(0, |c| c.0)))
}

/// Follows the store's commits, for the open tables.
pub(crate) fn register(s: &mut State) {
    s.on_store(|s, event| {
        if matches!(event, StoreEvent::Committed(_) | StoreEvent::Reconnected | StoreEvent::Refreshed) {
            s.slot::<Commits>().0 += 1;
        }
    });
}

/// What the open view of an object says.
#[derive(Clone, PartialEq)]
struct Spec {
    input: ViewInput,
    view: Shape,
}

impl Spec {
    /// The properties its layout draws from.
    fn needs(&self) -> Vec<String> {
        let v = &self.view;
        let mut keys: Vec<String> = v.shown().map(|c| c.key.clone()).collect();
        match v.layout {
            Layout::Table => {}
            // A line under its name.
            Layout::List => keys.push("description".to_owned()),
            Layout::Gallery => keys.extend(cover_keys(&v.cover)),
            Layout::Kanban => keys.extend(cover_keys(&v.cover).into_iter().chain([v.group.clone()])),
            Layout::Calendar | Layout::Timeline | Layout::Graph => keys.extend([v.date.clone(), v.end.clone()]),
        }
        keys.retain(|k| !k.is_empty());
        keys
    }

    /// How many records are asked for at a time.
    fn page(&self) -> usize {
        match self.view.layout {
            Layout::Table | Layout::List | Layout::Gallery => views_bar::page_size(&self.view),
            _ => EVERY,
        }
    }
}

fn spec(id: &str, view: Shape, kind: DataViewKind, search: &str, s: &State) -> Option<Spec> {
    let object = views_bar::shown(id, s)?;
    let relations = scoped_relations(s, &object);
    // The commits say when to ask again.
    let input = ViewInput { updated_at: 0, ..ViewInput::new(&object, kind, search, &relations, s) };
    Some(Spec { input, view })
}

/// The rows on screen and what they were drawn with.
#[derive(Clone, Default)]
pub(crate) struct Shown(pub Rc<Held>);

#[derive(Default, PartialEq)]
pub(crate) struct Held {
    pub loaded: Loaded,
    pub asked: bool,
    pub relations: Vec<RelationDef>,
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// Whether a layout's records are part of the page, which scrolls as one; the others move in a
/// view of their own.
fn flows(layout: Layout) -> bool {
    matches!(layout, Layout::Table | Layout::List | Layout::Gallery)
}

/// The records of `id`, under `above`. As the page scrolls, the views' names and a table's titles
/// stay at its top.
pub(crate) fn table(id: String, kind: DataViewKind, above: impl IntoElement) -> impl IntoElement {
    let id: Rc<str> = id.into();
    let search = signal(String::new());
    let view_open = views_bar::open_view(&id);
    let of = id.clone();
    let spec = computed(move || {
        let view = view_open.get();
        search.with(|q| read(|s| spec(&of, view, kind, q, s)))
    });
    let picked = Picked::new();
    // What is asked, and how much of it at a time.
    let ask = computed(move || {
        spec.with(|s| {
            let s = s.as_ref()?;
            Some((Ask::new(&s.input, &s.needs(), None)?, s.page()))
        })
    });
    let layout = computed(move || view_open.with(|v| v.layout));
    let shown = signal(Shown::default());
    let entry = Entry::new(id.clone(), kind, layout, shown);
    let loading = signal(false);
    let met = stored(Met::default());
    // Only the answer to the last question counts.
    let turn = Rc::new(Cell::new(0u64));
    // What asks runs again and again; an answer on its way outlives that, not the table.
    let table = Owner::current();
    let relations = views_bar::relations(&id);
    // The space's properties can come, or change, after the rows.
    effect(move || {
        let relations = relations.get();
        let held = untracked(|| shown.get().0);
        if held.asked && held.relations != relations {
            table.run(|| {
                spawn(async move {
                    shown.set(Shown(Rc::new(Held { loaded: held.loaded.clone(), asked: true, relations })));
                })
            });
        }
    });
    // How many rows were asked for. One question can take the place of another still unanswered:
    // it asks for what that one would have brought too.
    let reach = Cell::new(0);
    // `more`: the page after the rows held; else those rows again.
    let load = Rc::new(move |more: bool, keep: bool| {
        turn.set(turn.get() + 1);
        let (now, turn) = (turn.get(), turn.clone());
        let Some((ask, page)) = ask.get_untracked() else {
            shown.set(Shown(Rc::new(Held { asked: true, ..Held::default() })));
            return;
        };
        let held = shown.with_untracked(|r| r.0.loaded.rows.len());
        let (from, limit) = if more {
            reach.set(held + page);
            (held, page)
        } else {
            reach.set(if keep { reach.get().max(page) } else { page });
            (0, reach.get())
        };
        loading.set(true);
        let rows = act(|s| ask.load(from, limit, s));
        let answer = async move {
            let got = rows.await;
            if turn.get() != now {
                return;
            }
            loading.set(false);
            let mut loaded = match got {
                Ok(loaded) => loaded,
                Err(error) => return log::error!("table rows: {error:#}"),
            };
            if more {
                let next = std::mem::take(&mut loaded.rows);
                loaded.rows = shown.with_untracked(|r| r.0.loaded.rows.clone());
                let known: HashSet<String> = loaded.rows.iter().map(|r| r.id.clone()).collect();
                loaded.rows.extend(next.into_iter().filter(|r| !known.contains(&r.id)));
            }
            let held = Held { loaded, asked: true, relations: relations.get_untracked() };
            // Most commits change nothing here: the cells stay as they are drawn.
            if shown.with_untracked(|r| *r.0 != held) {
                let ids = |h: &Held| h.loaded.rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
                let (old, new) = (shown.with_untracked(|r| ids(&r.0)), ids(&held));
                let slides = !more
                    && match layout.get_untracked() {
                        Layout::Table | Layout::List => slides(&old, &new),
                        // A card can go to another column and stay where it is among all.
                        Layout::Kanban => !old.is_empty() && old == new || slides(&old, &new),
                        _ => false,
                    };
                let gone = old.iter().filter(|id| !new.contains(id));
                met.with(|m| {
                    m.gone(gone);
                    m.come(new.iter(), slides.then(roostr_views::config::now_ms));
                });
                if slides {
                    curtain();
                }
                shown.set(Shown(Rc::new(held)));
            }
        };
        table.run(|| spawn(answer));
    });
    let asked = load.clone();
    effect(move || {
        ask.with(|_| ());
        let asked = asked.clone();
        table.run(|| spawn(async move { asked(false, false) }));
    });
    let again = load.clone();
    follow_commits(move || again(false, true));
    // The end of the rows came near. More of them would push the line being typed in away.
    let more: Rc<dyn Fn()> = Rc::new(move || {
        let left = shown.with_untracked(|r| r.0.loaded.rows.len() < r.0.loaded.total);
        if left && !loading.get_untracked() && !entry.on.get_untracked() {
            load(true, true);
        }
    });

    let holds = kind == DataViewKind::Collection;
    let empty = computed(move || {
        let none = shown.with(|r| r.0.asked && r.0.loaded.rows.is_empty()) && !loading.get();
        none.then(|| spec.with(|s| s.as_ref().map(|s| nothing(s, holds, search.with(String::is_empty)))).unwrap_or_default())
    });
    let columns = Columns::new(id.clone(), view_open, entry.room);
    crate::find::source(&id, 1, move || spots(&shown.get().0, view_open), move |hit| {
        let Some((row, key)) = cell_of(&hit.spot) else { return };
        let at = shown.with_untracked(|r| r.0.loaded.rows.iter().position(|r| r.id == row));
        if let Some(at) = at {
            entry.rows.scroll_to_index(at as u32, Percentage(0.5), Points::ZERO, false);
            let from = untracked(|| columns.start(key));
            entry.across.scroll_to(point(px(from), Points::ZERO), false);
        }
    });
    let editing = signal(None);
    let made = id.clone();
    let pins = Page::new();
    let flowing = computed(move || flows(layout.get()));
    let page = view()
        .min_h(move || px(pins.tall.get()))
        .max_h(move || if flowing.get() { Length::Auto } else { px(pins.tall.get()).into() })
        .on_layout(move |e: &Bounds<Points>| pins.long.set(e.size.height.0))
        .child(above)
        .children(controls(id.clone(), kind, search, picked, entry, pins))
        .child(view().px(margin).child(whole(id.to_string(), kind)).child(says(entry.trouble, true)).child(dynamic(move || {
            Some(view().py(px(8.0)).child(hint(empty.get()?)))
        })))
        .child(dynamic(move || {
            let (id, more, layout) = (made.clone(), more.clone(), layout.get());
            Some(untracked(|| {
                let with = Cards { view: view_open, shown, menu: Menu::new(picked), editing, entry, trouble: entry.trouble, search, met };
                match layout {
                    Layout::Table => grid(id, kind, with, columns, counted(ask, view_open, relations), more, pins).into_element(),
                    Layout::List => crate::list::list_view(id, kind, with, more).into_element(),
                    Layout::Gallery => crate::cards::gallery(id, kind, with, more).into_element(),
                    Layout::Kanban => crate::board::board(id, kind, with).into_element(),
                    Layout::Timeline => crate::timeline::timeline(id, kind, with).into_element(),
                    Layout::Calendar => crate::calendar::month(id, kind, with).into_element(),
                    Layout::Graph => crate::net::net(id, kind, with).into_element(),
                }
            }))
        }))
        .child(cells::editor(editing));
    scroll()
        .flex_1()
        .min_h(px(0.0))
        .element_ref(&pins.view)
        .on_scroll(move |e: &ScrollEvent| pins.moved.set(e.offset.y.0))
        .on_layout(move |e: &Bounds<Points>| pins.tall.set(e.size.height.0))
        .child(page)
}

/// What the columns that count come to, over every record of the view and not only those loaded;
/// asked again when what is asked for or the records change.
fn counted(ask: Memo<Option<(Ask, usize)>>, view: Memo<Shape>, relations: Memo<Vec<RelationDef>>) -> Signal<HashMap<String, Total>> {
    let totals = signal(HashMap::new());
    let asked = computed(move || {
        let count = |c: &&Col| c.formula != Formula::None;
        let cols: Vec<(String, Formula)> =
            view.with(|v| v.shown().chain([&v.name_column]).filter(count).map(|c| (c.key.clone(), c.formula)).collect());
        ask.with(|a| a.as_ref().map(|a| a.0.clone())).filter(|_| !cols.is_empty()).map(|ask| (ask, cols))
    });
    let turn = Rc::new(Cell::new(0u64));
    let here = Owner::current();
    let count = Rc::new(move || {
        turn.set(turn.get() + 1);
        let (now, turn) = (turn.get(), turn.clone());
        let Some((ask, cols)) = asked.get_untracked() else { return totals.set(HashMap::new()) };
        let cols: Vec<Col> = cols.into_iter().map(|(key, formula)| Col { formula, ..Col::new(key) }).collect();
        let answer = act(|s| relations.with_untracked(|r| ask.totals(&cols.iter().collect::<Vec<_>>(), r, s)));
        here.run(|| {
            spawn(async move {
                match answer.await {
                    Ok(got) if turn.get() == now => totals.set(got),
                    Ok(_) => {}
                    Err(why) => log::error!("a table's totals: {why:#}"),
                }
            })
        });
    });
    let first = count.clone();
    effect(move || {
        asked.with(|_| ());
        relations.with(|_| ());
        let first = first.clone();
        here.run(|| spawn(async move { first() }));
    });
    follow_commits(move || count());
    totals
}

/// Whether the rows went from `old` to `new` by some of them coming, going or moving, and are not
/// others altogether.
fn slides(old: &[String], new: &[String]) -> bool {
    let had: HashSet<&String> = old.iter().collect();
    let kept = new.iter().filter(|id| had.contains(id)).count();
    old != new && kept > 0 && kept * 2 >= old.len().min(new.len())
}

/// What a view without rows says.
fn nothing(s: &Spec, holds: bool, searched: bool) -> &'static str {
    if holds && s.input.body.is_none() {
        "Nothing in this collection yet. Add objects, or make a new one."
    } else if !searched || !s.view.filters.is_empty() {
        "No objects match."
    } else {
        "Nothing here yet."
    }
}

/// On a device that holds only part of the account: gets what the view shows, and says so until
/// it is here.
fn whole(id: String, kind: DataViewKind) -> impl IntoElement {
    let of = id.clone();
    // The space it looks through; a collection's members are got one by one.
    let space = computed(move || {
        read(|s| {
            let object = s.store.object(&of).filter(|_| kind != DataViewKind::Collection)?;
            Some(object_space_id(&s.store, &object.fields)).map(|id| if id.is_empty() { current_space_id(s) } else { id })
        })
    });
    let members = computed(move || {
        read(|s| {
            let object = s.store.object(&id).filter(|_| kind == DataViewKind::Collection && lite::status(s).is_some())?;
            Some(config::member_ids(&object.fields))
        })
    });
    effect(move || {
        if let Some(ids) = members.get() {
            later(move |s| lite_ui::fetch(ids, s));
        }
    });
    dynamic(move || Some(getting(space.get()?)))
}

/// On a device that holds only part of the account: gets the space a list is made from, and says
/// so until it is here.
pub(crate) fn getting(space: String) -> impl IntoElement {
    let of = space.clone();
    let missing = computed(move || read(|s| !of.is_empty() && !lite_ui::space_held(&of, s)));
    let of = space.clone();
    effect(move || {
        if missing.get() {
            let of = of.clone();
            later(move |s| lite_ui::ensure_space(&of, s));
        }
    });
    let notice = computed(move || read(|s| lite_ui::space_notice(&space, s)));
    dynamic(move || {
        let notice = notice.get()?;
        let load = notice.action.map(|action| quiet(action.label(), move || act(|s| action.run(s))));
        Some(view().flex_row().items_center().gap(px(10.0)).pb(px(8.0)).child(hint(notice.text)).child(load))
    })
}

/// Asks for the rows again once what was written has settled.
pub(crate) fn follow_commits(load: impl Fn() + 'static) {
    let load = Rc::new(load);
    let commits = commits();
    let seen = Cell::new(commits.get_untracked());
    let waiting = Rc::new(Cell::new(false));
    let table = Owner::current();
    effect(move || {
        if seen.replace(commits.get()) == commits.get_untracked() || waiting.replace(true) {
            return;
        }
        let (load, waiting) = (load.clone(), waiting.clone());
        let settled = async move {
            timer(SETTLE).await;
            waiting.set(false);
            load();
        };
        table.run(|| spawn(settled));
    });
}

/// The line under a table's or a list's rows that adds one by its name, and where those stand.
#[derive(Clone, Copy)]
pub(crate) struct Entry {
    on: Signal<bool>,
    name: Signal<String>,
    /// Why nothing was added.
    pub trouble: Signal<String>,
    pub shown: Signal<Shown>,
    view: Stored<(Rc<str>, DataViewKind)>,
    /// Whether the layout that is open has such a line.
    typed: Memo<bool>,
    /// The rows, which end in it.
    pub rows: ElementRef,
    /// What moves a table's columns, and how wide its own view is.
    across: ElementRef,
    room: Signal<f32>,
}

impl Entry {
    fn new(id: Rc<str>, kind: DataViewKind, layout: Memo<Layout>, shown: Signal<Shown>) -> Self {
        Self {
            on: signal(false),
            name: signal(String::new()),
            trouble: signal(String::new()),
            shown,
            view: stored((id, kind)),
            typed: computed(move || layout.with(|l| matches!(l, Layout::Table | Layout::List))),
            rows: element_ref(),
            across: element_ref(),
            room: signal(1000.0),
        }
    }

    /// Ready for the name of a new object, and in sight; where names have no line, one is made and
    /// opened.
    pub(crate) fn begin(self) {
        if self.typed.get_untracked() {
            self.on.set(true);
            return self.rows.scroll_to_end(true);
        }
        let (id, kind) = self.view.with(|v| v.clone());
        crate::controls::make_and_open(&id, kind, None, self.trouble);
    }

    fn end(self) {
        self.name.set(String::new());
        self.on.set(false);
    }

    fn add(self, name: &str) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return self.end();
        }
        self.name.set(String::new());
        // The line stays, for the next one.
        let (kept, (id, kind)) = (name.clone(), self.view.with(|v| v.clone()));
        make(&id, kind, name, None, move |made| {
            self.trouble.set(made.err().map(|why| why.to_string()).unwrap_or_default());
            if self.trouble.with_untracked(|t| !t.is_empty()) {
                self.name.set(kept.clone());
            }
        });
    }

    /// The line itself, `tall` points tall.
    pub(crate) fn line(self, tall: f32) -> impl IntoElement {
        let typing = move || {
            input()
                .value(move || self.name.get())
                .on_change(move |t: &str| self.name.set(t.to_owned()))
                .on_submit(move |t: &str| self.add(t))
                .submit_behavior(SubmitBehavior::Submit)
                .on_key_press(move |key: &str| {
                    if key == "Escape" {
                        self.end();
                    }
                })
                // What was typed is made also when the line is left.
                .on_blur(move || {
                    self.add(&self.name.get_untracked());
                    self.on.set(false);
                })
                .auto_focus(true)
                .placeholder("Name, then Return")
                .label("New object's name")
                .text_size(px(14.0))
                .text_color(|| theme().foreground)
                .flex_1()
                .h(px(tall - 12.0))
        };
        let sign = move || {
            spot("New object")
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .on_press(move || self.begin())
                .child(sign(Sign::Plus, 20.0, || theme().muted_foreground))
                .child(text("New object").text_size(px(14.0)).text_color(|| theme().muted_foreground))
        };
        view().h(px(tall)).flex_row().items_center().child(when(move || self.on.get(), typing).otherwise(sign))
    }
}

/// How a table's rows are drawn: made again when it changes.
#[derive(Clone, PartialEq)]
struct Lines {
    /// The properties in columns, and how each is lined up.
    cols: Vec<(String, Side)>,
    wrap: bool,
    icon: bool,
    phone: bool,
}

/// A table: the titles of its columns, a row each record, the line that adds one, and what is
/// counted under them.
fn grid(
    id: Rc<str>,
    kind: DataViewKind,
    with: Cards,
    columns: Columns,
    totals: Signal<HashMap<String, Total>>,
    more: Rc<dyn Fn()>,
    page: Page,
) -> impl IntoElement {
    let Cards { view: shape, shown, menu, entry, .. } = with;
    let places = Places::default();
    let band = Band::new(places.clone(), menu.picked, shown, untracked(head_line));
    let lines = computed(move || Lines {
        cols: columns.keys.with(|k| k.iter().map(|k| (k.clone(), columns.side(k))).collect()),
        wrap: shape.with(|v| v.wrap),
        icon: shape.with(|v| !v.hide_icon),
        phone: is_phone(),
    });
    let relations = computed(move || shown.with(|h| h.0.relations.clone()));
    let count = move || shown.with(|h| h.0.loaded.rows.len());
    // The names of a phone's rows stay while the columns under them move.
    let moved = animated_value(0.0);
    // How far the columns are, and the row the arrow keys are on.
    let (far, on) = (signal(0.0_f32), signal(None::<usize>));
    let row = move |at: Position| {
        let row = computed(move || {
            shown.with(|h| {
                let row = h.0.loaded.rows.get(at.index())?.clone();
                let serving = h.0.loaded.serving.get(&row.id).cloned();
                Some((row, serving))
            })
        });
        let places = places.clone();
        dynamic(move || {
            relations.with(|_| ());
            let (row, lines) = (row.get()?.0, lines.get());
            let index = at.index();
            Some(untracked(|| {
                shown.with(|h| {
                    let line = match lines.phone {
                        true => phone_row(&h.0, &row, &lines, with, columns, &moved),
                        false => desk_row(&h.0, &row, &lines, with, columns, on, index),
                    };
                    with.coming(&row.id, line.element_ref(&places.mark(index)))
                })
            }))
        })
    };
    let sides = || px(if is_phone() { 0.0 } else { margin().0 });
    let line = || view().border_t_1().border_color(|| theme().border.opacity(0.7));
    let add = move || {
        let first = view().pl(px(if is_phone() { 16.0 } else { 20.0 })).w(move || px(entry.room.get().min(520.0)));
        line().mx(sides).child(first.child(entry.line(ROW)))
    };
    let under = view()
        .child(when(move || !columns.fixed.get() && shown.with(|h| h.0.asked), add))
        .child(line().mx(sides).child(columns.foot(totals)));
    let rows = list(count, row)
        .element_ref(&entry.rows)
        .key_at(move |at| shown.with(|h| h.0.loaded.rows.get(at).map(|r| r.id.clone())))
        .estimated_item_size(px(if untracked(is_phone) { 2.0 * PHONE_LINE } else { ROW }))
        .footer(under)
        .viewport(ListViewport::Parent)
        .on_load_more(move || more());
    let wide = move || px((columns.across() + crate::column::PLUS + 2.0 * sides().0).max(entry.room.get()));
    let sheet = scroll()
        .horizontal()
        .element_ref(&entry.across)
        .scroll_value(&moved)
        .on_scroll(move |e: &ScrollEvent| far.set(e.offset.x.0))
        .flex_shrink(0.0)
        .child(view().w(wide).child(rows));
    // Not in what moves sideways, which would keep them from staying at the page's top: they
    // follow it.
    let skip = band.clone();
    let along = view().w(wide);
    let along = match untracked(is_phone) {
        true => along.bind_translate_x(&moved.mul(-1.0)),
        // Laid out where it shows: a title's menu opens at where it is laid out. (A phone's is a sheet.)
        false => along.left(move || px(-far.get())),
    };
    let titles = view()
        .z_index(1)
        .overflow_hidden()
        .bg(|| theme().background)
        // Dragged, they move and widen the columns.
        .child(view().on_touch(move |e: &TouchEvent| skip.skip(e)).child(along.child(
            // Over the first row's own line.
            view().mx(sides).border_b_1().border_color(|| theme().border.opacity(0.7)).child(columns.head()),
        )));
    // They are in neither view the wheel would move.
    let titles = page.pin(titles, bar_line, 1.0).on_wheel(move |e: &WheelEvent| {
        let by = e.delta.points(px(40.0));
        if by.x.0 != 0.0 {
            let end = untracked(|| wide().0 - entry.room.get()).max(0.0);
            far.set((far.get_untracked() + by.x.0).clamp(0.0, end));
            entry.across.scroll_to(point(px(far.get_untracked()), Points::ZERO), false);
        }
        if by.y.0 != 0.0 {
            page.scroll_by(by.y.0);
        }
    });
    let over = signal(false);
    effect(move || {
        if over.get() {
            arrows(entry, columns, far);
            steps(with, on);
        }
    });
    let follow = band.clone();
    let body = view()
        .flex_grow(1.0)
        .element_ref(&band.over)
        .on_layout(move |e: &Bounds<Points>| entry.room.set(e.size.width.0))
        .on_touch(move |e: &TouchEvent| follow.follow(e))
        .on_mouse_enter(move |_: &MouseEvent| over.set(true))
        .on_mouse_leave(move |_: &MouseEvent| {
            over.set(false);
            on.set(None);
        })
        .child(titles)
        .child(sheet)
        .child(band.shown());
    view().flex_grow(1.0).child(body).child(menu.shown(id, kind == DataViewKind::Collection))
}

/// The left and right arrows move the columns of the table under the pointer.
fn arrows(entry: Entry, columns: Columns, far: Signal<f32>) {
    let go = move |right: bool| {
        let starts = untracked(|| columns.keys.with(|k| k.iter().map(|k| columns.start(k)).collect::<Vec<_>>()));
        let now = far.get_untracked();
        let to = match right {
            true => starts.into_iter().find(|x| *x > now + 1.0),
            false => starts.into_iter().rev().find(|x| *x < now - 1.0),
        };
        if let Some(to) = to {
            entry.across.scroll_to(point(px(to), Points::ZERO), true);
        }
    };
    on_key_with("left", over_keys(), move |_| go(false));
    on_key_with("right", over_keys(), move |_| go(true));
}

/// The up and down arrows go through the rows under the pointer; Return opens the one they are on,
/// Space picks it.
pub(crate) fn steps(with: Cards, on: Signal<Option<usize>>) {
    let Cards { shown, entry, menu, .. } = with;
    let go = move |down: bool| {
        let len = shown.with_untracked(|h| h.0.loaded.rows.len());
        let to = match on.get_untracked() {
            None => 0,
            Some(at) if down => (at + 1).min(len.saturating_sub(1)),
            Some(at) => at.saturating_sub(1),
        };
        if to < len {
            on.set(Some(to));
            // As far down the view as it is in the list: always in sight, and under what stays at
            // the page's top.
            let part = to as f32 / len as f32;
            let stays = untracked(|| bar_line() + head_line());
            entry.rows.scroll_to_index(to as u32, Percentage(part), px(-stays * (1.0 - part)), false);
        }
    };
    let row = move || on.get_untracked().and_then(|at| shown.with_untracked(|h| h.0.loaded.rows.get(at).map(|r| r.id.clone())));
    on_key_with("down", over_keys(), move |_| go(true));
    on_key_with("up", over_keys(), move |_| go(false));
    let press = || KeyOptions { over_focused: OverFocused::default(), repeat: false, ..over_keys() };
    on_key_with("enter", press(), move |_| row().into_iter().for_each(open));
    on_key_with("space", press(), move |_| row().into_iter().for_each(|id| menu.picked.flip(&id)));
}

fn over_keys() -> KeyOptions {
    KeyOptions { when: When::NotEditing, repeat: true, over_focused: OverFocused::Always, ..KeyOptions::default() }
}

/// A row beside a pointer: its box in the margin, then a cell a column.
fn desk_row(held: &Held, row: &QueryRow, lines: &Lines, with: Cards, columns: Columns, on: Signal<Option<usize>>, at: usize) -> View {
    let cells: Vec<AnyElement> =
        lines.cols.iter().map(|(key, side)| cell(held, row, key, *side, lines, with, columns).into_element()).collect();
    let line = record(view().flex_row().items_stretch(), &row.id, with)
        .focusable(false)
        .min_h(px(ROW))
        .border_t_1()
        .border_color(|| theme().border.opacity(0.7))
        .bg(move || theme().accent.opacity(if on.get() == Some(at) { 1.0 } else { 0.0 }))
        .group_hover(|s| s.bg(|| theme().muted))
        .children(cells);
    let boxed = pick_box(row.id.clone(), row_name(row), with.menu.picked, with.shown);
    view()
        .group()
        .px(margin)
        .child(line)
        .child(view().absolute().top_0().h(px(ROW)).w(px(30.0)).left(|| px(margin().0 - 30.0)).child(boxed))
}

/// A row on a phone: its name, which stays, over its other cells, which move.
fn phone_row(held: &Held, row: &QueryRow, lines: &Lines, with: Cards, columns: Columns, moved: &AnimatedValue) -> View {
    let cells: Vec<AnyElement> = lines
        .cols
        .iter()
        .map(|(key, side)| {
            // A thin line between them, shorter than they are.
            let edge = view().absolute().right_0().top(px(13.0)).h(px(18.0)).w(px(1.0)).bg(|| theme().border);
            cell(held, row, key, *side, lines, with, columns).child(edge).into_element()
        })
        .collect();
    let picked = with.menu.picked;
    let (of, named) = (row.id.clone(), row_name(row));
    let boxed = when(move || picked.any(), move || view().w(px(40.0)).h(px(PHONE_LINE)).ml(px(-10.0)).child(pick_box(of.clone(), named.clone(), picked, with.shown)));
    let name = view()
        .w(move || px(with.entry.room.get()))
        .h(px(PHONE_LINE))
        .px(px(16.0))
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .bg(crate::find::wash(page_find::cell(&row.id, "name")))
        .bind_translate_x(moved)
        .child(boxed)
        .child(lines.icon.then(|| lead(row, 18.0, with)))
        .child(name_text(row).text_size(px(15.0)));
    let line = record(view(), &row.id, with).border_t_1().border_color(|| theme().border).child(name);
    line.child((!lines.cols.is_empty()).then(|| view().flex_row().children(cells)))
}

fn name_text(row: &QueryRow) -> Text {
    text(row_name(row))
        .text_size(px(14.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::MEDIUM)
        .number_of_lines(1)
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .text_color(|| theme().foreground)
}

/// The cell of `row` under the title of `key`.
fn cell(held: &Held, row: &QueryRow, key: &str, side: Side, lines: &Lines, with: Cards, columns: Columns) -> View {
    let (wide, marked) = (key.to_owned(), key.to_owned());
    let found = crate::find::wash(page_find::cell(&row.id, key));
    let tall = if lines.phone { PHONE_LINE } else { ROW };
    let frame = view()
        .w(move || px(columns.width(&wide)))
        .min_h(px(tall))
        .flex_shrink(0.0)
        .overflow_hidden()
        .bg(move || if columns.over.with(|o| o.as_ref() == Some(&marked)) { theme().muted } else { found() });
    if key == "name" {
        return name_cell(frame, row, lines, with);
    }
    let place = |v: View| {
        let v = sided(padded(v.flex_row().flex_1().min_w(px(0.0)), false), side);
        // Wrapped, every cell of a row starts where the others do.
        if lines.wrap { v.items_start().py(px(14.0)) } else { v.items_center().h(px(tall)) }
    };
    if key == "serving" {
        return frame.child(served(place(view()), held, row, with));
    }
    let rel = changeable(held, row, key);
    if format_of(&held.relations, key) == "checkbox" {
        let label = held.relations.iter().find(|r| r.key == key).map(|r| r.name.clone()).unwrap_or_default();
        let ticked = tick(row, key, label, rel.is_some(), 20.0, with.menu.picked, with.shown);
        return frame.child(place(ticked));
    }
    let on = On::Table { wrap: lines.wrap, side };
    let inside = place(view()).child(value(held, row, key, on));
    match rel {
        Some(rel) => {
            let whole = element_ref();
            frame.element_ref(&whole).child(changes_at(inside, whole, row, rel, with))
        }
        None => frame.child(inside),
    }
}

/// A row's name, after its icon, or its tick for what is done or not. The pencil that shows under
/// the pointer renames it in place.
fn name_cell(frame: View, row: &QueryRow, lines: &Lines, with: Cards) -> View {
    let Cards { menu, shown, .. } = with;
    let id = row.id.clone();
    let whole = element_ref();
    let name = name_text(row).number_of_lines(if lines.wrap { 15 } else { 1 });
    let inside = padded(view().flex_1().flex_row().gap(px(6.0)), true);
    let inside = if lines.wrap { inside.items_start().py(px(14.0)) } else { inside.items_center() };
    let inside = menu
        .rested(inside, &row.id)
        .role(AccessibilityRole::Button)
        .on_press(move |e: &PressEvent| menu.picked.press(&id, e.modifiers, shown))
        .child(lines.icon.then(|| lead(row, 20.0, with)))
        .child(name);
    let pencil = (!touch() && !is_locked_tool(&row.fields)).then(|| {
        let sign = view()
            .absolute()
            .right(px(8.0))
            .top(px(10.0))
            .size(px(28.0))
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(|| theme().background)
            .border_1()
            .border_color(|| theme().border)
            .opacity(0.0)
            .group_hover(|s| s.opacity(1.0))
            .child(sign(Sign::Pencil, 18.0, || theme().muted_foreground));
        changes_at(sign, whole, row, Rc::new(name_property()), with)
    });
    frame.element_ref(&whole).child(inside).child(pencil)
}

/// The cells as finding text reads them, row by row; where there are none, the records' names.
fn spots(held: &Held, view: Memo<Shape>) -> Vec<(String, String)> {
    let table = |v: &Shape| v.layout == Layout::Table;
    let cols: Vec<String> = view.with(|v| v.shown().filter(|_| table(v)).map(|c| c.key.clone()).collect());
    let mut out = Vec::new();
    peek(|s| {
        for row in &held.loaded.rows {
            out.push((page_find::cell(&row.id, "name"), row_name(row)));
            for key in cols.iter().filter(|k| format_of(&held.relations, k) != "checkbox") {
                let text = line_of(s, held, row, key);
                if !text.is_empty() {
                    out.push((page_find::cell(&row.id, key), text));
                }
            }
        }
    });
    out
}

pub(crate) fn one_line(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn open(id: String) {
    act(|s| navigate(Route::Object(id), s));
}

/// Opens it in a tab of its own, behind this one.
pub(crate) fn open_tab(id: String) {
    act(|s| s.nav.open_tab(Route::Object(id), true, &mut s.ui));
}

/// Opens it here, or in a tab of its own when Command was held.
pub(crate) fn opens(id: String, e: &PressEvent) {
    if e.modifiers.cmd || e.modifiers.ctrl { open_tab(id) } else { open(id) }
}

/// An emoji or a small picture before a name.
pub(crate) fn mark(icon: &str) -> AnyElement {
    mark_of(icon, 15.0)
}

/// [`mark`], `size` points tall.
pub(crate) fn mark_of(icon: &str, size: f32) -> AnyElement {
    if is_image_icon(icon) {
        return image(icon.to_owned()).size(px(size)).flex_shrink(0.0).rounded(px(size / 5.0)).into_element();
    }
    text(icon.to_owned()).text_size(px(size * 0.87)).flex_shrink(0.0).into_element()
}

/// Which computer serves a row: a press chooses another, and says why the one it has can't.
fn served(cell: View, held: &Held, row: &QueryRow, with: Cards) -> AnyElement {
    let Some(info) = held.loaded.serving.get(&row.id) else { return cell.into_element() };
    let sign = view().min_w(px(0.0)).child(value(held, row, "serving", On::Table { wrap: false, side: Side::Left }));
    let why = info.text.clone();
    let about = tooltip()
        .max_w(px(300.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(|| theme().popover)
        .border_1()
        .border_color(|| theme().border)
        .child(text(why.clone()).text_size(px(12.0)).text_color(|| theme().popover_foreground));
    let cell = cell.label(format!("Served by of {}", row_name(row))).tooltip(about);
    if is_locked_tool(&row.fields) {
        return cell.child(sign).into_element();
    }
    let open = signal(false);
    let (id, machines) = (row.id.clone(), Rc::new(held.loaded.machines.clone()));
    let now = field_str(&row.fields, "served_by").to_owned();
    let of = id.clone();
    let cell = cell.on_press(move |e: &PressEvent| {
        if !with.menu.picked.held(&of, e.modifiers, with.shown) {
            open.set(true);
        }
    });
    cell.child(popped(open, sign, move || {
        let (id, now, machines) = (id.clone(), now.clone(), machines.clone());
        let mine = now.clone();
        let all = move |q: &str| {
            let named = |m: &MachineRow| Pick {
                id: m.machine_id.clone(),
                icon: "🖥️".to_owned(),
                name: machine_name(&machines, &m.machine_id),
                color: None,
                chosen: m.machine_id == mine,
            };
            let all = machines.iter().filter(|m| !m.machine_id.is_empty()).map(named);
            all.filter(|p| p.name.to_lowercase().contains(q)).collect()
        };
        let pick = move |p: Pick| {
            open.set(false);
            act(|s| {
                let set = match p.id == now {
                    // The one it had: none in particular.
                    true => api::note::delete_field(&id, "served_by", s),
                    false => api::note::set_field(&id, "served_by", Value::string(p.id), s),
                };
                set.detach_and_log_err(&s.rt);
            });
        };
        view()
            .w(|| crate::filters::wide(300.0))
            .child(view().px(px(8.0)).py(px(6.0)).child(hint(why.clone())))
            .child(picks(all, pick, None))
    }))
    .into_element()
}

/// An option in its own colour.
pub(crate) fn pill(label: String, color: &str) -> AnyElement {
    tag(label, color, 20.0, false)
}

/// An option in its own colour, `tall` points tall: filled, or for the one of several a property
/// has, `only`, as words in a line.
pub(crate) fn tag(label: String, color: &str, tall: f32, only: bool) -> AnyElement {
    let hue = options::TAG_COLORS.iter().find(|c| c.name == color).map(|c| hue(c.hue));
    let ink = move || match hue {
        Some(hue) => AdaptiveColor::new(hue.shade(600), hue.shade(300)),
        None => theme().foreground,
    };
    let size = if tall > 20.0 { 14.0 } else { 12.0 };
    view()
        .h(px(tall))
        .justify_center()
        .px(px(if tall > 20.0 { 8.0 } else { 7.0 }))
        .max_w(relative(1.0))
        .flex_shrink(0.0)
        .rounded(px(tall / 2.0))
        .bg(move || ink().opacity(if only { 0.0 } else { 0.16 }))
        .border_1()
        .border_color(move || if only { theme().border } else { ink().opacity(0.0) })
        .child(text(label).text_size(px(size)).number_of_lines(1).text_color(ink))
        .into_element()
}

pub(crate) fn hue(hue: options::Hue) -> Hue {
    use options::Hue as Of;
    match hue {
        Of::Gray => palette::GRAY,
        Of::Red => palette::RED,
        Of::Orange => palette::ORANGE,
        Of::Amber => palette::AMBER,
        Of::Yellow => palette::YELLOW,
        Of::Lime => palette::LIME,
        Of::Green => palette::GREEN,
        Of::Emerald => palette::EMERALD,
        Of::Teal => palette::TEAL,
        Of::Cyan => palette::CYAN,
        Of::Sky => palette::SKY,
        Of::Blue => palette::BLUE,
        Of::Indigo => palette::INDIGO,
        Of::Violet => palette::VIOLET,
        Of::Purple => palette::PURPLE,
        Of::Fuchsia => palette::FUCHSIA,
        Of::Pink => palette::PINK,
        Of::Rose => palette::ROSE,
    }
}

/// A checkbox as tall as its place, `size` points big: a press flips it.
pub(crate) fn tick(row: &QueryRow, key: &str, label: String, editable: bool, size: f32, picked: Picked, shown: Signal<Shown>) -> View {
    let on = signal(row.fields.get(key).and_then(|v| v.bool_value) == Some(true));
    tick_of(row, key, on, label, editable, size, picked, shown)
}

/// [`tick`], `on` said here before the row says so.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tick_of(
    row: &QueryRow,
    key: &str,
    on: Signal<bool>,
    label: String,
    editable: bool,
    size: f32,
    picked: Picked,
    shown: Signal<Shown>,
) -> View {
    let (id, key) = (row.id.clone(), key.to_owned());
    springs(view())
        .justify_center()
        .role(AccessibilityRole::Checkbox)
        .label(label)
        .accessibility_state(move || AccessibilityState { checked: Some(if on.get() { Checked::True } else { Checked::False }), ..AccessibilityState::default() })
        .disabled(!editable)
        .on_press(move |e: &PressEvent| {
            if picked.held(&id, e.modifiers, shown) {
                return;
            }
            on.set(!on.get_untracked());
            tap(on.get_untracked());
            let value = Value::bool(on.get_untracked());
            act(|s| api::note::set_field(&id, &key, value, s).detach_and_log_err(&s.rt));
        })
        .child(tick_mark(size, move || on.get()))
}

/// A checkbox, as it looks.
pub(crate) fn tick_box(on: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    tick_mark(16.0, on)
}

#[cfg(test)]
mod tests;
