//! The graph's words: names, shares and values.

use std::collections::HashMap;

use chrono::TimeZone as _;
use roostr_core::{RelationDef, Value};

/// A property as the graph names it everywhere: its emoji, then its name.
pub fn prop_label(rel: &RelationDef) -> String {
    let name = if rel.name.is_empty() {
        &rel.key
    } else {
        &rel.name
    };
    match rel.icon_emoji.as_deref().filter(|s| !s.is_empty()) {
        Some(icon) => format!("{icon} {name}"),
        None => name.clone(),
    }
}

pub fn label_or_key(rel: Option<&RelationDef>, key: &str) -> String {
    rel.map_or_else(|| key.to_string(), prop_label)
}

/// `Math.round(u * 100) + "%"`.
pub fn pct(u: f64) -> String {
    format!("{}%", (u * 100.).round())
}

/// JS `String(number)` for the values the panel shows.
pub fn js_number(n: f64) -> String {
    if n.is_finite() && n.fract() == 0. && n.abs() < 1e21 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// `formatValue`: a stored value as readable text.
pub fn format_value(rel: Option<&RelationDef>, value: &Value, names: &HashMap<&str, &str>) -> String {
    let single = std::slice::from_ref(value);
    let items = value
        .values_value
        .as_ref()
        .map_or(single, |v| v.items.as_slice());
    let name_of = |id: &str| {
        names
            .get(id)
            .copied()
            .filter(|n| !n.is_empty())
            .unwrap_or("Untitled")
            .to_string()
    };
    let format = rel.map_or("", |r| r.format.as_str());
    items
        .iter()
        .map(|it| {
            if let Some(link) = &it.link_value {
                return name_of(&link.target_id);
            }
            if let Some(b) = it.bool_value {
                return if b { "Yes" } else { "No" }.to_string();
            }
            if let Some(n) = it.int_value {
                if format == "date" {
                    return chrono::Local
                        .timestamp_millis_opt(n)
                        .earliest()
                        .map_or_else(
                            || "Invalid Date".to_string(),
                            |d| d.format("%-m/%-d/%Y").to_string(),
                        );
                }
                return n.to_string();
            }
            if let Some(f) = it.float_value {
                return js_number(f);
            }
            let s = it.string_value.as_deref().unwrap_or("");
            if format == "object" {
                return name_of(s);
            }
            rel.and_then(|r| r.options.iter().find(|o| o.id == s))
                .map_or_else(|| s.to_string(), |o| o.text.clone())
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}
