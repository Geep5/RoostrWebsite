//! A view's rows: what a cell says, and who serves each record.

use std::collections::HashMap;

use roostr_core::dates::show_date;
use roostr_core::objects::object_icon;
use roostr_core::relations::current_space_id;
use roostr_core::repeat::describe_repeat;
use roostr_core::serving::{MachineRow, machine_name, resolve_many, serving_copy};
use roostr_core::{QueryRow, RelationDef, State, field_str, repeat_of};
use roostr_rt::{AsyncCx, Task};

use crate::query::{find_rel, link_names, type_name};

/// Built-in columns that aren't stored fields.
pub const SPECIALS: &[(&str, &str)] = &[
    ("type", "Type"),
    ("createdAt", "Created"),
    ("updatedAt", "Updated"),
    ("serving", "Served by"),
    ("repeat", "Repeat"),
];

/// What every row draws whatever the columns - and its space (`channel`):
/// a cell's editor offers and creates linked objects in the row's space; a
/// built-in tool's cells stay read-only (`tool_builtin`, `tool_runtime`).
pub const ROW_FIELDS: &[&str] = &[
    "name",
    "channel",
    "iconEmoji",
    "done",
    "status",
    "error",
    "service",
    "served_by",
    "check_requested",
    "checked_at",
    "tool_builtin",
    "tool_runtime",
];

/// Icons for the built-in columns, matching the filter and sort menus.
pub fn special_emoji(key: &str) -> Option<&'static str> {
    match key {
        "type" => Some("▦"),
        "createdAt" | "updatedAt" => Some("🗓️"),
        "serving" => Some("🖥️"),
        "repeat" => Some("↻"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServingInfo {
    pub text: String,
    pub label: String,
    pub warning: bool,
    pub reason: String,
    pub machine_id: String,
    pub icon: String,
}

pub fn serving_attention(info: Option<&ServingInfo>) -> bool {
    info.is_some_and(|i| i.warning || i.reason == "unserved")
}

pub fn serving_match(condition: &str, value: &str, info: Option<&ServingInfo>) -> bool {
    let hit = match value {
        "attention" => serving_attention(info),
        "ok" => info.is_some() && !serving_attention(info),
        _ => info.is_some_and(|i| i.reason == value),
    };
    if condition == "notEqual" { !hit } else { hit }
}

/// Cannot be honoured first, then unserved, then fine.
pub fn serving_rank(info: Option<&ServingInfo>) -> i32 {
    match info {
        None => 1,
        Some(i) if i.warning => 0,
        Some(i) if !i.machine_id.is_empty() => 2,
        Some(_) => 1,
    }
}

/// Who serves each of `ids`, against the machines `machines` loads.
pub async fn serving_of(
    cx: &AsyncCx<State>,
    machines: Task<anyhow::Result<(Vec<QueryRow>, Vec<MachineRow>)>>,
    ids: &[String],
) -> Option<(HashMap<String, ServingInfo>, Vec<MachineRow>)> {
    let resolve = cx.read(|s| resolve_many(ids, s));
    let (machine_rows, machines) = match machines.await {
        Ok(m) => m,
        Err(error) => {
            log::error!("machines: {error:#}");
            return None;
        }
    };
    let resolved = resolve.await.unwrap_or_default();
    let icons: Vec<String> = cx.read(|s| {
        let space = current_space_id(s);
        resolved
            .iter()
            .map(|r| {
                if r.machine_id.is_empty() {
                    return String::new();
                }
                let emoji = machine_rows
                    .iter()
                    .find(|m| field_str(&m.fields, "machine_id") == r.machine_id)
                    .map(|m| field_str(&m.fields, "iconEmoji").to_string())
                    .unwrap_or_default();
                object_icon(&s.store, &emoji, "machine", &space)
            })
            .collect()
    });
    let mut map = HashMap::new();
    for (i, id) in ids.iter().enumerate() {
        let sv = resolved.get(i).cloned().unwrap_or_default();
        let copy = serving_copy(&sv, &machines);
        let label = if sv.machine_id.is_empty() {
            "No machine".to_string()
        } else {
            machine_name(&machines, &sv.machine_id)
        };
        map.insert(
            id.clone(),
            ServingInfo {
                text: copy.text,
                label,
                warning: copy.warning,
                reason: sv.reason.clone(),
                machine_id: sv.machine_id.clone(),
                icon: icons.get(i).cloned().unwrap_or_default(),
            },
        );
    }
    Some((map, machines))
}

pub fn is_editable(relations: &[RelationDef], key: &str) -> bool {
    // Repeat is a rule edited in the object's Repeat row, not a cell value.
    key != "repeat" && find_rel(relations, key).is_some_and(|r| !r.read_only)
}

pub fn format_of<'a>(relations: &'a [RelationDef], key: &str) -> &'a str {
    find_rel(relations, key).map_or("", |r| r.format.as_str())
}

pub fn col_name(key: &str, relations: &[RelationDef]) -> String {
    SPECIALS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, n)| (*n).to_string())
        .or_else(|| find_rel(relations, key).map(|r| r.name.clone()))
        .unwrap_or_else(|| key.to_string())
}

/// A cell's value as text.
pub fn cell_value(s: &State, r: &QueryRow, key: &str, relations: &[RelationDef], serving: &HashMap<String, ServingInfo>) -> String {
    match key {
        "serving" => {
            return serving
                .get(&r.id)
                .map(|s| s.label.clone())
                .unwrap_or_default();
        }
        "repeat" => {
            return repeat_of(&r.fields)
                .map(|rule| describe_repeat(&rule))
                .unwrap_or_default();
        }
        "type" => return type_name(s, &r.type_key),
        "createdAt" => {
            return if r.created_at != 0 {
                show_date(r.created_at)
            } else {
                String::new()
            };
        }
        "updatedAt" => {
            return if r.updated_at != 0 {
                show_date(r.updated_at)
            } else {
                String::new()
            };
        }
        _ => {}
    }
    let Some(v) = r.fields.get(key) else {
        return String::new();
    };
    let format = format_of(relations, key);
    // Object values come as a list, a bare link, or a bare id: all read as names.
    if format == "object" || v.link_value.is_some() {
        return link_names(s, v);
    }
    if let Some(s) = &v.string_value {
        return s.clone();
    }
    if let Some(b) = v.bool_value {
        return if b { "✓".into() } else { String::new() };
    }
    if let Some(n) = v.int_value {
        return if format == "date" {
            show_date(n)
        } else {
            n.to_string()
        };
    }
    if let Some(f) = v.float_value {
        return js_number_string(f);
    }
    if v.values_value.is_some() {
        return v
            .items()
            .iter()
            .map(|i| i.string_value.clone().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(", ");
    }
    if let Some(l) = &v.list_value {
        return l.values.join(", ");
    }
    String::new()
}

/// `String(n)` for a JS number.
pub fn js_number_string(f: f64) -> String {
    if f.fract() == 0. && f.abs() < 1e21 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}
