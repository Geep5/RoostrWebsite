//! The views of a query, a collection or a type: what each is set to, and the writes that add,
//! change, reorder and delete them. How they are stored: [`roostr_core::views`].
//!
//! What changes views is a function of the object's fields to [`Writes`]; [`edit`] runs one on
//! the object as it is stored and saves what it says as a single change.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use futures::channel::oneshot;
use roostr_core::types::Object;
use roostr_core::views::{SETTINGS, VIEWS};
use roostr_core::{Fields, RelationDef, State, Value, api, field_str};
use roostr_rt::Task;

use crate::board::{self, CardOrder, Group};
use crate::config::{self, Col, FilterRule, SortRule, stored};
use crate::known::Known;

stored! {
    /// How a view shows its records.
    Layout {
        Table = "table",
        List = "list",
        Gallery = "gallery",
        Kanban = "kanban",
        Calendar = "calendar",
        Timeline = "timeline",
        Graph = "graph",
    }
}

stored! {
    CardSize { Small = "small", Medium = "medium", Large = "large" }
}

stored! {
    ListSize { Compact = "compact", Regular = "regular" }
}

impl Layout {
    /// Its name, and that of a view nobody named.
    pub fn name(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::List => "List",
            Self::Gallery => "Gallery",
            Self::Kanban => "Kanban",
            Self::Calendar => "Calendar",
            Self::Timeline => "Timeline",
            Self::Graph => "Graph",
        }
    }

    /// The properties it can group by (a board) or place records by (a calendar, a timeline),
    /// the likeliest first.
    pub fn groupings(self, relations: &[RelationDef]) -> Vec<&RelationDef> {
        let formats: &[&str] = match self {
            Self::Kanban => &["status", "tag", "checkbox", "object"],
            Self::Calendar | Self::Timeline => &["date"],
            _ => &[],
        };
        let rank = |r: &RelationDef| formats.iter().position(|f| *f == r.format);
        let mut out: Vec<_> = relations.iter().filter(|r| !r.hidden && rank(r).is_some()).collect();
        out.sort_by_key(|r| rank(r));
        out
    }

    /// The numbers of records a page of it can have.
    pub fn page_limits(self) -> &'static [usize] {
        match self {
            Self::Gallery => &[60, 84, 120],
            _ => &[10, 20, 50, 70, 100],
        }
    }
}

/// Where a card's picture comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Cover {
    /// The record's own cover.
    #[default]
    Object,
    None,
    /// The files a property links.
    Property(String),
}

impl Cover {
    fn of(stored: &str) -> Self {
        match stored {
            "" => Self::Object,
            "none" => Self::None,
            key => Self::Property(key.to_owned()),
        }
    }

    fn id(&self) -> &str {
        match self {
            Self::Object => "",
            Self::None => "none",
            Self::Property(key) => key,
        }
    }
}

/// One view, as Anytype's `View`.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// Stays the same for as long as the view lives.
    pub id: String,
    /// The name given to it, else its layout's.
    pub name: String,
    pub layout: Layout,
    pub cover: Cover,
    pub cover_fit: bool,
    pub card_size: CardSize,
    pub list_size: ListSize,
    pub hide_icon: bool,
    pub wrap: bool,
    pub group_colors: bool,
    /// What was set of a board's columns, in their order; those it doesn't name come after.
    pub groups: Vec<Group>,
    /// The board's columns whose cards were put in an order by hand.
    pub card_order: Vec<CardOrder>,
    /// The property a board has a column per value of; "" for none.
    pub group: String,
    /// The date a calendar and a timeline place records by.
    pub date: String,
    /// The date a timeline's bars end on; "" for none.
    pub end: String,
    /// Records per page; 0 for the layout's own number.
    pub page_limit: usize,
    pub sorts: Vec<SortRule>,
    pub filters: Vec<FilterRule>,
    /// The properties it has, in order, the hidden ones too.
    pub columns: Vec<Col>,
    /// The Name column ([`config::name_column`]).
    pub name_column: Col,
    /// The type a record made in it gets (its key; for a collection), "" for the space's own.
    pub default_type: String,
    /// The template it starts from (its id), "" for the type's own.
    pub default_template: String,
}

impl View {
    fn of(id: &str, name: &str, settings: &Fields) -> Self {
        let text = |key: &str| field_str(settings, key);
        let flag = |key: &str| settings.get(key).and_then(|v| v.bool_value) == Some(true);
        let layout = Layout::of(text("viewType"));
        let columns = match layout {
            Layout::Table => config::all_columns(settings),
            _ => config::card_columns(settings),
        };
        Self {
            id: id.to_owned(),
            name: if name.is_empty() { layout.name().to_owned() } else { name.to_owned() },
            layout,
            cover: Cover::of(text("viewCover")),
            cover_fit: flag("viewCoverFit"),
            card_size: CardSize::of(text("viewCardSize")),
            list_size: ListSize::of(text("viewListSize")),
            hide_icon: flag("viewHideIcon"),
            wrap: flag("viewWrap"),
            group_colors: flag("viewGroupColors"),
            groups: board::groups(settings),
            card_order: board::card_order(settings),
            group: config::group_key(settings).to_owned(),
            date: config::date_key(settings).to_owned(),
            end: text("viewEndKey").to_owned(),
            page_limit: settings.get("viewPageLimit").and_then(Value::as_int).and_then(|n| n.try_into().ok()).unwrap_or(0),
            sorts: config::view_sorts(settings),
            filters: config::parse_filters(settings),
            columns,
            name_column: config::name_column(settings),
            default_type: text("viewDefaultType").to_owned(),
            default_template: text("viewDefaultTemplate").to_owned(),
        }
    }

    /// The columns it shows.
    pub fn shown(&self) -> impl Iterator<Item = &Col> {
        self.columns.iter().filter(|c| c.visible)
    }

    /// What it takes to show it as `layout`: a board also needs something to group by, a calendar
    /// a date and a timeline two. One nobody chose is what goes with the listed records (`known`).
    pub fn as_layout(&self, layout: Layout, relations: &[RelationDef], known: &Known) -> Vec<Change> {
        let best = || known.best(self, layout, relations);
        // What a view without a date has: nobody chose it.
        let undated = self.date == "createdDate";
        let mut out = vec![Change::Layout(layout)];
        match layout {
            Layout::Kanban if self.group.is_empty() => out.extend(best().map(Change::Group)),
            Layout::Calendar if undated => out.extend(best().map(Change::Date)),
            Layout::Timeline if self.end.is_empty() => {
                if let Some(key) = best() {
                    if undated {
                        out.push(Change::Date(key.clone()));
                    }
                    out.push(Change::End(key));
                }
            }
            _ => {}
        }
        out
    }
}

/// One setting of a view, changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// "" names it after its layout.
    Name(String),
    Layout(Layout),
    Cover(Cover),
    CoverFit(bool),
    CardSize(CardSize),
    ListSize(ListSize),
    HideIcon(bool),
    Wrap(bool),
    GroupColors(bool),
    Groups(Vec<Group>),
    CardOrder(Vec<CardOrder>),
    Group(String),
    Date(String),
    End(String),
    PageLimit(usize),
    Sorts(Vec<SortRule>),
    Filters(Vec<FilterRule>),
    /// All its columns in order, and the Name column.
    Columns(Vec<Col>, Col),
    DefaultType(String),
    DefaultTemplate(String),
}

impl Change {
    /// The setting and its value; none for the name, which isn't one.
    fn setting(&self) -> Option<(&'static str, Value)> {
        Some(match self {
            Self::Name(_) => return None,
            Self::Layout(v) => ("viewType", Value::string(v.id())),
            Self::Cover(v) => ("viewCover", Value::string(v.id())),
            Self::CoverFit(v) => ("viewCoverFit", Value::bool(*v)),
            Self::CardSize(v) => ("viewCardSize", Value::string(v.id())),
            Self::ListSize(v) => ("viewListSize", Value::string(v.id())),
            Self::HideIcon(v) => ("viewHideIcon", Value::bool(*v)),
            Self::Wrap(v) => ("viewWrap", Value::bool(*v)),
            Self::GroupColors(v) => ("viewGroupColors", Value::bool(*v)),
            Self::Groups(v) => ("viewGroups", board::groups_value(v)),
            Self::CardOrder(v) => ("viewCardOrder", board::card_order_value(v)),
            Self::Group(v) => ("viewGroupKey", Value::string(v)),
            Self::Date(v) => ("viewDateKey", Value::string(v)),
            Self::End(v) => ("viewEndKey", Value::string(v)),
            Self::PageLimit(v) => ("viewPageLimit", Value::int(*v as i64)),
            Self::Sorts(v) => ("viewSorts", config::sorts_value(v)),
            Self::Filters(v) => ("viewFilters", config::filters_value(v)),
            Self::Columns(v, name) => ("viewRelations", config::columns_value(v, name)),
            Self::DefaultType(v) => ("viewDefaultType", Value::string(v)),
            Self::DefaultTemplate(v) => ("viewDefaultTemplate", Value::string(v)),
        })
    }
}

/// Fields of the object and what they become, for [`save`] to write together.
pub type Writes = Fields;

/// A view as it is stored, with whatever a newer Roostr put there.
#[derive(Clone)]
struct Entry {
    id: String,
    name: String,
    settings: Fields,
}

impl Entry {
    fn set(&mut self, change: &Change) {
        match (change, change.setting()) {
            (Change::Name(name), _) => self.name = name.trim().to_owned(),
            (_, Some((key, value))) => drop(self.settings.insert(key.to_owned(), value)),
            _ => {}
        }
    }
}

/// The id of the view an object without a list of them has.
pub const MAIN: &str = "main";

fn entries(fields: &Fields) -> Vec<Entry> {
    let listed = fields.get(VIEWS).map(Value::items).unwrap_or_default();
    let entry = |(at, e): (usize, &Fields)| {
        let mut settings = e.clone();
        settings.remove("name");
        let id = settings.remove("id").and_then(|v| v.string_value).filter(|id| !id.is_empty());
        Entry {
            id: id.unwrap_or_else(|| if at == 0 { MAIN.to_owned() } else { format!("view-{at}") }),
            name: field_str(e, "name").to_owned(),
            settings,
        }
    };
    let mut out: Vec<Entry> = listed.iter().filter_map(Value::entries).enumerate().map(entry).collect();
    if out.is_empty() {
        out.push(Entry { id: MAIN.to_owned(), name: String::new(), settings: Fields::new() });
    }
    // The first view's settings are the object's own fields.
    let first = &mut out[0].settings;
    for key in SETTINGS {
        match fields.get(*key) {
            Some(value) => drop(first.insert((*key).to_owned(), value.clone())),
            None => drop(first.remove(*key)),
        }
    }
    out
}

/// What makes `fields` hold `list`: the views, and the first one's settings where they differ.
fn writes(fields: &Fields, list: Vec<Entry>) -> Writes {
    let mut out = Writes::new();
    let mut items = Vec::with_capacity(list.len());
    for (at, Entry { id, name, mut settings }) in list.into_iter().enumerate() {
        if at == 0 {
            for key in SETTINGS {
                let (now, next) = (fields.get(*key), settings.remove(*key));
                // The change sets fields and takes none away: one the view doesn't have is empty.
                let Some(next) = next.or_else(|| now.map(empty)) else { continue };
                if now != Some(&next) {
                    out.insert((*key).to_owned(), next);
                }
            }
        }
        settings.insert("id".into(), Value::string(id));
        settings.insert("name".into(), Value::string(name));
        items.push(Value::map(settings));
    }
    let views = Value::values(items);
    if fields.get(VIEWS) != Some(&views) {
        out.insert(VIEWS.into(), views);
    }
    out
}

/// What reads as if `value` had never been set.
fn empty(value: &Value) -> Value {
    if value.values_value.is_some() {
        Value::values(Vec::new())
    } else if value.bool_value.is_some() {
        Value::bool(false)
    } else if value.as_number().is_some() {
        Value::int(0)
    } else {
        Value::string("")
    }
}

/// Every view of the object with `fields`, in order; there is always one. The first is the one
/// the sidebar, agents and older apps see.
pub fn views(fields: &Fields) -> Vec<View> {
    entries(fields).iter().map(|e| View::of(&e.id, &e.name, &e.settings)).collect()
}

/// The view `id` (the one open on this device), else the first.
pub fn view(fields: &Fields, id: &str) -> View {
    let mut all = views(fields);
    let at = all.iter().position(|v| v.id == id).unwrap_or(0);
    all.swap_remove(at)
}

/// The object as its view `id` has it, for everything that reads a view from an object's
/// fields: the records asked for, a record made in it. No blocks come with it. Changes go to
/// the object itself, by [`edit`].
pub fn shown(object: &Arc<Object>, id: &str) -> Arc<Object> {
    let all = entries(&object.fields);
    let Some(at) = all.iter().position(|e| e.id == id).filter(|at| *at > 0) else {
        return object.clone();
    };
    let mut fields = object.fields.clone();
    fields.remove(VIEWS);
    for key in SETTINGS {
        match all[at].settings.get(*key) {
            Some(value) => drop(fields.insert((*key).to_owned(), value.clone())),
            None => drop(fields.remove(*key)),
        }
    }
    Arc::new(Object {
        id: object.id.clone(),
        type_key: object.type_key.clone(),
        fields,
        deleted: object.deleted,
        created_at: object.created_at,
        updated_at: object.updated_at,
        ..Object::default()
    })
}

/// Changes settings of the view `id`. Nothing when there is no such view.
pub fn change(fields: &Fields, id: &str, changes: &[Change]) -> Writes {
    let mut all = entries(fields);
    let Some(at) = all.iter().position(|e| e.id == id) else { return Writes::new() };
    changes.iter().for_each(|c| all[at].set(c));
    // The first view's settings are fields of their own: they need no list.
    if at == 0 && !changes.iter().any(|c| matches!(c, Change::Name(_))) {
        let settings = changes.iter().filter_map(Change::setting).map(|(key, value)| (key.to_owned(), value));
        return settings.filter(|(key, value)| fields.get(key) != Some(value)).collect();
    }
    writes(fields, all)
}

/// A new view after the others: like the view `like` but for its filters and sorts, as Anytype
/// makes one. Its id, and the writes. `name` "" names it after its layout.
pub fn add(fields: &Fields, like: &str, name: &str, layout: Layout, relations: &[RelationDef], known: &Known) -> (String, Writes) {
    let mut all = entries(fields);
    let like = view(fields, like);
    let from = all.iter().find(|e| e.id == like.id).map(|e| e.settings.clone()).unwrap_or_default();
    let id = uuid::Uuid::new_v4().to_string();
    let mut new = Entry { id: id.clone(), name: name.trim().to_owned(), settings: from };
    new.settings.retain(|key, _| SETTINGS.contains(&key.as_str()) && key != "viewFilters" && key != "viewSorts");
    like.as_layout(layout, relations, known).iter().for_each(|c| new.set(c));
    all.push(new);
    (id, writes(fields, all))
}

/// A copy of the view `id` after the others: its id, and the writes.
pub fn duplicate(fields: &Fields, id: &str) -> Option<(String, Writes)> {
    let mut all = entries(fields);
    let mut copy = all.iter().find(|e| e.id == id)?.clone();
    copy.id = uuid::Uuid::new_v4().to_string();
    let id = copy.id.clone();
    all.push(copy);
    Some((id, writes(fields, all)))
}

/// Deletes the view `id`; the next one takes a deleted first one's place. Nothing for the last
/// one left.
pub fn remove(fields: &Fields, id: &str) -> Writes {
    let mut all = entries(fields);
    match all.iter().position(|e| e.id == id) {
        Some(at) if all.len() > 1 => drop(all.remove(at)),
        _ => return Writes::new(),
    }
    writes(fields, all)
}

/// Puts the view `id` at `to`, counted without it.
pub fn move_to(fields: &Fields, id: &str, to: usize) -> Writes {
    let mut all = entries(fields);
    let Some(at) = all.iter().position(|e| e.id == id) else { return Writes::new() };
    let to = to.min(all.len() - 1);
    if at == to {
        return Writes::new();
    }
    let moved = all.remove(at);
    all.insert(to, moved);
    writes(fields, all)
}

/// Writes `writes` to the object as one change: nobody reads half of it.
pub fn save(object_id: &str, writes: &Writes, s: &mut State) -> Task<Result<()>> {
    let task = match writes.iter().next() {
        None => return Task::ready(Ok(())),
        Some((key, value)) if writes.len() == 1 => api::note::set_field(object_id, key, value.clone(), s),
        Some(_) => api::note::set_fields(object_id, writes, s),
    };
    s.rt.spawn(async move |_| task.await.map(|_| ()))
}

type Edit = (Box<dyn FnOnce(&Fields) -> Writes>, oneshot::Sender<Result<()>>);

/// Edits waiting for the one before them, by object.
#[derive(Default)]
struct Edits(HashMap<String, VecDeque<Edit>>);

/// Saves what `f` says of the object's fields as they are stored, after the edits of that object
/// before it. Every view but the first is in one field: two quick changes made from the fields
/// on screen would undo each other. The change is made even when the task is dropped.
pub fn edit(object_id: &str, f: impl FnOnce(&Fields) -> Writes + 'static, s: &mut State) -> Task<Result<()>> {
    let (done, answer) = oneshot::channel();
    let edits = &mut s.slot::<Edits>().0;
    let running = edits.contains_key(object_id);
    edits.entry(object_id.to_owned()).or_default().push_back((Box::new(f), done));
    if !running {
        let id = object_id.to_owned();
        s.rt.spawn(async move |cx| {
            while let Some((f, done)) = cx.update(|s| next_edit(&id, s)) {
                let object = cx.read(|s| s.store.fetch_object(&id));
                let saved = match object.await {
                    Ok(object) => cx.update(|s| save(&id, &f(&object.fields), s)).await,
                    Err(why) => Err(why),
                };
                // Whoever asked may be gone.
                let _ = done.send(saved);
            }
        })
        .detach();
    }
    s.rt.spawn(async move |_| answer.await.unwrap_or_else(|_| Err(anyhow!("the change was not made"))))
}

fn next_edit(id: &str, s: &mut State) -> Option<Edit> {
    let edits = &mut s.slot::<Edits>().0;
    let next = edits.get_mut(id)?.pop_front();
    if next.is_none() {
        edits.remove(id);
    }
    next
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::config::{Align, Formula, Operator};

    /// A query as every Roostr before views had it.
    fn old() -> Fields {
        serde_json::from_value(json!({
            "name": { "stringValue": "Tasks" },
            "viewType": { "stringValue": "kanban" },
            "viewGroupKey": { "stringValue": "stage" },
            "viewFilters": { "valuesValue": { "items": [{ "mapValue": { "entries": {
                "key": { "stringValue": "due" }, "condition": { "stringValue": "less" },
                "quickOption": { "stringValue": "numberOfDaysAgo" },
                "value": { "valuesValue": { "items": [{ "stringValue": "7" }] } }
            } } }] } },
            "viewSorts": { "valuesValue": { "items": [{ "mapValue": { "entries": {
                "key": { "stringValue": "due" }, "type": { "stringValue": "desc" }, "empty": { "stringValue": "end" }
            } } }] } },
            "viewRelations": { "valuesValue": { "items": [{ "mapValue": { "entries": {
                "key": { "stringValue": "due" }, "width": { "intValue": 130 }
            } } }] } }
        }))
        .unwrap()
    }

    fn write(mut fields: Fields, writes: Writes) -> Fields {
        fields.extend(writes);
        fields
    }

    /// The view as what knows no `views` reads it.
    fn read_by_older(fields: &Fields) -> View {
        let mut fields = fields.clone();
        fields.remove(VIEWS);
        View { id: String::new(), name: String::new(), ..views(&fields).remove(0) }
    }

    fn unnamed(view: &View) -> View {
        View { id: String::new(), name: String::new(), ..view.clone() }
    }

    fn relations() -> Vec<RelationDef> {
        let rel = |key: &str, format: &str| RelationDef { key: key.into(), format: format.into(), ..Default::default() };
        vec![rel("done", "checkbox"), rel("due", "date"), rel("stage", "status")]
    }

    fn ids(fields: &Fields) -> Vec<String> {
        views(fields).into_iter().map(|v| v.id).collect()
    }

    #[test]
    fn an_object_without_views_has_the_one_it_always_had() {
        let fields = old();
        let [view] = <[View; 1]>::try_from(views(&fields)).unwrap();
        assert_eq!((view.id.as_str(), view.name.as_str(), view.layout), (MAIN, "Kanban", Layout::Kanban));
        assert_eq!((view.group.as_str(), view.date.as_str()), ("stage", "createdDate"));
        assert_eq!(view.filters, config::parse_filters(&fields));
        assert_eq!(view.sorts, config::view_sorts(&fields));
        assert_eq!(view.columns, [Col { width: 130., ..Col::new("due") }]);
        assert_eq!((view.cover, view.hide_icon, view.page_limit), (Cover::Object, false, 0));

        let fresh = view_of_nothing();
        assert_eq!((fresh.layout, fresh.name.as_str()), (Layout::Table, "Table"));
        assert_eq!(fresh.columns, config::stored_columns(&Fields::new()));
    }

    fn view_of_nothing() -> View {
        views(&Fields::new()).remove(0)
    }

    /// A gallery without properties chosen shows none, not a table's usual columns.
    #[test]
    fn cards_show_only_what_was_chosen() {
        let gallery = Fields::from([("viewType".to_owned(), Value::string("gallery"))]);
        assert!(views(&gallery)[0].columns.is_empty());
    }

    #[test]
    fn the_first_view_s_settings_stay_the_object_s_own_fields() {
        let writes = change(&old(), MAIN, &[Change::Layout(Layout::List), Change::Wrap(true)]);
        let expected = [("viewType", Value::string("list")), ("viewWrap", Value::bool(true))];
        assert_eq!(writes, expected.map(|(k, v)| (k.to_owned(), v)).into());
        assert!(change(&old(), MAIN, &[Change::Layout(Layout::Kanban)]).is_empty(), "nothing to write");
        assert!(change(&old(), "gone", &[Change::Wrap(true)]).is_empty());

        let named = write(old(), change(&old(), MAIN, &[Change::Name(" Board ".into())]));
        assert_eq!(views(&named)[0].name, "Board");
        assert_eq!(read_by_older(&named), read_by_older(&old()));
    }

    #[test]
    fn every_setting_of_every_view_reads_back() {
        let changes = |n: &str| {
            let filters = vec![FilterRule::group(Operator::Or, vec![FilterRule::fresh_group()])];
            let hidden = Col { visible: false, formula: Formula::Sum, align: Align::Center, ..Col::new(n) };
            vec![
                Change::Name(n.into()),
                Change::Layout(Layout::Timeline),
                Change::Cover(Cover::Property(n.into())),
                Change::CoverFit(true),
                Change::CardSize(CardSize::Large),
                Change::ListSize(ListSize::Regular),
                Change::HideIcon(true),
                Change::Wrap(true),
                Change::GroupColors(true),
                Change::Groups(vec![Group { id: n.into(), hidden: true, color: "red".into() }, Group::default()]),
                Change::CardOrder(vec![CardOrder { group: String::new(), ids: vec![n.into(), "x".into()] }]),
                Change::Group(n.into()),
                Change::Date(n.into()),
                Change::End(n.into()),
                Change::PageLimit(50),
                Change::Sorts(vec![SortRule { key: n.into(), desc: true, empty_start: true }]),
                Change::Filters(filters),
                Change::Columns(vec![Col::new("due"), hidden], Col { width: 200., ..Col::new("name") }),
                Change::DefaultType(n.into()),
                Change::DefaultTemplate(n.into()),
            ]
        };
        let (second, writes) = add(&old(), MAIN, "", Layout::Table, &relations(), &Known::default());
        let mut fields = write(old(), writes);
        for (id, n) in [(MAIN, "one"), (second.as_str(), "two")] {
            fields = write(fields.clone(), change(&fields, id, &changes(n)));
        }
        for (view, n) in views(&fields).into_iter().zip(["one", "two"]) {
            let expected = View {
                id: if n == "one" { MAIN.into() } else { second.clone() },
                name: n.into(),
                layout: Layout::Timeline,
                cover: Cover::Property(n.into()),
                cover_fit: true,
                card_size: CardSize::Large,
                list_size: ListSize::Regular,
                hide_icon: true,
                wrap: true,
                group_colors: true,
                groups: vec![Group { id: n.into(), hidden: true, color: "red".into() }, Group::default()],
                card_order: vec![CardOrder { group: String::new(), ids: vec![n.into(), "x".into()] }],
                group: n.into(),
                date: n.into(),
                end: n.into(),
                page_limit: 50,
                sorts: vec![SortRule { key: n.into(), desc: true, empty_start: true }],
                filters: vec![FilterRule::group(Operator::Or, vec![FilterRule::fresh_group()])],
                columns: vec![
                    Col::new("due"),
                    Col { visible: false, formula: Formula::Sum, align: Align::Center, ..Col::new(n) },
                ],
                name_column: Col { width: 200., ..Col::new("name") },
                default_type: n.into(),
                default_template: n.into(),
            };
            assert_eq!(view, expected);
        }
        // Each setting is hidden from the Properties pane, and moves with its view.
        let stored = fields.keys().filter(|k| k.starts_with("view") && *k != VIEWS);
        assert_eq!(stored.count(), SETTINGS.len());
        assert!(SETTINGS.iter().all(|k| roostr_core::relations::is_reserved_key(k)));
    }

    /// A new view starts as the open one without its filters and sorts, and leaves it alone.
    #[test]
    fn a_new_view_is_like_the_open_one() {
        let (id, writes) = add(&old(), MAIN, "", Layout::Table, &relations(), &Known::default());
        assert_eq!(writes.keys().collect::<Vec<_>>(), [VIEWS], "the first view isn't written");
        let fields = write(old(), writes);
        let new = view(&fields, &id);
        assert_eq!((new.name.as_str(), new.layout), ("Table", Layout::Table));
        assert_eq!(new.columns, views(&old())[0].columns);
        assert!(new.filters.is_empty() && new.sorts.is_empty());
        // A board needs something to group by: a select before a checkbox.
        let mut shows = Fields::new();
        let columns = ["done", "stage", "due"].map(Col::new).to_vec();
        shows.insert("viewRelations".into(), config::columns_value(&columns, &Col::new("name")));
        let (id, writes) = add(&shows, MAIN, "", Layout::Kanban, &relations(), &Known::default());
        assert_eq!(view(&write(shows.clone(), writes), &id).group, "stage");
        let (id, writes) = add(&shows, MAIN, "Plan", Layout::Timeline, &relations(), &Known::default());
        let plan = view(&write(shows, writes), &id);
        assert_eq!((plan.name.as_str(), plan.date.as_str(), plan.end.as_str()), ("Plan", "due", "due"));
    }

    /// The object's own fields are the first view's, whichever that is; ids stay with their views.
    #[test]
    fn moving_or_deleting_the_first_view_puts_the_next_in_its_place() {
        let (second, writes) = add(&old(), MAIN, "Mine", Layout::Gallery, &relations(), &Known::default());
        let fields = write(old(), writes);
        let (third, writes) = duplicate(&fields, MAIN).unwrap();
        let fields = write(fields, writes);
        let before = views(&fields);
        assert_eq!(unnamed(&before[2]), unnamed(&before[0]), "a copy is the same but for its id");

        let moved = write(fields.clone(), move_to(&fields, MAIN, 1));
        assert_eq!(ids(&moved), [second.as_str(), MAIN, third.as_str()]);
        let after = views(&moved);
        assert_eq!((&after[0], &after[1], &after[2]), (&before[1], &before[0], &before[2]));
        assert_eq!(read_by_older(&moved), unnamed(&before[1]));
        // The filters of the one before don't stay behind, nor how its columns stood.
        assert!(after[0].groups.is_empty() && after[0].card_order.is_empty());
        assert!(config::parse_filters(&moved).is_empty() && config::view_sorts(&moved).is_empty());

        let back = write(moved.clone(), move_to(&moved, MAIN, 0));
        assert_eq!(views(&back), before);
        assert_eq!(read_by_older(&back), read_by_older(&old()));

        let deleted = write(fields.clone(), remove(&fields, MAIN));
        assert_eq!(views(&deleted), before[1..]);
        assert_eq!(read_by_older(&deleted), unnamed(&before[1]));
        let last = write(deleted.clone(), remove(&deleted, &second));
        assert_eq!(ids(&last), [third.as_str()]);
        assert!(remove(&last, &third).is_empty(), "one view always stays");
        assert!(move_to(&fields, MAIN, 0).is_empty() && duplicate(&fields, "gone").is_none());
    }

    #[test]
    fn a_view_is_shown_with_its_own_settings_only() {
        let (second, writes) = add(&old(), MAIN, "", Layout::Calendar, &relations(), &Known::default());
        let mut fields = write(old(), writes);
        fields.insert("viewCover".into(), Value::string("none"));
        let object = Arc::new(Object { id: "q".into(), fields, ..Object::default() });
        assert!(Arc::ptr_eq(&shown(&object, MAIN), &object) && Arc::ptr_eq(&shown(&object, "gone"), &object));
        let calendar = shown(&object, &second);
        assert_eq!(config::view_type(&calendar.fields), "calendar");
        assert_eq!(calendar.field_str("name"), "Tasks");
        assert!(config::parse_filters(&calendar.fields).is_empty());
        assert_eq!(calendar.field_str("viewCover"), "", "the first view's stays with it");
    }

    /// What a newer Roostr stores in a view stays there, and a view it lays out as something
    /// unknown is still a view.
    #[test]
    fn what_is_not_known_is_kept() {
        let views_field: Value = serde_json::from_value(json!({ "valuesValue": { "items": [
            { "mapValue": { "entries": { "id": { "stringValue": "main" }, "name": { "stringValue": "" } } } },
            { "mapValue": { "entries": {
                "id": { "stringValue": "b" }, "viewType": { "stringValue": "globe" }, "viewSpin": { "boolValue": true }
            } } }
        ] } })).unwrap();
        let fields = write(old(), Fields::from([(VIEWS.to_owned(), views_field)]));
        assert_eq!(view(&fields, "b").layout, Layout::Table);
        let moved = write(fields.clone(), move_to(&fields, "b", 0));
        assert_eq!(moved["viewType"], Value::string("globe"));
        let back = write(moved.clone(), move_to(&moved, "b", 1));
        let kept = back[VIEWS].items()[1].entries().unwrap();
        assert_eq!((&kept["viewSpin"], &kept["viewType"]), (&Value::bool(true), &Value::string("globe")));
        // A property of the same name is no list of views.
        let counted = Fields::from([(VIEWS.to_owned(), Value::int(1200))]);
        assert_eq!(views(&counted).len(), 1);
    }
}
