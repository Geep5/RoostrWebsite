//! What a board groups by, and a calendar and a timeline place records by, until someone chooses:
//! a property of what the view lists, never just any the space has.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use roostr_core::types::{Object, is_system_type};
use roostr_core::{Fields, QueryRow, RelationDef, State, api, field_str};
use roostr_rt::Task;
use serde_json::json;

use crate::config;
use crate::query::{DataViewKind, engine_body, table_body};
use crate::view::{Layout, View, views};

/// How many records are looked at.
const LOOKED_AT: usize = 200;

/// Which properties go with the records an object lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// Those the pages of the listed types have.
    declared: HashSet<String>,
    /// How many of the records have a value, by property.
    held: HashMap<String, usize>,
}

impl Known {
    fn of(types: &[&Fields], tasks: bool, rows: &[QueryRow]) -> Self {
        let columns = types.iter().flat_map(|t| views(t)).flat_map(|v| v.columns);
        let mut out = Self { declared: columns.map(|c| c.key).collect(), held: HashMap::new() };
        if tasks {
            out.declared.extend(["done", "dueDate"].map(str::to_owned));
        }
        for (key, _) in rows.iter().flat_map(|r| &r.fields).filter(|(_, value)| config::has_value(value)) {
            *out.held.entry(key.clone()).or_default() += 1;
        }
        out
    }

    /// The property `view` goes by once it is laid out as `layout`; none when nothing it lists has
    /// one. A select before tags, as in Anytype, those the view shows before the rest; a checkbox,
    /// which makes two columns at most, only without either.
    pub(crate) fn best(&self, view: &View, layout: Layout, relations: &[RelationDef]) -> Option<String> {
        let ranked = layout.groupings(relations).into_iter().filter(|r| r.format != "object").filter_map(|r| {
            let shown = view.shown().position(|c| c.key == r.key);
            let held = self.held.get(&r.key).copied().unwrap_or(0);
            let goes = shown.is_some() || held > 0 || self.declared.contains(&r.key) || view.columns.iter().any(|c| c.key == r.key);
            let rank = (r.format == "checkbox", shown.is_none(), r.format == "tag", held == 0, shown, Reverse(held));
            goes.then_some((rank, r))
        });
        ranked.min_by_key(|(rank, _)| *rank).map(|(_, r)| r.key.clone())
    }
}

/// Finds out what goes with the records `object` lists, whatever its views filter. Nothing is
/// asked for a `layout` that goes by no property.
pub fn known(object: &Arc<Object>, layout: Layout, relations: &[RelationDef], s: &mut State) -> Task<Known> {
    let keys: Vec<String> = layout.groupings(relations).into_iter().map(|r| r.key.clone()).collect();
    if keys.is_empty() {
        return Task::ready(Known::default());
    }
    let kind = match object.type_key.as_str() {
        "type" => DataViewKind::Type,
        "collection" => DataViewKind::Collection,
        _ => DataViewKind::Query,
    };
    let mut fields = object.fields.clone();
    fields.remove("viewFilters");
    let all = Object { id: object.id.clone(), type_key: object.type_key.clone(), fields, ..Object::default() };
    let rows = table_body(s, &all, kind, "", relations).map(|body| api::query(engine_body(&body, json!({ "fields": keys, "limit": LOOKED_AT })), s));
    let named = match kind {
        DataViewKind::Type => vec![field_str(&object.fields, "key").to_owned()],
        DataViewKind::Query => config::sources(&object.fields),
        DataViewKind::Collection => Vec::new(),
    };
    let space = field_str(&object.fields, "channel").to_owned();
    let own = (kind == DataViewKind::Type).then(|| object.clone());
    s.rt.spawn(async move |cx| {
        let rows = match rows {
            Some(rows) => rows.await.map(|got| got.records).unwrap_or_else(|why| {
                log::error!("what goes with the listed records: {why:#}");
                Vec::new()
            }),
            None => Vec::new(),
        };
        // Any kind of object: those that are there.
        let mut types = named;
        if types.is_empty() {
            types = rows.iter().map(|r| r.type_key.clone()).filter(|key| !is_system_type(key)).collect();
            types.sort();
            types.dedup();
        }
        let (tasks, asked) = cx.read(|s| {
            let tasks = types.iter().any(|key| s.store.layout_of(key) == "task");
            let found = s.store.types.iter().filter(|t| types.contains(&t.key) && (t.space.is_empty() || space.is_empty() || t.space == space));
            let asked: Vec<_> = found.filter(|_| own.is_none()).map(|t| s.store.fetch_object(&t.id)).collect();
            (tasks, asked)
        });
        let mut pages: Vec<Arc<Object>> = own.into_iter().collect();
        for page in asked {
            pages.extend(page.await.ok().map(Arc::new));
        }
        Known::of(&pages.iter().map(|p| &p.fields).collect::<Vec<_>>(), tasks, &rows)
    })
}

#[cfg(test)]
mod tests {
    use roostr_core::Value;

    use super::*;
    use crate::config::Col;
    use crate::view::{Change, view};

    fn rel(key: &str, format: &str) -> RelationDef {
        RelationDef { key: key.into(), format: format.into(), ..Default::default() }
    }

    /// The space has a select no record has to do with before the one they have.
    fn relations() -> Vec<RelationDef> {
        vec![
            rel("voice", "status"),
            rel("status", "status"),
            rel("tag", "tag"),
            rel("done", "checkbox"),
            rel("agent", "object"),
            rel("expires", "date"),
            rel("dueDate", "date"),
        ]
    }

    fn row(fields: &[(&str, Value)]) -> QueryRow {
        QueryRow { fields: fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect(), ..Default::default() }
    }

    fn table(columns: &[&str]) -> View {
        View { columns: columns.iter().map(|k| Col::new(*k)).collect(), ..view(&Fields::new(), "") }
    }

    #[test]
    fn a_board_groups_by_what_its_records_have() {
        let (text, tags) = (|t: &str| Value::string(t), |t: &str| Value::values(vec![Value::string(t)]));
        let best = |known: &Known, columns: &[&str]| known.best(&table(columns), Layout::Kanban, &relations());
        let tasks = Known::of(&[], true, &[row(&[("status", text("doing")), ("voice", text(""))]), row(&[("status", text("done"))])]);
        assert_eq!(best(&tasks, &[]).as_deref(), Some("status"), "never the space's first select");
        // What the view shows goes first, whatever its records have.
        assert_eq!(best(&tasks, &["voice"]).as_deref(), Some("voice"));
        assert_eq!(best(&tasks, &["tag"]).as_deref(), Some("tag"));
        // But a checkbox comes after any select or tags.
        assert_eq!(best(&tasks, &["done"]).as_deref(), Some("status"));
        let tagged = Known::of(&[], true, &[row(&[("tag", tags("home")), ("done", Value::bool(true))])]);
        assert_eq!(best(&tagged, &[]).as_deref(), Some("tag"));
        // A task without anything set is done or not; a note has nothing to group by.
        assert_eq!(best(&Known::of(&[], true, &[]), &[]).as_deref(), Some("done"));
        assert_eq!(best(&Known::of(&[], false, &[row(&[("agent", text("a"))])]), &["agent"]), None);
        // The type's own page has Status.
        let mut page = Fields::new();
        page.insert("viewRelations".into(), Value::values(vec![Value::string("status")]));
        assert_eq!(best(&Known::of(&[&page], false, &[]), &[]).as_deref(), Some("status"));
    }

    #[test]
    fn dates_are_those_of_the_records_or_when_they_were_made() {
        let dated = Known::of(&[], false, &[row(&[("dueDate", Value::int(5)), ("expires", Value::int(0))])]);
        let changes = |known: &Known, layout| table(&[]).as_layout(layout, &relations(), known);
        let due = || "dueDate".to_owned();
        assert_eq!(changes(&dated, Layout::Calendar), [Change::Layout(Layout::Calendar), Change::Date(due())]);
        assert_eq!(changes(&dated, Layout::Timeline), [Change::Layout(Layout::Timeline), Change::Date(due()), Change::End(due())]);
        let none = Known::default();
        assert_eq!(changes(&none, Layout::Calendar), [Change::Layout(Layout::Calendar)]);
        assert_eq!(changes(&none, Layout::Timeline), [Change::Layout(Layout::Timeline)]);
        // A task has a due date before any is set.
        assert_eq!(changes(&Known::of(&[], true, &[]), Layout::Calendar)[1], Change::Date(due()));
        // A date someone chose stays.
        let chosen = View { date: "expires".into(), ..table(&[]) };
        assert_eq!(chosen.as_layout(Layout::Calendar, &relations(), &dated), [Change::Layout(Layout::Calendar)]);
    }
}
