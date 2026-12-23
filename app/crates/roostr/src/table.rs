//! A query's, a collection's or a type's records as a table.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::data_table::ColumnFixed;
use nsh_base::{
    DataTable, DataTableApi, DataTableCell, DataTableClasses, DataTableColumn, DataTableColumnMove,
    DataTableContextMenu, DataTableEvent, DataTableHeaderCell, DataTablePress, DataTableRows, DataTableSort, DataTableSortDirection,
    data_table, input, theme, tooltip,
};
use nsh_core::element::palette::{self, Hue};
use nsh_core::keymap::{Modifiers, OverFocused, When};
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, AccessibilityState, Checked, AuxClickButton, AuxClickEvent, MouseEvent, PressEvent, TouchEvent};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, type_icon};
use roostr_core::page_find::{self, cell_of};
use roostr_core::relations::{current_space_id, object_space_id};
use roostr_core::serving::{MachineRow, machine_name};
use roostr_core::types::{QueryRow, RelationDef, Value, field_str, is_locked_tool};
use roostr_core::{State, StoreEvent, api, lite, lite_ui, options};
use roostr_views::config::{self, Col, FilterRule, MIN_WIDTH, NAME_MIN_WIDTH, SortRule};
use roostr_views::input::ViewInput;
use roostr_views::load::{Ask, Loaded};
use roostr_views::query::{
    DataViewKind, find_rel, link_ids, row_icon, row_name, scoped_relations, string_items, table_body,
};
use roostr_views::rows::{cell_value, col_name, format_of, is_editable};

use crate::band::{Band, Places};
use crate::cards::{Cards, board, gallery, month};
use crate::controls::{add_column, controls, make};
use crate::live::{act, later, peek, read};
use crate::props::{self, Pick, picks, popped};
use crate::rows::{self, Menu, Picked, pick_box, spot};
use crate::settings::{hint, quiet, says};
use crate::shell::{listed, token};

/// Rows asked for at a time.
const PAGE: usize = 100;
const EVERY: usize = 5000;
/// A row's height, and the titles'.
pub(crate) const ROW: f32 = 35.0;
/// The column of boxes that pick rows.
const PICK: &str = "__pick";
/// The column under the "+" that adds one.
const PLUS: &str = "__plus";
/// Commits come in bursts; the rows are asked for once per burst.
const SETTLE: Duration = Duration::from_millis(400);

/// Counts what was written, here or on another device.
#[derive(Default)]
struct Commits(u64);

fn commits() -> Memo<u64> {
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

/// What the view's object says: its query and its columns.
#[derive(Clone, PartialEq)]
pub(crate) struct Spec {
    input: ViewInput,
    pub cols: Vec<Col>,
    pub name_width: Option<f32>,
    pub layout: String,
    /// What a board groups by, and what a calendar shows by.
    pub group: String,
    pub date: String,
    /// The properties a card shows: those chosen, none when none were.
    pub visible: Vec<String>,
    pub filters: Vec<FilterRule>,
    pub sorts: Vec<SortRule>,
}

fn spec(id: &str, kind: DataViewKind, search: &str, s: &State) -> Option<Spec> {
    let object = s.store.object(id)?;
    let relations = scoped_relations(s, &object);
    let sorts = config::view_sorts(&object.fields);
    let members = (kind == DataViewKind::Collection && sorts.is_empty())
        .then(|| config::member_ids(&object.fields));
    Some(Spec {
        input: ViewInput {
            body: table_body(s, &object, kind, search, &relations),
            sorts,
            members,
            // The commits say when to ask again.
            updated_at: 0,
        },
        cols: config::stored_columns(&object.fields),
        name_width: config::stored_name_width(&object.fields),
        layout: config::view_type(&object.fields).to_owned(),
        group: config::group_key(&object.fields).to_owned(),
        date: config::date_key(&object.fields).to_owned(),
        visible: config::visible_keys(&object.fields),
        filters: config::parse_filters(&object.fields),
        sorts: config::parse_sorts(&object.fields),
    })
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

pub(crate) fn table(id: String, kind: DataViewKind) -> impl IntoElement {
    let search = signal(String::new());
    let of = id.clone();
    let spec = computed(move || search.with(|q| read(|s| spec(&of, kind, q, s))));
    let chosen = signal(None::<(String, bool)>);
    let picked = Picked::new();
    let ask = computed(move || {
        let chosen = chosen.get();
        let chosen = chosen.as_ref().map(|(key, desc)| (key.as_str(), *desc));
        spec.with(|s| {
            let s = s.as_ref()?;
            let mut columns: Vec<String> = s.cols.iter().map(|c| c.key.clone()).collect();
            let table = s.layout == "table";
            if !table {
                columns = s.visible.clone();
                columns.extend([s.group.clone(), s.date.clone()].into_iter().filter(|k| !k.is_empty()));
            }
            Some((Ask::new(&s.input, &columns, chosen.filter(|_| table))?, table))
        })
    });
    let shown = signal(Shown::default());
    let entry = Entry::new(shown);
    let loading = signal(false);
    // Only the answer to the last question counts.
    let turn = Rc::new(Cell::new(0u64));
    // What asks runs again and again; an answer on its way outlives that, not the table.
    let table = Owner::current();
    let of = id.clone();
    let relations = computed(move || read(|s| s.store.object(&of).map(|o| scoped_relations(s, &o)).unwrap_or_default()));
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
    let reach = Cell::new(PAGE);
    // `more`: the page after the rows held; else those rows again.
    let load = Rc::new(move |more: bool, keep: bool| {
        turn.set(turn.get() + 1);
        let (now, turn) = (turn.get(), turn.clone());
        let Some((ask, table_shown)) = ask.get_untracked() else {
            shown.set(Shown(Rc::new(Held { asked: true, ..Held::default() })));
            return;
        };
        let held = shown.with_untracked(|r| r.0.loaded.rows.len());
        let (from, limit) = match (more, keep) {
            // A board, a month and a gallery show every record.
            _ if !table_shown => (0, EVERY),
            (true, _) => {
                reach.set(held + PAGE);
                (held, PAGE)
            }
            (false, keep) => {
                if !keep {
                    reach.set(PAGE);
                }
                (0, reach.get())
            }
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
                let known: std::collections::HashSet<String> =
                    loaded.rows.iter().map(|r| r.id.clone()).collect();
                loaded.rows.extend(next.into_iter().filter(|r| !known.contains(&r.id)));
            }
            let held = Held { loaded, asked: true, relations: relations.get_untracked() };
            // Most commits change nothing here: the cells stay as they are drawn.
            if shown.with_untracked(|r| *r.0 != held) {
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

    let layout = computed(move || spec.with(|s| s.as_ref().map(|s| s.layout.clone()).unwrap_or_default()));
    let total = move || {
        shown.with(|r| match (r.0.asked, r.0.loaded.total) {
            (false, _) => String::new(),
            (true, 1) => "1 object".to_owned(),
            (true, n) => format!("{n} objects"),
        })
    };
    let holds = kind == DataViewKind::Collection;
    let empty = computed(move || {
        let none = shown.with(|r| r.0.asked && r.0.loaded.rows.is_empty()) && !loading.get();
        none.then(|| spec.with(|s| s.as_ref().map(|s| nothing(s, holds, search.with(String::is_empty)))).unwrap_or_default())
    });
    let about = id.clone();
    let grid_shown = computed(move || layout.with(|l| !matches!(l.as_str(), "kanban" | "calendar" | "gallery")));
    crate::find::source(&id, 1, move || spots(&shown.get().0, spec, grid_shown.get()), move |hit| {
        let Some((row, key)) = cell_of(&hit.spot) else { return };
        let at = shown.with_untracked(|r| r.0.loaded.rows.iter().position(|r| r.id == row));
        if let (Some(at), Some(table)) = (at, entry.table.api::<DataTableApi>()) {
            table.scroll_to_row(at as u32, None);
            table.scroll_to_column(key.to_owned(), None);
        }
    });
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(10.0))
                .px(crate::shell::margin)
                .pb(px(8.0))
                .child(
                    input()
                        .value(move || search.get())
                        .on_change(move |q: &str| search.set(q.to_owned()))
                        .placeholder("Search…")
                        .text_size(px(13.0))
                        .text_color(|| theme().foreground)
                        .min_w(px(120.0))
                        .flex_1(),
                )
                .child(text(total).text_size(px(12.0)).text_color(|| theme().muted_foreground))
                .child({
                    let (of, named) = (id.clone(), id.clone());
                    when(move || picked.any(), move || rows::bar(named.as_str().into(), picked, holds))
                        .otherwise(move || controls(of.clone(), kind, spec, entry))
                }),
        )
        .child(view().px(crate::shell::margin).child(whole(about, kind)).child(says(entry.trouble, true)).child(dynamic(move || {
            Some(view().pb(px(8.0)).child(hint(empty.get()?)))
        })))
        .child(dynamic(move || {
            let (id, load) = (id.clone(), load.clone());
            let layout = layout.get();
            Some(untracked(|| {
                let cards = || Cards { spec, shown, menu: Menu::new(Picked::new()) };
                match layout.as_str() {
                    "kanban" => board(id, holds, cards()).into_element(),
                    "calendar" => month(id, holds, cards()).into_element(),
                    "gallery" => gallery(id, holds, cards()).into_element(),
                    _ => {
                        let look = Look { spec, shown, chosen, picked, entry, editing: signal(None) };
                        grid(id, kind, look, loading, move || load(true, true)).into_element()
                    }
                }
            }))
        }))
}

/// What a view without rows says.
fn nothing(s: &Spec, holds: bool, searched: bool) -> &'static str {
    if holds && s.input.body.is_none() {
        "Nothing in this collection yet. Add objects, or make a new one."
    } else if !searched || !s.filters.is_empty() {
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

/// The line under a table's rows that adds one by its name.
#[derive(Clone, Copy)]
pub(crate) struct Entry {
    on: Signal<bool>,
    name: Signal<String>,
    /// Why nothing was added.
    pub trouble: Signal<String>,
    shown: Signal<Shown>,
    table: ComponentRef<DataTable>,
}

impl Entry {
    fn new(shown: Signal<Shown>) -> Self {
        Self { on: signal(false), name: signal(String::new()), trouble: signal(String::new()), shown, table: component_ref() }
    }

    /// Ready to type, and in sight.
    pub(crate) fn begin(self) {
        self.on.set(true);
        if let Some(table) = self.table.api::<DataTableApi>() {
            table.scroll_to_row(self.shown.with_untracked(|s| s.0.loaded.rows.len() as u32), Some(true));
        }
    }

    fn end(self) {
        self.name.set(String::new());
        self.on.set(false);
    }
}

/// What a table draws from.
#[derive(Clone, Copy)]
struct Look {
    spec: Memo<Option<Spec>>,
    shown: Signal<Shown>,
    chosen: Signal<Option<(String, bool)>>,
    picked: Picked,
    entry: Entry,
    /// The cell being changed: its row and its property.
    editing: Signal<Option<(String, String)>>,
}

impl Look {
    /// The row at `at`; none for the line that adds one.
    fn row(self, at: u32) -> Option<String> {
        self.shown.with_untracked(|r| Some(r.0.loaded.rows.get(at as usize)?.id.clone()))
    }
}

fn grid(id: String, kind: DataViewKind, with: Look, loading: Signal<bool>, more: impl Fn() + 'static) -> impl IntoElement {
    let Look { spec, shown, chosen, picked, entry, editing } = with;
    let menu = Menu::new(picked);
    let holds = kind == DataViewKind::Collection;
    let places = Places::default();
    let busy = computed(move || editing.with(|e| e.as_ref().map(|e| e.0.clone())));
    let band = Band::new(places.clone(), picked, shown, busy);
    let columns = computed(move || {
        let relations = shown.with(|r| r.0.clone());
        spec.with(|s| s.as_ref().map(|s| columns(s, &relations.relations)).unwrap_or_default())
    });
    // What a cell says also hangs on what it links, which only a commit changes.
    let commits = commits();
    let rows = move || {
        commits.get();
        shown.with(|r| texts(&r.0, spec))
    };
    let marked = move || {
        if !picked.any() {
            return Vec::new();
        }
        let class = |r: &QueryRow| if picked.has(&r.id) { "bg-accent" } else { "" }.into();
        shown.with(|r| r.0.loaded.rows.iter().map(class).collect())
    };
    let sort = move || {
        let own = || spec.with(|s| s.as_ref()?.input.sorts.first().map(|s| (s.key.clone(), s.desc)));
        chosen.get().or_else(own).map(|(key, desc)| {
            let mut sort = DataTableSort::default();
            sort.key = key.into();
            sort.direction = if desc { DataTableSortDirection::Descending } else { DataTableSortDirection::Ascending };
            sort
        })
    };
    let layout = Rc::new(Layout { id: id.clone(), widths: RefCell::default(), order: RefCell::default(), turn: Cell::new(0) });
    let moved = layout.clone();
    let made: Rc<str> = id.as_str().into();
    let drawn = places.clone();
    let table = data_table()
        .component_ref(&entry.table)
        .flex_1()
        .columns(move || columns.get())
        // The table's own titles stay as they were first drawn, whatever the columns become.
        .render_header_cell(move |at: &DataTableHeaderCell| {
            let at = at.column as usize;
            text(move || columns.with(|c| c.get(at).and_then(|c| c.title.clone())).unwrap_or_default()).number_of_lines(1)
        })
        .data(rows)
        .row_classes(marked)
        .sort(sort)
        .on_sort_change(move |s: &Option<DataTableSort>| {
            chosen.set(s.as_ref().map(|s| {
                (s.key.to_string(), s.direction == DataTableSortDirection::Descending)
            }));
        })
        .row_height(px(ROW))
        .font_size(px(13.0))
        .row_header(Some(false))
        .column_selectable(false)
        .select_on_modifier_press(false)
        // More rows would push the line being typed in away. (The table's own `loading` would
        // cover the rows, and take every press on them.)
        .has_more(move || !loading.get() && !entry.on.get() && shown.with(|r| r.0.loaded.rows.len() < r.0.loaded.total))
        .on_load_more(more)
        .on_column_resize(move |event: &DataTableEvent| {
            if let DataTableEvent::ColumnResize(key, width) = event {
                layout.clone().resized(key, width.0);
            }
        })
        .on_column_move(move |event: &DataTableColumnMove| moved.clone().moved(event))
        .on_row_activate(move |row: &u32| {
            if let Some(id) = with.row(*row) {
                open(id);
            }
        })
        .on_row_press(move |e: &DataTablePress| match with.row(e.row) {
            Some(id) => {
                let keys = Modifiers { ctrl: e.control, alt: e.alt, shift: e.shift, cmd: e.platform, ..Modifiers::default() };
                picked.press(&id, keys, shown);
            }
            None => entry.begin(),
        })
        .on_context_menu(move |e: &DataTableContextMenu| {
            if let Some(id) = e.row.and_then(|row| with.row(row)) {
                menu.open(&id, point(e.x, e.y));
            }
        })
        .render_cell(move |at: &DataTableCell| shown.with_untracked(|r| match r.0.loaded.rows.get(at.row as usize) {
            Some(row) => cell(&r.0, row, at, with, &drawn),
            None => entry_cell(at, entry, &made, kind, &drawn),
        }))
        .classes(look());
    let over = signal(false);
    effect(move || {
        if over.get() {
            sideways(entry.table, spec);
        }
    });
    let (follow, middle) = (band.clone(), places);
    let body = view()
        .flex_1()
        .min_h(px(0.0))
        .element_ref(&band.over)
        .on_touch(move |e: &TouchEvent| follow.follow(e))
        .on_mouse_enter(move |_: &MouseEvent| over.set(true))
        .on_mouse_leave(move |_: &MouseEvent| over.set(false))
        .on_aux_click(move |e: &AuxClickEvent| {
            let (places, y) = (middle.clone(), e.page_position.y);
            if e.button == AuxClickButton::Middle {
                spawn(async move {
                    if let Some(id) = places.row(y).await.and_then(|row| with.row(row as u32)) {
                        open_tab(id);
                    }
                });
            }
        })
        .child(table)
        .child(band.shown())
        .child(
            view()
                .absolute()
                .top_0()
                .right_0()
                .size(px(ROW))
                .items_center()
                .justify_center()
                .bg(|| theme().background)
                .border_b_1()
                .border_color(|| theme().border)
                .child(add_column(id.as_str().into(), spec)),
        );
    view().flex_1().min_h(px(0.0)).child(body).child(menu.shown(id.as_str().into(), holds))
}

/// The left and right arrows move the columns of the table under the pointer.
fn sideways(table: ComponentRef<DataTable>, spec: Memo<Option<Spec>>) {
    let keys = || KeyOptions { when: When::NotEditing, repeat: true, over_focused: OverFocused::Always, ..KeyOptions::default() };
    let go = move |right: bool| {
        let Some(table) = table.api::<DataTableApi>() else { return };
        let seen = table.visible_columns();
        let key = spec.with_untracked(|s| {
            let cols = &s.as_ref()?.cols;
            // The first two, picking and the name, stay where they are.
            let first = (seen.start as usize).saturating_sub(2);
            let to = if right { first + 1 } else { first.saturating_sub(1) };
            Some(cols.get(to).or(cols.last())?.key.clone())
        });
        if let Some(key) = key {
            table.scroll_to_column(key, Some(true));
        }
    };
    on_key_with("left", keys(), move |_| go(false));
    on_key_with("right", keys(), move |_| go(true));
}

fn look() -> DataTableClasses {
    let mut look = DataTableClasses::default();
    look.root = Some("bg-background text-foreground".into());
    look.header_cell = Some("px-[10px] text-[12px] text-muted-foreground border-b border-border bg-background".into());
    look.cell = Some("border-b border-border".into());
    look.row_hover = Some("bg-muted".into());
    look.row_selected = Some("bg-accent".into());
    look
}

fn columns(s: &Spec, relations: &[RelationDef]) -> Vec<DataTableColumn> {
    let mut name = DataTableColumn::default();
    name.key = "name".into();
    name.title = Some("Name".into());
    name.width = Some(px(s.name_width.unwrap_or(260.0)));
    name.min_width = Some(px(NAME_MIN_WIDTH));
    name.grow = Some(1.0);
    name.sortable = true;
    name.fixed = ColumnFixed::Left;
    name.movable = Some(false);
    let rest = s.cols.iter().map(|c| {
        let mut col = DataTableColumn::default();
        col.key = c.key.clone().into();
        col.title = Some(col_name(&c.key, relations).into());
        col.width = Some(px(c.width));
        col.min_width = Some(px(MIN_WIDTH));
        col.sortable = true;
        col
    });
    let mut pick = DataTableColumn::default();
    pick.key = PICK.into();
    pick.title = Some("".into());
    pick.width = Some(px(34.0));
    pick.fixed = ColumnFixed::Left;
    pick.movable = Some(false);
    pick.resizable = Some(false);
    pick.selectable = Some(false);
    let mut plus = DataTableColumn::default();
    plus.key = PLUS.into();
    plus.title = Some("".into());
    plus.width = Some(px(ROW));
    plus.fixed = ColumnFixed::Right;
    plus.movable = Some(false);
    plus.resizable = Some(false);
    plus.selectable = Some(false);
    [pick, name].into_iter().chain(rest).chain([plus]).collect()
}

/// The cells as text: what is copied, measured and read out. The line that adds a row is the last.
fn texts(held: &Held, spec: Memo<Option<Spec>>) -> DataTableRows {
    let rows = &held.loaded.rows;
    let count = if held.asked { rows.len() + 1 } else { 0 };
    // A row is drawn again when a field here changes: its tick and icon have none of their own.
    let changed = rows.iter().map(|r| r.updated_at as f64);
    let mut out = DataTableRows::new(count).texts("name", rows.iter().map(row_name)).numbers("__changed", changed);
    let cols = spec.with(|s| s.as_ref().map(|s| s.cols.clone()).unwrap_or_default());
    peek(|s| {
        for col in cols {
            let text = |r| one_line(&cell_value(s, r, &col.key, &held.relations, &held.loaded.serving));
            out = std::mem::take(&mut out).texts(&col.key, rows.iter().map(text));
        }
    });
    if !held.loaded.serving.is_empty() {
        let why = |r: &QueryRow| held.loaded.serving.get(&r.id).map(|s| s.text.as_str()).unwrap_or_default();
        out = out.texts("__serving", rows.iter().map(why));
    }
    out
}

/// The cells as finding text reads them, row by row; cards show their names.
fn spots(held: &Held, spec: Memo<Option<Spec>>, cells: bool) -> Vec<(String, String)> {
    let cols = spec.with(|s| s.as_ref().filter(|_| cells).map(|s| s.cols.clone()).unwrap_or_default());
    let mut out = Vec::new();
    peek(|s| {
        for row in &held.loaded.rows {
            out.push((page_find::cell(&row.id, "name"), row_name(row)));
            for col in cols.iter().filter(|c| format_of(&held.relations, &c.key) != "checkbox") {
                let text = one_line(&cell_value(s, row, &col.key, &held.relations, &held.loaded.serving));
                if !text.is_empty() {
                    out.push((page_find::cell(&row.id, &col.key), text));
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

/// The widths and the order the reader gives the columns, saved once they stop changing.
struct Layout {
    id: String,
    widths: RefCell<HashMap<String, f32>>,
    order: RefCell<Vec<String>>,
    turn: Cell<u64>,
}

impl Layout {
    fn resized(self: Rc<Self>, key: &str, width: f32) {
        self.widths.borrow_mut().insert(key.to_owned(), width);
        self.save();
    }

    fn moved(self: Rc<Self>, event: &DataTableColumnMove) {
        *self.order.borrow_mut() = event.order.iter().map(ToString::to_string).collect();
        self.save();
    }

    fn save(self: Rc<Self>) {
        self.turn.set(self.turn.get() + 1);
        let now = self.turn.get();
        // Saved even when the page is left right after.
        let save = async move {
            timer(SETTLE).await;
            if self.turn.get() != now {
                return;
            }
            let Some(object) = peek(|s| s.store.object(&self.id)) else { return };
            let widths = self.widths.take();
            let order = self.order.take();
            let mut cols = config::stored_columns(&object.fields);
            for col in &mut cols {
                col.width = widths.get(&col.key).copied().unwrap_or(col.width);
            }
            cols.sort_by_key(|c| order.iter().position(|k| *k == c.key));
            let name = widths.get("name").copied().or(config::stored_name_width(&object.fields));
            let value = config::columns_value(&cols, name);
            act(|s| api::note::set_field(&self.id, "viewRelations", value, s).detach_and_log_err(&s.rt));
        };
        Owner::detached().run(|| spawn(save));
    }
}

fn line(label: impl Into<SharedString>) -> Text {
    text(label.into()).text_size(px(13.0)).number_of_lines(1).flex_shrink(1.0)
}

/// An emoji or a small picture before a name.
pub(crate) fn mark(icon: &str) -> AnyElement {
    if is_image_icon(icon) {
        return image(icon.to_owned()).size(px(15.0)).flex_shrink(0.0).rounded(px(3.0)).into_element();
    }
    text(icon.to_owned()).text_size(px(13.0)).flex_shrink(0.0).into_element()
}

fn boxed() -> View {
    view().flex_1().h_full().flex_row().items_center().gap(px(5.0)).px(px(10.0)).overflow_hidden()
}

/// A cell of the line under the rows.
fn entry_cell(at: &DataTableCell, entry: Entry, view_id: &Rc<str>, kind: DataViewKind, places: &Places) -> AnyElement {
    match at.key.as_ref() {
        PICK => boxed().element_ref(&places.mark(at.row as usize)).into_element(),
        "name" => {
            let view_id = view_id.clone();
            let add = Rc::new(move |name: &str| {
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return entry.end();
                }
                entry.name.set(String::new());
                // The line stays, for the next one.
                let kept = name.clone();
                make(&view_id, kind, name, None, move |made| {
                    entry.trouble.set(made.err().map(|why| why.to_string()).unwrap_or_default());
                    if entry.trouble.with_untracked(|t| !t.is_empty()) {
                        entry.name.set(kept.clone());
                    }
                });
            });
            let typing = move || {
                let (add, left) = (add.clone(), add.clone());
                input()
                    .value(move || entry.name.get())
                    .on_change(move |t: &str| entry.name.set(t.to_owned()))
                    .on_submit(move |t: &str| add(t))
                    .submit_behavior(SubmitBehavior::Submit)
                    .on_key_press(move |key: &str| {
                        if key == "Escape" {
                            entry.end();
                        }
                    })
                    // What was typed is made also when the line is left.
                    .on_blur(move || {
                        left(&entry.name.get_untracked());
                        entry.on.set(false);
                    })
                    .auto_focus(true)
                    .placeholder("Name, then Return")
                    .label("New object's name")
                    .text_size(px(13.0))
                    .text_color(|| theme().foreground)
                    .flex_1()
                    .h(px(24.0))
            };
            let sign = move || {
                spot("New object")
                    .justify_center()
                    .on_press(move || entry.begin())
                    .child(text("+ New object").text_size(px(13.0)).text_color(|| theme().muted_foreground))
            };
            boxed().child(when(move || entry.on.get(), typing).otherwise(sign)).into_element()
        }
        _ => boxed().into_element(),
    }
}

fn cell(held: &Held, row: &QueryRow, at: &DataTableCell, with: Look, places: &Places) -> AnyElement {
    let Look { shown, picked, editing, .. } = with;
    let key = at.key.as_ref();
    let found = crate::find::wash(page_find::cell(&row.id, key));
    match key {
        PICK => {
            return pick_box(row.id.clone(), row_name(row), picked, shown)
                .element_ref(&places.mark(at.row as usize))
                .into_element();
        }
        PLUS => return boxed().into_element(),
        "name" => return name_cell(row, at, with).bg(found).into_element(),
        _ => {}
    }
    if let Some(offer) = crate::status::signed_out(row, key) {
        return boxed().child(offer).into_element();
    }
    let locked = is_locked_tool(&row.fields);
    if key == "serving" {
        return served(held, row, locked, with);
    }
    let editable = !locked && is_editable(&held.relations, key);
    let format = format_of(&held.relations, key);
    let label = col_name(key, &held.relations);
    if format == "checkbox" {
        return tick(row, key, label, editable, with).flex_1().px(px(10.0)).into_element();
    }
    let value = value_of(held, row, at, boxed().bg(found));
    let Some(rel) = find_rel(&held.relations, key).filter(|_| editable).cloned() else { return value };
    let (rel, id) = (Rc::new(rel), row.id.clone());
    let me = (id.clone(), key.to_owned());
    let mine = {
        let me = me.clone();
        computed(move || editing.with(|e| e.as_ref() == Some(&me)))
    };
    let edited = when(move || mine.get(), move || {
        let of = id.clone();
        later(move |s| s.store.ensure_object(&of));
        let cell = props::Cell { object: id.as_str().into(), rel: rel.clone(), locked: false, opened: true, bulk: None };
        view()
            .absolute()
            .inset_0()
            .justify_center()
            .px(px(10.0))
            .bg(|| theme().background)
            .border_1()
            .border_color(|| theme().primary)
            .overflow_hidden()
            .child(props::editor(cell))
    });
    spot(format!("{label} of {}", row_name(row)))
        .on_press(move |e: &PressEvent| {
            if !picked.held(&me.0, e.modifiers, shown) {
                editing.set(Some(me.clone()));
            }
        })
        .child(value)
        .child(edited)
        .into_element()
}

/// A row's name, after its icon, or its tick for what is done or not.
fn name_cell(row: &QueryRow, at: &DataTableCell, with: Look) -> View {
    let Look { shown, picked, .. } = with;
    let task = peek(|s| s.store.layout_of(&row.type_key)) == "task";
    let lead = match task {
        true => tick(row, "done", format!("{} is done", row_name(row)), true, with).into_element(),
        false => mark(&peek(|s| row_icon(s, row))),
    };
    let id = row.id.clone();
    boxed()
        .gap(px(7.0))
        .role(AccessibilityRole::Button)
        .on_press(move |e: &PressEvent| picked.press(&id, e.modifiers, shown))
        .child(lead)
        .child(line(at.text.clone()).font_weight(FontWeight::MEDIUM))
}

/// Which computer serves a row: a press chooses another, and says why the one it has can't.
fn served(held: &Held, row: &QueryRow, locked: bool, with: Look) -> AnyElement {
    let Some(info) = held.loaded.serving.get(&row.id) else { return boxed().into_element() };
    let bad = info.warning;
    let sign = view()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child((!info.icon.is_empty()).then(|| mark(&info.icon)))
        .child(line(info.label.clone()).text_color(move || if bad { theme().destructive } else { theme().foreground }));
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
    let cell = boxed().label(format!("Served by of {}", row_name(row))).tooltip(about);
    if locked {
        return cell.child(sign).into_element();
    }
    let open = signal(false);
    let (id, machines) = (row.id.clone(), Rc::new(held.loaded.machines.clone()));
    let now = field_str(&row.fields, "served_by").to_owned();
    let of = id.clone();
    let cell = cell.on_press(move |e: &PressEvent| {
        if !with.picked.held(&of, e.modifiers, with.shown) {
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
            .max_w(px(300.0))
            .child(view().px(px(8.0)).py(px(6.0)).child(hint(why.clone())))
            .child(picks(all, pick, None))
    }))
    .into_element()
}

/// A property's value as a cell shows it.
fn value_of(held: &Held, row: &QueryRow, at: &DataTableCell, boxed: View) -> AnyElement {
    let key = at.key.as_ref();
    let value = row.fields.get(key);
    match format_of(&held.relations, key) {
        "tag" | "status" => {
            let options = find_rel(&held.relations, key).map(|r| r.options.as_slice()).unwrap_or_default();
            let pills = string_items(value).into_iter().map(|item| {
                let color = options.iter().find(|o| o.text == item).map_or("", |o| o.color.as_str());
                pill(item, color)
            });
            boxed.child(pills.collect::<Vec<_>>()).into_element()
        }
        "object" => {
            let links = value.map(link_ids).unwrap_or_default().into_iter().map(link);
            boxed.child(links.collect::<Vec<_>>()).into_element()
        }
        _ => {
            let bad = !at.text.is_empty() && key == "error";
            let quiet = matches!(key, "type" | "createdAt" | "updatedAt");
            let icon = match key {
                "type" => peek(|s| type_icon(&s.store, &row.type_key, &object_space_id(&s.store, &row.fields))),
                _ => String::new(),
            };
            let label = line(at.text.clone()).text_color(move || {
                let theme = theme();
                if bad {
                    theme.destructive
                } else if quiet {
                    theme.muted_foreground
                } else {
                    theme.foreground
                }
            });
            let boxed = if icon.is_empty() { boxed } else { boxed.child(mark(&icon)) };
            boxed.child(label).into_element()
        }
    }
}

/// An option in its own colour.
pub(crate) fn pill(label: String, color: &str) -> AnyElement {
    let hue = options::TAG_COLORS.iter().find(|c| c.name == color).map(|c| hue(c.hue));
    let ink = move || match hue {
        Some(hue) => AdaptiveColor::new(hue.shade(600), hue.shade(300)),
        None => theme().foreground,
    };
    view()
        .h(px(20.0))
        .justify_center()
        .px(px(7.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(move || ink().opacity(0.5))
        .child(text(label).text_size(px(12.0)).number_of_lines(1).text_color(ink))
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

/// A linked object: it opens on a press.
fn link(id: String) -> AnyElement {
    let (icon, name) = peek(|s| listed(&id, s));
    view()
        .role(AccessibilityRole::Link)
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .h(px(20.0))
        .px(px(7.0))
        .rounded(px(6.0))
        .bg(|| token("accent"))
        .on_press(move |e: &PressEvent| opens(id.clone(), e))
        .child(mark(&icon))
        .child(text(name).text_size(px(12.0)).number_of_lines(1))
        .into_element()
}

/// A checkbox as tall as its row: a press flips it.
fn tick(row: &QueryRow, key: &str, label: String, editable: bool, with: Look) -> View {
    let on = signal(row.fields.get(key).and_then(|v| v.bool_value) == Some(true));
    let (id, key) = (row.id.clone(), key.to_owned());
    view()
        .h_full()
        .justify_center()
        .role(AccessibilityRole::Checkbox)
        .label(label)
        .accessibility_state(move || AccessibilityState { checked: Some(if on.get() { Checked::True } else { Checked::False }), ..AccessibilityState::default() })
        .disabled(!editable)
        .on_press(move |e: &PressEvent| {
            if with.picked.held(&id, e.modifiers, with.shown) {
                return;
            }
            on.set(!on.get_untracked());
            let value = Value::bool(on.get_untracked());
            act(|s| api::note::set_field(&id, &key, value, s).detach_and_log_err(&s.rt));
        })
        .child(tick_box(move || on.get()))
}

/// A checkbox, as it looks.
pub(crate) fn tick_box(on: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    view()
        .size(px(16.0))
        .rounded(px(4.0))
        .border_1()
        .items_center()
        .justify_center()
        .border_color(move || if on() { theme().primary } else { theme().muted_foreground })
        .bg(move || if on() { theme().primary } else { theme().background })
        .child(when(on, || text("✓").text_size(px(11.0)).text_color(|| theme().primary_foreground)))
}

#[cfg(test)]
mod tests;
