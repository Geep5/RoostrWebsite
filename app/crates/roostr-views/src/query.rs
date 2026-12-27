//! The records a view shows: the query its object asks, a collection's members, and how rows
//! and links are named.

use roostr_core::filters::{engine_filters_of, serving_filters_of, space_filter_of};
use roostr_core::objects::{kind_name, object_icon};
use roostr_core::types::ObjectSummary;
use roostr_core::relations::{current_space_id, object_space_id, space_relations};
use roostr_core::{Object, QueryRow, RelationDef, State, Store, Value, api, field_str};
use roostr_rt::Task;
use serde_json::{Value as Json, json};

use crate::config;

/// Which kind of object a data view shows records for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataViewKind {
    /// A query / set: records matching its sources and filters.
    Query,
    /// A collection: its hand-picked members.
    Collection,
    /// A type page: every object of the type.
    Type,
}

/// The space's relation defs the view offers (`scopedRelations`).
pub fn scoped_relations(s: &State, object: &Object) -> Vec<RelationDef> {
    let space = object_space_id(&s.store, &object.fields);
    space_relations(&s.store.relations, &space)
        .into_iter()
        .cloned()
        .collect()
}

/// The record query of the page (`tableBody`): `None` when there is nothing
/// to query (a type without a key, an empty collection). Serving rules ride
/// along as `servingFilters` (client-only; peeled before sending).
pub fn table_body(
    s: &State,
    object: &Object,
    kind: DataViewKind,
    search: &str,
    relations: &[RelationDef],
) -> Option<Json> {
    let mut body = serde_json::Map::new();
    let text = search.trim();
    if !text.is_empty() {
        body.insert("textQuery".into(), json!(text));
    }
    // A bundled type (channel "") owns no space: its page anchors to the space being viewed.
    let space_filter = space_filter_of(&object.fields, &current_space_id(s));
    let engine = engine_filters_of(&object.fields, relations);
    let serving: Vec<Json> = serving_filters_of(&object.fields)
        .into_iter()
        .map(|s| json!({"condition": s.condition, "value": s.value}))
        .collect();
    body.insert("servingFilters".into(), Json::Array(serving));
    match kind {
        DataViewKind::Query => {
            let mut filters = engine;
            filters.push(space_filter);
            body.insert("setId".into(), json!(object.id));
            body.insert("filters".into(), Json::Array(filters));
        }
        DataViewKind::Type => {
            let key = field_str(&object.fields, "key");
            if key.is_empty() {
                return None;
            }
            // A type page names its own type: never apply the unsourced-query exclusion.
            let mut filters: Vec<Json> = engine
                .into_iter()
                .filter(|f| {
                    !(f["key"] == "typeKey"
                        && f["condition"] == "notIn"
                        && f["value"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|v| v == key)))
                })
                .collect();
            // Computers and skills are vault-wide rosters.
            if key != "machine" && key != "skill" {
                filters.push(space_filter);
            }
            body.insert("type".into(), json!(key));
            body.insert("filters".into(), Json::Array(filters));
        }
        DataViewKind::Collection => {
            let members = config::member_ids(&object.fields);
            if members.is_empty() {
                return None;
            }
            // View filters stack on top of membership (AND semantics).
            let mut filters = vec![json!({"key": "id", "condition": "in", "value": members})];
            filters.extend(engine);
            filters.push(space_filter);
            body.insert("filters".into(), Json::Array(filters));
        }
    }
    Some(Json::Object(body))
}

/// `body` without the client-only keys, merged with `extra`.
pub fn engine_body(body: &Json, extra: Json) -> Json {
    let mut out = body.as_object().cloned().unwrap_or_default();
    out.remove("servingFilters");
    if let Json::Object(extra) = extra {
        for (k, v) in extra {
            out.insert(k, v);
        }
    }
    Json::Object(out)
}

/// The serving rules the body carries.
pub fn body_serving_rules(body: &Json) -> Vec<(String, String)> {
    body["servingFilters"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|r| {
                    (
                        r["condition"].as_str().unwrap_or("equal").to_string(),
                        r["value"].as_str().unwrap_or("").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A view's sorts as the engine takes them, a select's by its options' own order; without any,
/// the latest changed first.
pub fn view_sorts_json(sorts: &[config::SortRule], orders: &config::OptionOrders) -> Json {
    if sorts.is_empty() {
        return json!([{"key": "updatedAt", "type": "desc", "emptyPlacement": "end"}]);
    }
    let sort = |s: &config::SortRule| {
        let empty = if s.empty_start { "start" } else { "end" };
        let mut sort = json!({"key": s.key, "type": s.type_str(), "emptyPlacement": empty});
        if let Some(order) = orders.get(&s.key) {
            sort["customOrder"] = json!(order);
        }
        sort
    };
    Json::Array(sorts.iter().map(sort).collect())
}

/// What can be added to a collection by hand: its space's objects, without those in it and
/// what isn't a record (types, properties, other views).
pub fn addable<'a>(collection: &Object, s: &'a State) -> Vec<&'a ObjectSummary> {
    const NOT_RECORDS: &[&str] = &[
        "program", "typescript", "json", "proto", "relation", "collection", "query", "set", "type", "template",
        "agent", "skill",
    ];
    let space = object_space_id(&s.store, &collection.fields);
    let members = config::member_ids(&collection.fields);
    let fits = |o: &&ObjectSummary| {
        o.channel_id == space && !members.contains(&o.id) && !NOT_RECORDS.contains(&o.type_key.as_str())
    };
    s.store.summaries.iter().filter(fits).collect()
}

/// Replace a collection's members.
pub fn set_members(
    collection_id: &str,
    ids: &[String],
    s: &mut State,
) -> Task<anyhow::Result<()>> {
    let task = api::note::set_field(
        collection_id,
        "collectionIds",
        Value::values(ids.iter().map(Value::string).collect()),
        s,
    );
    s.rt.spawn(async move |_| task.await.map(|_| ()))
}

/// Drop `ids` from a collection (membership only; the objects stay).
pub fn remove_members(
    collection_id: &str,
    ids: &[String],
    s: &mut State,
) -> Task<anyhow::Result<()>> {
    let current = s
        .store
        .object(collection_id)
        .map(|o| config::member_ids(&o.fields))
        .unwrap_or_default();
    let next: Vec<String> = current.into_iter().filter(|m| !ids.contains(m)).collect();
    set_members(collection_id, &next, s)
}

/// A row's display icon (`objectIcon(iconEmoji, typeKey)`).
pub fn row_icon(s: &State, row: &QueryRow) -> String {
    object_icon(
        &s.store,
        field_str(&row.fields, "iconEmoji"),
        &row.type_key,
        &current_space_id(s),
    )
}

pub fn row_name(row: &QueryRow) -> String {
    let name = field_str(&row.fields, "name");
    if name.is_empty() {
        "Untitled".into()
    } else {
        name.to_string()
    }
}

/// A type's display name, never the raw key.
pub fn type_name(s: &State, type_key: &str) -> String {
    s.store
        .types
        .iter()
        .find(|t| t.key == type_key)
        .map(|t| t.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| kind_name(type_key))
}

/// Object ids a value links: a list, a bare link, or a bare id.
pub fn link_ids(v: &Value) -> Vec<String> {
    let ids: Vec<String> = if v.values_value.is_some() {
        v.items()
            .iter()
            .map(|i| {
                i.link_value
                    .as_ref()
                    .map(|l| l.target_id.clone())
                    .or_else(|| i.string_value.clone())
                    .unwrap_or_default()
            })
            .collect()
    } else {
        vec![
            v.link_value
                .as_ref()
                .map(|l| l.target_id.clone())
                .or_else(|| v.string_value.clone())
                .unwrap_or_default(),
        ]
    };
    ids.into_iter().filter(|id| !id.is_empty()).collect()
}

/// A linked object's display name: its name, else the id's first 8.
pub fn link_name(store: &Store, id: &str) -> String {
    store
        .summary(id)
        .map(|s| s.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.chars().take(8).collect())
}

/// Object ids a value names, as display names (`cell` for object values).
pub fn link_names(s: &State, v: &Value) -> String {
    link_ids(v)
        .iter()
        .map(|id| link_name(&s.store, id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// String items of a list value (or a lone string).
pub fn string_items(v: Option<&Value>) -> Vec<String> {
    let Some(v) = v else { return Vec::new() };
    if v.values_value.is_some() {
        return v
            .items()
            .iter()
            .filter_map(|i| i.string_value.clone())
            .filter(|s| !s.is_empty())
            .collect();
    }
    v.string_value
        .clone()
        .filter(|s| !s.is_empty())
        .into_iter()
        .collect()
}

pub fn find_rel<'a>(relations: &'a [RelationDef], key: &str) -> Option<&'a RelationDef> {
    relations.iter().find(|r| r.key == key)
}
