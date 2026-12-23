//! One change to several records: what they have in common, and what a new value does to each.

use anyhow::Result;
use roostr_core::types::{Fields, QueryRow, RelationDef, Value};
use roostr_core::{State, api, collection};
use roostr_rt::Task;

use crate::query::{set_members, string_items};

/// Lists of options and objects are changed item by item; any other value is replaced.
fn is_list(rel: &RelationDef) -> bool {
    rel.format == "tag" || rel.format == "object"
}

/// The ids or options in a value, links by what they link.
fn items(value: Option<&Value>) -> Vec<String> {
    let linked = value.map(Value::link_ids).unwrap_or_default();
    if linked.is_empty() { string_items(value) } else { linked }
}

fn list(rel: &RelationDef, items: Vec<String>) -> Value {
    let item = |i: String| if rel.format == "object" { Value::link(i, rel.key.clone()) } else { Value::string(i) };
    Value::values(items.into_iter().map(item).collect())
}

/// The value all of `records` have for `rel`; for a list, the items all of them have.
pub fn shared(rel: &RelationDef, records: &[Fields]) -> Option<Value> {
    let mut values = records.iter().map(|f| f.get(&rel.key));
    let first = values.next()?;
    if is_list(rel) {
        let mut both = items(first);
        for value in values {
            let has = items(value);
            both.retain(|i| has.contains(i));
        }
        return Some(list(rel, both));
    }
    values.all(|v| v == first).then(|| first.cloned()).flatten()
}

/// What `rel` becomes on a record that has `now`, when the shared value `from` was changed to
/// `to`: a list gains and loses what `from` did, and keeps what only this record has.
pub fn changed(rel: &RelationDef, now: Option<&Value>, from: Option<&Value>, to: &Value) -> Value {
    if !is_list(rel) {
        return to.clone();
    }
    let (from, to) = (items(from), items(Some(to)));
    let mut next = items(now);
    next.retain(|i| to.contains(i) || !from.contains(i));
    for item in to {
        if !next.contains(&item) {
            next.push(item);
        }
    }
    list(rel, next)
}

/// The fields of each of `ids`, whole: a view holds only the columns it shows.
pub fn fields_of(ids: &[String], s: &State) -> Task<Result<Vec<Fields>>> {
    let asked: Vec<_> = ids.iter().map(|id| s.store.fetch_object(id)).collect();
    s.rt.spawn(async move |_| {
        let mut out = Vec::with_capacity(asked.len());
        for object in asked {
            out.push(object.await?.fields);
        }
        Ok(out)
    })
}

/// Changes `rel` on each of `ids` as [`changed`] says.
pub fn set(ids: Vec<String>, rel: RelationDef, from: Option<Value>, to: Value, s: &State) -> Task<Result<()>> {
    let fields = fields_of(&ids, s);
    s.rt.spawn(async move |cx| {
        for (id, fields) in ids.iter().zip(fields.await?) {
            let value = changed(&rel, fields.get(&rel.key), from.as_ref(), &to);
            cx.update(|s| api::note::set_field(id, &rel.key, value, s)).await?;
        }
        Ok(())
    })
}

pub fn retype(ids: Vec<String>, type_key: String, s: &State) -> Task<Result<()>> {
    s.rt.spawn(async move |cx| {
        for id in ids {
            cx.update(|s| api::note::set_type(&id, &type_key, s)).await?;
        }
        Ok(())
    })
}

pub fn to_bin(ids: Vec<String>, s: &State) -> Task<Result<()>> {
    s.rt.spawn(async move |cx| {
        for id in ids {
            cx.update(|s| api::note::delete(&id, s)).await?;
        }
        Ok(())
    })
}

/// Puts `ids` at the end of a collection; those in it already stay where they are.
pub fn add_to(collection: String, ids: Vec<String>, s: &State) -> Task<Result<()>> {
    let object = s.store.fetch_object(&collection);
    s.rt.spawn(async move |cx| {
        let mut members = collection::members(&object.await?.fields);
        let had = members.len();
        for id in ids {
            if !members.contains(&id) {
                members.push(id);
            }
        }
        if members.len() != had {
            cx.update(|s| set_members(&collection, &members, s)).await?;
        }
        Ok(())
    })
}

/// The collections of `space` that `ids` can go into.
pub fn collections(space: &str, ids: &[String], s: &State) -> Vec<QueryRow> {
    let fits = |o: &&roostr_core::types::ObjectSummary| {
        o.type_key == "collection" && o.channel_id == space && !ids.contains(&o.id)
    };
    let row = |o: &roostr_core::types::ObjectSummary| QueryRow {
        id: o.id.clone(),
        type_key: o.type_key.clone(),
        fields: Fields::from([("name".into(), Value::string(&o.name)), ("iconEmoji".into(), Value::string(&o.icon))]),
        ..QueryRow::default()
    };
    s.store.summaries.iter().filter(fits).map(row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(items: &[&str]) -> Value {
        Value::values(items.iter().map(|i| Value::string(*i)).collect())
    }

    fn rel(format: &str) -> RelationDef {
        RelationDef { key: "k".into(), format: format.into(), ..RelationDef::default() }
    }

    fn having(value: Value) -> Fields {
        Fields::from([("k".to_string(), value)])
    }

    #[test]
    fn a_list_changes_only_by_what_was_added_and_taken() {
        let rel = rel("tag");
        let records = [having(tags(&["a", "b", "x"])), having(tags(&["b", "a"]))];
        let from = shared(&rel, &records);
        assert_eq!(from, Some(tags(&["a", "b"])));
        // "b" taken, "c" added: "x", which only the first has, stays.
        let to = tags(&["a", "c"]);
        assert_eq!(changed(&rel, records[0].get("k"), from.as_ref(), &to), tags(&["a", "x", "c"]));
        assert_eq!(changed(&rel, records[1].get("k"), from.as_ref(), &to), tags(&["a", "c"]));
    }

    #[test]
    fn links_stay_links() {
        let rel = rel("object");
        let link = |id: &str| Value::values(vec![Value::link(id, "k")]);
        assert_eq!(shared(&rel, &[having(link("one")), having(link("one"))]), Some(link("one")));
        let both = Value::values(vec![Value::link("one", "k"), Value::link("two", "k")]);
        assert_eq!(changed(&rel, Some(&link("one")), None, &link("two")), both);
    }

    #[test]
    fn other_values_are_shared_only_when_equal_and_are_replaced() {
        let rel = rel("number");
        assert_eq!(shared(&rel, &[having(Value::int(1)), having(Value::int(2))]), None);
        assert_eq!(shared(&rel, &[having(Value::int(1)), having(Value::int(1))]), Some(Value::int(1)));
        assert_eq!(changed(&rel, Some(&Value::int(1)), None, &Value::int(3)), Value::int(3));
    }
}
