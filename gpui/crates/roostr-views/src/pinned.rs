//! What a pinned object shows under its name: a query's or a collection's records, else what
//! the object links to.

use std::collections::HashSet;

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use roostr_core::filters::{engine_filters_of, space_filter_of};
use roostr_core::relations::{object_space_id, space_relations};
use roostr_core::types::{Object, QueryRow, RelationDef};
use roostr_core::{State, collection, cover};
use serde_json::{Value as Json, json};

/// Rows a list widget fetches: all of them, short of a query matching thousands.
const LIST_FETCH: usize = 500;
/// The records a gallery shows; the rest are a count.
pub const GALLERY_LIMIT: usize = 8;

pub fn is_set(o: &Object) -> bool {
    matches!(o.type_key.as_str(), "query" | "set" | "collection")
}

pub fn is_gallery(o: &Object) -> bool {
    is_set(o) && o.field_str("viewType") == "gallery"
}

pub fn space_rels(s: &State, o: &Object) -> Vec<RelationDef> {
    space_relations(&s.store.relations, &object_space_id(&s.store, &o.fields))
        .into_iter()
        .cloned()
        .collect()
}

/// A collection's member ids.
pub fn members(o: &Object) -> Vec<String> {
    collection::members(&o.fields)
}

/// A collection in its own order (no view sorts): its member ids, which its
/// items show in and drag to reorder.
pub fn manual_order(o: &Object) -> Option<Vec<String>> {
    let sorted = o.field("viewSorts").is_some_and(|v| {
        v.items().iter().any(|i| {
            i.entries()
                .and_then(|e| e.get("key").and_then(|k| k.as_str()).map(|k| !k.is_empty()))
                .unwrap_or(false)
        })
    });
    (o.type_key == "collection" && !sorted).then(|| members(o))
}

/// What a non-set object links to (the tree widget's rows).
pub fn link_targets(o: &Object) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !id.is_empty() && !targets.iter().any(|t| t == id) {
            targets.push(id.to_string());
        }
    };
    for (key, v) in &o.fields {
        if key == "channel" {
            continue;
        }
        if let Some(link) = v.link_value.as_ref().filter(|l| !l.target_id.is_empty()) {
            add(&link.target_id);
        } else if v.values_value.is_some() {
            for item in v.items() {
                if let Some(link) = item.link_value.as_ref().filter(|l| !l.target_id.is_empty()) {
                    add(&link.target_id);
                } else if key == "collectionIds"
                    && let Some(s) = &item.string_value
                {
                    add(s);
                }
            }
        }
    }
    targets
}

/// The widget's query (`None` = nothing to ask: no members / no links).
pub fn query_body(s: &State, o: &Object) -> Option<Json> {
    if is_set(o) {
        let members = members(o);
        let mut filters = engine_filters_of(&o.fields, &space_rels(s, o));
        filters.push(space_filter_of(
            &o.fields,
            s.store.channels.first().map_or("", |c| c.id.as_str()),
        ));
        let mut body = if o.type_key == "collection" {
            if members.is_empty() {
                return None;
            }
            let mut all = vec![json!({ "key": "id", "condition": "in", "value": members })];
            all.extend(filters);
            json!({ "filters": all })
        } else {
            json!({ "setId": o.id, "filters": filters })
        };
        let sorts: Vec<Json> = o
            .field("viewSorts")
            .map(|v| {
                v.items()
                    .iter()
                    .filter_map(|i| {
                        let e = i.entries()?;
                        let key = e.get("key").and_then(|v| v.as_str()).unwrap_or("");
                        if key.is_empty() {
                            return None;
                        }
                        let kind = if e.get("type").and_then(|v| v.as_str()) == Some("asc") {
                            "asc"
                        } else {
                            "desc"
                        };
                        Some(json!({ "key": key, "type": kind, "emptyPlacement": "end" }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sorts = if sorts.is_empty() {
            vec![json!({ "key": "updatedAt", "type": "desc", "emptyPlacement": "end" })]
        } else {
            sorts
        };
        let mut shown: Vec<&str> = [
            "name",
            "iconEmoji",
            "done",
            o.field_str("viewGroupKey"),
            o.field_str("viewDateKey"),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        if is_gallery(o) {
            shown.extend([cover::COVER, cover::COVER_Y]);
        }
        let map = body.as_object_mut().expect("object body");
        map.insert("sorts".into(), json!(sorts));
        // Every row shows (no "+N more"); a cap only against a query matching thousands.
        map.insert("limit".into(), json!(LIST_FETCH));
        map.insert("fields".into(), json!(shown));
        return Some(body);
    }
    // Tree widget: outbound links.
    let targets = link_targets(o);
    if targets.is_empty() {
        return None;
    }
    let limit = targets.len();
    Some(
        json!({ "filters": [{ "key": "id", "condition": "in", "value": targets }], "limit": limit }),
    )
}

/// The gallery's columns: three, two or one, the most that give every card (`needs`, its
/// content's width) room in `inner` points with 8 pt gaps. Never more columns than cards.
pub fn gallery_columns(inner: f32, needs: &[f32]) -> usize {
    (1..=3.min(needs.len()))
        .rev()
        .find(|&n| {
            let each = (inner - 8. * (n - 1) as f32) / n as f32;
            needs.iter().all(|need| *need <= each + 0.5)
        })
        .unwrap_or(1)
}

/// A day of [`month`].
pub struct Cell {
    pub n: u32,
    /// It is of the month itself.
    pub cur: bool,
    pub today: bool,
    /// A record is on it.
    pub marked: bool,
}

/// The navigable Monday-first month: label, year and padded cells.
pub fn month(rows: &[QueryRow], date_key: &str, month_off: i32) -> (String, i32, Vec<Cell>) {
    let now = Local::now().date_naive();
    let total = now.year() * 12 + now.month0() as i32 + month_off;
    let (y, m0) = (total.div_euclid(12), total.rem_euclid(12) as u32);
    let first = NaiveDate::from_ymd_opt(y, m0 + 1, 1).expect("valid month");
    let next_first = if m0 == 11 {
        NaiveDate::from_ymd_opt(y + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(y, m0 + 2, 1)
    }
    .expect("valid month");
    let days = (next_first - first).num_days() as u32;
    let prev_days = (first
        - first
            .pred_opt()
            .expect("has previous day")
            .with_day(1)
            .expect("day 1"))
    .num_days() as u32;
    let ts_of = |r: &QueryRow| -> i64 {
        match date_key {
            "createdDate" => r.created_at,
            "modifiedDate" => r.updated_at,
            key => r
                .fields
                .get(key)
                .and_then(|v| v.int_value.or(v.float_value.map(|f| f as i64)))
                .unwrap_or(0),
        }
    };
    let mut marked = HashSet::new();
    for r in rows {
        let ts = ts_of(r);
        if ts == 0 {
            continue;
        }
        if let Some(d) = Local.timestamp_millis_opt(ts).earliest() {
            let d = d.date_naive();
            if d.year() == y && d.month0() == m0 {
                marked.insert(d.day());
            }
        }
    }
    let offset = first.weekday().num_days_from_monday();
    let is_this = y == now.year() && m0 == now.month0();
    let mut cells = Vec::new();
    for i in 0..offset {
        cells.push(Cell {
            n: prev_days - offset + 1 + i,
            cur: false,
            today: false,
            marked: false,
        });
    }
    for i in 1..=days {
        cells.push(Cell {
            n: i,
            cur: true,
            today: is_this && i == now.day(),
            marked: marked.contains(&i),
        });
    }
    let mut next = 1;
    while cells.len() % 7 != 0 {
        cells.push(Cell {
            n: next,
            cur: false,
            today: false,
            marked: false,
        });
        next += 1;
    }
    (first.format("%B").to_string(), y, cells)
}

#[cfg(test)]
mod tests {
    use super::gallery_columns;

    #[test]
    fn the_gallery_takes_the_most_columns_its_cards_fit() {
        // 400 pt: thirds are 128, halves 196.
        assert_eq!(gallery_columns(400., &[120., 100., 90.]), 3);
        assert_eq!(gallery_columns(400., &[120., 150., 90.]), 2);
        assert_eq!(gallery_columns(400., &[120., 250., 90.]), 1);
        // Two cards share the width.
        assert_eq!(gallery_columns(400., &[120., 100.]), 2);
        assert_eq!(gallery_columns(400., &[]), 1);
    }
}
