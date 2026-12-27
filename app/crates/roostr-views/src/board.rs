//! Records as cards: a board's columns, a calendar's days.

use std::collections::{HashMap, HashSet};

use roostr_core::types::field_str;
use roostr_core::{Fields, QueryRow, RelationDef, Value};

use crate::query::link_ids;

/// What a view says of one of its board's columns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// The [`Column`]'s.
    pub id: String,
    pub hidden: bool,
    /// For a column whose value has no colour of its own.
    pub color: String,
}

/// The cards of one column in the order they were put in by hand, as far down as one was.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardOrder {
    /// The [`Column`]'s id.
    pub group: String,
    /// Some may have left the column since.
    pub ids: Vec<String>,
}

fn maps<'a>(settings: &'a Fields, key: &str) -> impl Iterator<Item = &'a Fields> {
    settings.get(key).map(Value::items).unwrap_or_default().iter().filter_map(Value::entries)
}

pub(crate) fn groups(settings: &Fields) -> Vec<Group> {
    let group = |e: &Fields| Group {
        id: field_str(e, "id").to_owned(),
        hidden: e.get("hidden").and_then(|v| v.bool_value) == Some(true),
        color: field_str(e, "color").to_owned(),
    };
    maps(settings, "viewGroups").map(group).collect()
}

pub(crate) fn groups_value(groups: &[Group]) -> Value {
    let item = |g: &Group| {
        let mut e = Fields::from([("id".to_owned(), Value::string(&g.id))]);
        if g.hidden {
            e.insert("hidden".into(), Value::bool(true));
        }
        if !g.color.is_empty() {
            e.insert("color".into(), Value::string(&g.color));
        }
        Value::map(e)
    };
    Value::values(groups.iter().map(item).collect())
}

pub(crate) fn card_order(settings: &Fields) -> Vec<CardOrder> {
    let ids = |e: &Fields| e.get("ids").map(Value::items).unwrap_or_default().iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let order = |e: &Fields| CardOrder { group: field_str(e, "group").to_owned(), ids: ids(e) };
    maps(settings, "viewCardOrder").map(order).collect()
}

pub(crate) fn card_order_value(orders: &[CardOrder]) -> Value {
    let item = |o: &CardOrder| {
        let ids = Value::values(o.ids.iter().map(Value::string).collect());
        Value::map(Fields::from([("group".to_owned(), Value::string(&o.group)), ("ids".to_owned(), ids)]))
    };
    Value::values(orders.iter().map(item).collect())
}

/// A board's column: the cards that hold one value.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Option text, "true"/"false" for checkbox, a linked object's id, "" for none.
    pub id: String,
    pub name: String,
    pub color: String,
}

pub fn columns(rel: &RelationDef) -> Vec<Column> {
    if rel.format == "checkbox" {
        return vec![
            Column {
                id: "false".into(),
                name: format!("{} is unchecked", rel.name),
                color: String::new(),
            },
            Column {
                id: "true".into(),
                name: format!("{} is checked", rel.name),
                color: String::new(),
            },
        ];
    }
    let mut out: Vec<Column> = rel
        .options
        .iter()
        .map(|o| Column {
            id: o.text.clone(),
            name: o.text.clone(),
            color: o.color.clone(),
        })
        .collect();
    out.push(Column {
        id: String::new(),
        name: "Uncategorized".into(),
        color: String::new(),
    });
    out
}

/// The columns of a board that groups `rows` by `rel`, in the order the view has them, and
/// whether it hides each. A property that links objects has one per object linked, called what
/// `name` says.
pub fn arranged(
    rel: &RelationDef,
    rows: &[QueryRow],
    groups: &[Group],
    name: impl Fn(&str) -> String,
) -> Vec<(Column, bool)> {
    let mut all = columns(rel);
    if rel.format == "object" {
        let mut ids: Vec<String> = rows.iter().flat_map(|r| values_of(rel, r)).collect();
        ids.sort();
        ids.dedup();
        let mut linked: Vec<Column> =
            ids.into_iter().map(|id| Column { name: name(&id), id, color: String::new() }).collect();
        linked.sort_by_key(|c| c.name.to_lowercase());
        all.splice(0..0, linked);
    }
    let at = |id: &str| groups.iter().position(|g| g.id == id);
    all.sort_by_key(|c| at(&c.id).unwrap_or(usize::MAX));
    let dressed = |mut column: Column| {
        let group = at(&column.id).map(|at| &groups[at]);
        if column.color.is_empty() {
            column.color = group.map(|g| g.color.clone()).unwrap_or_default();
        }
        let hidden = group.is_some_and(|g| g.hidden);
        (column, hidden)
    };
    all.into_iter().map(dressed).collect()
}

/// `ids`, a column's cards as the view sorts them, with those put in an order by hand first.
pub fn by_hand(mut ids: Vec<String>, order: &[CardOrder], column: &str) -> Vec<String> {
    if let Some(order) = order.iter().find(|o| o.group == column) {
        let at: HashMap<&str, usize> = order.ids.iter().enumerate().map(|(at, id)| (id.as_str(), at)).collect();
        ids.sort_by_key(|id| at.get(id.as_str()).copied().unwrap_or(usize::MAX));
    }
    ids
}

/// The orders once `card` is put before `before` in `column` (`None`: under its last card).
/// `shown` are the column's cards as the view sorts them. `whole`: they are all the column has;
/// else cards that aren't here keep their places.
pub fn put(
    mut orders: Vec<CardOrder>,
    column: &str,
    shown: &[String],
    whole: bool,
    card: &str,
    before: Option<&str>,
) -> Vec<CardOrder> {
    let at = orders.iter().position(|o| o.group == column);
    let old = at.map(|at| std::mem::take(&mut orders[at].ids)).unwrap_or_default();
    let (placed, here): (HashSet<&String>, HashSet<&String>) = (old.iter().collect(), shown.iter().collect());
    let mut ids: Vec<String> = old.iter().filter(|id| !whole || here.contains(id)).cloned().collect();
    ids.extend(shown.iter().filter(|id| !placed.contains(id)).cloned());
    ids.retain(|id| id != card);
    let to = before.and_then(|b| ids.iter().position(|id| id == b)).unwrap_or(ids.len());
    ids.insert(to, card.to_owned());
    // Below the last one placed by hand the view's sort goes on.
    let last = ids.iter().rposition(|id| id == card || placed.contains(id)).unwrap_or(to);
    ids.truncate(last + 1);
    match at {
        Some(at) => orders[at].ids = ids,
        None => orders.push(CardOrder { group: column.to_owned(), ids }),
    }
    orders
}

/// `groups` for the columns `ids`, all a board has in their order: what is set of one is kept.
pub fn listed(groups: &[Group], ids: &[String]) -> Vec<Group> {
    let of = |id: &String| groups.iter().find(|g| g.id == *id).cloned().unwrap_or_else(|| Group { id: id.clone(), ..Group::default() });
    ids.iter().map(of).collect()
}

/// What `rel` holds on a record made in the column `id`; nothing in the one for no value.
pub fn value_in(rel: &RelationDef, id: &str) -> Option<Value> {
    moved(rel, &QueryRow::default(), "\0", id).flatten()
}

pub fn values_of(rel: &RelationDef, r: &QueryRow) -> Vec<String> {
    let Some(v) = r.fields.get(&rel.key) else {
        return Vec::new();
    };
    if rel.format == "checkbox" {
        return vec![if v.bool_value == Some(true) {
            "true".into()
        } else {
            "false".into()
        }];
    }
    if rel.format == "object" {
        return link_ids(v);
    }
    if let Some(s) = &v.string_value {
        return if s.is_empty() {
            vec![]
        } else {
            vec![s.clone()]
        };
    }
    v.items()
        .iter()
        .filter_map(|i| i.string_value.clone())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn cards_for<'a>(rows: &'a [QueryRow], rel: &RelationDef, col: &Column) -> Vec<&'a QueryRow> {
    rows.iter()
        .filter(|r| {
            let vals = values_of(rel, r);
            if rel.format == "checkbox" {
                return vals.first() == Some(&col.id) || (col.id == "false" && vals.is_empty());
            }
            if col.id.is_empty() {
                vals.is_empty()
            } else {
                vals.contains(&col.id)
            }
        })
        .collect()
}

/// When a calendar puts a record, in ms; 0 for nowhere.
pub fn ts_of(r: &QueryRow, date_key: &str) -> i64 {
    match date_key {
        "createdDate" => r.created_at,
        "modifiedDate" => r.updated_at,
        _ => r
            .fields
            .get(date_key)
            .and_then(|v| v.int_value.or(v.float_value.map(|f| f as i64)))
            .unwrap_or(0),
    }
}

/// What `rel` holds once a card goes from column `from` to `to`: nothing when `Some(None)`,
/// `None` when it stays as it is.
pub fn moved(rel: &RelationDef, row: &QueryRow, from: &str, to: &str) -> Option<Option<Value>> {
    if from == to {
        return None;
    }
    let value = |v: String| if rel.format == "object" { Value::link(v, &rel.key) } else { Value::string(v) };
    let one = |v: &str| Value::values(vec![value(v.to_owned())]);
    Some(match rel.format.as_str() {
        "checkbox" => Some(Value::bool(to == "true")),
        _ if rel.format == "status" || rel.max_count == 1 => (!to.is_empty()).then(|| one(to)),
        _ => {
            // Several values: the others stay.
            let mut kept: Vec<String> = values_of(rel, row).into_iter().filter(|v| v != from).collect();
            if !to.is_empty() && !kept.iter().any(|v| v == to) {
                kept.push(to.to_string());
            }
            (!kept.is_empty()).then(|| Value::values(kept.into_iter().map(value).collect()))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_card_keeps_its_other_values() {
        let rel = |format: &str| RelationDef { key: "k".into(), format: format.into(), ..Default::default() };
        let mut row = QueryRow::default();
        row.fields.insert("k".into(), Value::values(vec![Value::string("a"), Value::string("b")]));
        let list = |v: &[&str]| Some(Some(Value::values(v.iter().map(|v| Value::string(*v)).collect())));
        assert_eq!(moved(&rel("tag"), &row, "a", "c"), list(&["b", "c"]));
        assert_eq!(moved(&rel("tag"), &row, "a", "b"), list(&["b"]));
        assert_eq!(moved(&rel("status"), &row, "a", "c"), list(&["c"]));
        assert_eq!(moved(&rel("status"), &row, "a", ""), Some(None));
        assert_eq!(moved(&rel("checkbox"), &row, "false", "true"), Some(Some(Value::bool(true))));
        assert_eq!(moved(&rel("tag"), &row, "a", "a"), None);
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    /// A property that links objects groups by them, and keeps its links as links.
    #[test]
    fn linked_objects_are_columns_too() {
        let rel = RelationDef { key: "k".into(), format: "object".into(), ..Default::default() };
        let link = |ids: &[&str]| Value::values(ids.iter().map(|id| Value::link(*id, "k")).collect());
        let row = |v: Value| QueryRow { fields: Fields::from([("k".to_owned(), v)]), ..QueryRow::default() };
        let rows = [row(link(&["x", "y"])), row(link(&["y"])), QueryRow::default()];
        let name = |id: &str| if id == "x" { "Zoe".to_owned() } else { "Ann".to_owned() };
        let groups = [Group { hidden: true, color: "red".into(), ..Group::default() }];
        let all = arranged(&rel, &rows, &groups, name);
        let seen: Vec<(&str, &str, bool)> = all.iter().map(|(c, hidden)| (c.id.as_str(), c.color.as_str(), *hidden)).collect();
        assert_eq!(seen, [("", "red", true), ("y", "", false), ("x", "", false)]);
        assert_eq!(cards_for(&rows, &rel, &all[1].0).len(), 2);
        assert_eq!(moved(&rel, &rows[0], "x", "z"), Some(Some(link(&["y", "z"]))));
        assert_eq!(value_in(&rel, "x"), Some(link(&["x"])));
        assert_eq!(value_in(&rel, ""), None);
    }

    #[test]
    fn a_card_stays_where_it_was_put() {
        let sorted = ids(&["a", "b", "c", "d", "e"]);
        let shown = |orders: &[CardOrder], cards: &[String]| by_hand(cards.to_vec(), orders, "x").concat();
        let first = put(Vec::new(), "x", &sorted, true, "d", Some("b"));
        assert_eq!(first[0].ids, ids(&["a", "d"]), "the rest is still the sort's");
        assert_eq!(shown(&first, &sorted), "adbce");
        // One made later goes where the sort has it, under those placed.
        assert_eq!(shown(&first, &ids(&["n", "a", "b", "c", "d", "e"])), "adnbce");
        let last = put(first.clone(), "x", &sorted, true, "a", None);
        assert_eq!(shown(&last, &sorted), "dbcea");
        // A card that left the column is forgotten, unless a search only hides it.
        let left = ids(&["b", "c", "d", "e"]);
        assert_eq!(put(first.clone(), "x", &left, true, "e", Some("d"))[0].ids, ids(&["e", "d"]));
        assert_eq!(put(first.clone(), "x", &left, false, "e", Some("d"))[0].ids, ids(&["a", "e", "d"]));
        // Another column has its own.
        let other = put(first.clone(), "", &ids(&["z"]), true, "a", Some("z"));
        assert_eq!((&other[0], other[1].group.as_str()), (&first[0], ""));
    }
}
