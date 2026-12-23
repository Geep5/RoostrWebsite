//! A query's, a collection's or a type's records as a table.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::data_table::ColumnFixed;
use nsh_base::{
    DataTableCell, DataTableClasses, DataTableContextMenu, DataTableColumn, DataTableColumnMove, DataTableEvent,
    DataTableRows, DataTableSort, DataTableSortDirection, button, data_table, input, theme,
};
use nsh_core::element::palette::{self, Hue};
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, type_icon};
use roostr_core::page_find::{self, cell_of};
use roostr_core::relations::object_space_id;
use roostr_core::types::{QueryRow, RelationDef, Value};
use roostr_core::{State, StoreEvent, api, options};
use roostr_views::config::{self, Col, FilterRule, MIN_WIDTH, NAME_MIN_WIDTH, SortRule};
use roostr_views::input::ViewInput;
use roostr_views::load::{Ask, Loaded};
use roostr_views::query::{
    DataViewKind, find_rel, link_ids, row_icon, row_name, scoped_relations, string_items, table_body,
};
use roostr_views::rows::{cell_value, col_name, format_of, is_editable};

use crate::cards::{board, gallery, month};
use crate::controls::controls;
use crate::live::{act, peek, read};
use crate::rows::{self, Picked};
use crate::props;
use crate::shell::{listed, token};

/// Rows asked for at a time.
const PAGE: usize = 100;
const EVERY: usize = 5000;
/// The column of boxes that pick rows.
const PICK: &str = "__pick";
/// Commits come in bursts; the rows are asked for once per burst.
const SETTLE: Duration = Duration::from_millis(400);

/// The kind of view an object is, if it is one.
pub(crate) fn kind(type_key: &str) -> Option<DataViewKind> {
    match type_key {
        "query" | "set" => Some(DataViewKind::Query),
        "collection" => Some(DataViewKind::Collection),
        "type" => Some(DataViewKind::Type),
        _ => None,
    }
}

/// Counts what was written, here or on another device.
#[derive(Default)]
struct Commits(u64);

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
    let picked = Picked(signal(Vec::new()));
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
            (true, _) => (held, PAGE),
            (false, true) => (0, held.max(PAGE)),
            (false, false) => (0, PAGE),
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
    let scroller = component_ref::<nsh_base::DataTable>();
    let grid_shown = computed(move || layout.with(|l| !matches!(l.as_str(), "kanban" | "calendar" | "gallery")));
    crate::find::source(&id, 1, move || spots(&shown.get().0, spec, grid_shown.get()), move |hit| {
        let Some((row, key)) = cell_of(&hit.spot) else { return };
        let at = shown.with_untracked(|r| r.0.loaded.rows.iter().position(|r| r.id == row));
        if let (Some(at), Some(table)) = (at, scroller.api::<nsh_base::DataTableApi>()) {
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
                .items_center()
                .gap(px(10.0))
                .px(px(48.0))
                .pb(px(8.0))
                .child(
                    input()
                        .value(move || search.get())
                        .on_change(move |q: &str| search.set(q.to_owned()))
                        .placeholder("Search…")
                        .text_size(px(13.0))
                        .text_color(|| theme().foreground)
                        .flex_1(),
                )
                .child(text(total).text_size(px(12.0)).text_color(|| theme().muted_foreground))
                .child({
                    let (of, named) = (id.clone(), id.clone());
                    when(move || !picked.0.with(Vec::is_empty), move || {
                        rows::bar(named.as_str().into(), picked, kind == DataViewKind::Collection)
                    })
                    .otherwise(move || controls(of.clone(), kind, spec))
                }),
        )
        .child(dynamic(move || {
            let (id, load) = (id.clone(), load.clone());
            let layout = layout.get();
            Some(untracked(|| match layout.as_str() {
                "kanban" => board(spec, shown).into_element(),
                "calendar" => month(spec, shown).into_element(),
                "gallery" => gallery(spec, shown).into_element(),
                _ => grid(id, Look { spec, shown, chosen, picked, holds: kind == DataViewKind::Collection, scroller }, loading, move || load(true, true)).into_element(),
            }))
        }))
}

/// Asks for the rows again once what was written has settled.
pub(crate) fn follow_commits(load: impl Fn() + 'static) {
    let load = Rc::new(load);
    let commits = computed(|| read(|s| s.get::<Commits>().map_or(0, |c| c.0)));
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

/// What a table draws from.
#[derive(Clone, Copy)]
struct Look {
    spec: Memo<Option<Spec>>,
    shown: Signal<Shown>,
    chosen: Signal<Option<(String, bool)>>,
    picked: Picked,
    /// A collection: its rows can be taken out of it.
    holds: bool,
    scroller: ComponentRef<nsh_base::DataTable>,
}

fn grid(id: String, with: Look, loading: Signal<bool>, more: impl Fn() + 'static) -> impl IntoElement {
    let Look { spec, shown, chosen, picked, holds, scroller } = with;
    // The cell being changed: its row and its property.
    let editing = signal(None::<(String, String)>);
    let at = signal(None::<Point<Points>>);
    let menu = rows::at_point(id.as_str().into(), picked, holds, at);
    let columns = move || {
        let relations = shown.with(|r| r.0.clone());
        spec.with(|s| s.as_ref().map(|s| columns(s, &relations.relations)).unwrap_or_default())
    };
    let rows = move || shown.with(|r| texts(&r.0, spec));
    let sort = move || {
        let own = || spec.with(|s| s.as_ref()?.input.sorts.first().map(|s| (s.key.clone(), s.desc)));
        chosen.get().or_else(own).map(|(key, desc)| {
            let mut sort = DataTableSort::default();
            sort.key = key.into();
            sort.direction = if desc { DataTableSortDirection::Descending } else { DataTableSortDirection::Ascending };
            sort
        })
    };
    let layout = Rc::new(Layout { id, widths: RefCell::default(), order: RefCell::default(), turn: Cell::new(0) });
    let moved = layout.clone();
    let table = data_table()
        .component_ref(&scroller)
        .flex_1()
        .columns(columns)
        .data(rows)
        .sort(sort)
        .on_sort_change(move |s: &Option<DataTableSort>| {
            chosen.set(s.as_ref().map(|s| {
                (s.key.to_string(), s.direction == DataTableSortDirection::Descending)
            }));
        })
        .row_height(px(35.0))
        .font_size(px(13.0))
        .row_header(Some(false))
        .column_selectable(false)
        .loading(move || loading.get())
        .has_more(move || shown.with(|r| r.0.loaded.rows.len() < r.0.loaded.total))
        .on_load_more(more)
        .on_column_resize(move |event: &DataTableEvent| {
            if let DataTableEvent::ColumnResize(key, width) = event {
                layout.clone().resized(key, width.0);
            }
        })
        .on_column_move(move |event: &DataTableColumnMove| moved.clone().moved(event))
        .on_row_activate(move |row: &u32| {
            if let Some(id) = shown.with_untracked(|r| Some(r.0.loaded.rows.get(*row as usize)?.id.clone())) {
                open(id);
            }
        })
        .on_context_menu(move |e: &DataTableContextMenu| {
            let row = e.row.and_then(|row| shown.with_untracked(|r| r.0.loaded.rows.get(row as usize).map(|r| r.id.clone())));
            if let Some(id) = row {
                picked.aim(&id);
                at.set(Some(point(e.x, e.y)));
            }
        })
        .render_cell(move |at: &DataTableCell| {
            shown.with_untracked(|r| cell(&r.0, at, picked, editing))
        })
        .classes(look());
    view().flex_1().min_h(px(0.0)).child(table).child(menu)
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
    [pick, name].into_iter().chain(rest).collect()
}

/// The cells as text: what is copied, measured and read out.
fn texts(held: &Held, spec: Memo<Option<Spec>>) -> DataTableRows {
    let rows = &held.loaded.rows;
    let mut out = DataTableRows::new(rows.len()).texts("name", rows.iter().map(row_name));
    let cols = spec.with(|s| s.as_ref().map(|s| s.cols.clone()).unwrap_or_default());
    read(|s| {
        for col in cols {
            let text = |r| one_line(&cell_value(s, r, &col.key, &held.relations, &held.loaded.serving));
            out = std::mem::take(&mut out).texts(&col.key, rows.iter().map(text));
        }
    });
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

fn cell(held: &Held, at: &DataTableCell, picked: Picked, editing: Signal<Option<(String, String)>>) -> AnyElement {
    let boxed = view().flex_1().h_full().flex_row().items_center().gap(px(5.0)).px(px(10.0)).overflow_hidden();
    let Some(row) = held.loaded.rows.get(at.row as usize) else {
        return boxed.into_element();
    };
    let found = crate::find::wash(page_find::cell(&row.id, &at.key));
    let boxed = boxed.bg(found);
    let key = at.key.as_ref();
    if key == PICK {
        return rows::pick_box(row.id.clone(), row_name(row), picked);
    }
    if key == "name" {
        let id = row.id.clone();
        return button()
            .bg(found)
            .flex_1()
            .h_full()
            .flex_row()
            .items_center()
            .gap(px(7.0))
            .px(px(10.0))
            .overflow_hidden()
            .on_press(move || open(id.clone()))
            .child(mark(&peek(|s| row_icon(s, row))))
            .child(line(at.text.clone()).font_weight(FontWeight::MEDIUM))
            .into_element();
    }
    if let Some(offer) = crate::status::signed_out(row, key) {
        return boxed.child(offer).into_element();
    }
    let format = format_of(&held.relations, key);
    let rel = find_rel(&held.relations, key).filter(|_| format != "checkbox" && is_editable(&held.relations, key));
    let shown = value_of(held, row, at, boxed);
    let Some(rel) = rel.cloned() else { return shown };
    let (rel, id) = (Rc::new(rel), row.id.clone());
    let me = (id.clone(), key.to_owned());
    let mine = {
        let me = me.clone();
        computed(move || editing.with(|e| e.as_ref() == Some(&me)))
    };
    let edited = when(move || mine.get(), move || {
        let of = id.clone();
        crate::live::later(move |s| s.store.ensure_object(&of));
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
    let label = col_name(key, &held.relations);
    button()
        .flex_1()
        .h_full()
        .accessibility_label(format!("{label} of {}", row_name(row)))
        .on_press(move || editing.set(Some(me.clone())))
        .child(shown)
        .child(edited)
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
        "checkbox" => tick(row.id.clone(), key.to_owned(), value, is_editable(&held.relations, key)).into_element(),
        _ => {
            let serving = held.loaded.serving.get(&row.id).filter(|_| key == "serving");
            let bad = !at.text.is_empty() && key == "error" || serving.is_some_and(|s| s.warning);
            let quiet = matches!(key, "type" | "createdAt" | "updatedAt");
            let icon = match key {
                "type" => peek(|s| type_icon(&s.store, &row.type_key, &object_space_id(&s.store, &row.fields))),
                _ => serving.map(|s| s.icon.clone()).unwrap_or_default(),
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

fn hue(hue: options::Hue) -> Hue {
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
    button()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .h(px(20.0))
        .px(px(7.0))
        .rounded(px(6.0))
        .bg(|| token("accent"))
        .on_press(move || open(id.clone()))
        .child(mark(&icon))
        .child(text(name).text_size(px(12.0)).number_of_lines(1))
        .into_element()
}

/// A checkbox: a press anywhere in its cell flips it.
fn tick(id: String, key: String, value: Option<&Value>, editable: bool) -> impl IntoElement {
    let on = signal(value.and_then(|v| v.bool_value) == Some(true));
    let label = key.clone();
    button()
        .flex_1()
        .h_full()
        .justify_center()
        .px(px(10.0))
        .disabled(!editable)
        .accessibility_label(label)
        .on_press(move || {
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
