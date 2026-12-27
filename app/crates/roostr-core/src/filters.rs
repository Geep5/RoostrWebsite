//! `viewFilters` → engine filter conversion (`src/lib/filters.ts`), shared by
//! the object page and the pinned sidebar widget so both show the same records.

use serde_json::{Value as Json, json};

use crate::types::{Fields, RelationDef, SYSTEM_TYPE_KEYS, Value, field_str};
use crate::views;

/// Filter keys the engine cannot evaluate: `serving` is host-computed and
/// applied client-side after the engine query.
pub const VIRTUAL_FILTER_KEYS: &[&str] = &["serving"];

/// A stored serving filter rule for the client-side pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServingFilter {
    pub condition: String,
    pub value: String,
}

fn entry_str<'a>(e: &'a Fields, key: &str) -> Option<&'a str> {
    e.get(key).and_then(|v| v.as_str())
}

/// `servingFiltersOf`: the view's `serving` rules with a value. One in an "or" group can't be
/// told from the rows alone and filters nothing.
pub fn serving_filters_of(fields: &Fields) -> Vec<ServingFilter> {
    views::rules(fields, true)
        .into_iter()
        .filter(|e| entry_str(e, "key") == Some("serving"))
        .filter_map(|e| {
            let value = e
                .get("value")
                .map(|v| v.items())
                .unwrap_or_default()
                .iter()
                .map(|i| i.as_str().unwrap_or(""))
                .find(|s| !s.is_empty())?
                .to_string();
            Some(ServingFilter {
                condition: entry_str(e, "condition").unwrap_or("equal").to_string(),
                value,
            })
        })
        .collect()
}

/// JavaScript `Number(s)` as JSON: blank is 0, junk is `null` (NaN stringifies to null).
pub fn js_number(s: &str) -> Json {
    let t = s.trim();
    if t.is_empty() {
        return json!(0);
    }
    match t.parse::<f64>() {
        Ok(n) if n.is_finite() && n.fract() == 0. && n.abs() < 9.0e15 => json!(n as i64),
        Ok(n) if n.is_finite() => json!(n),
        _ => Json::Null,
    }
}

/// A quick option that says nothing without a number of days or a date.
pub fn quick_needs_value(quick_option: &str) -> bool {
    matches!(quick_option, "" | "exactDate" | "numberOfDaysAgo" | "numberOfDaysNow")
}

/// One stored rule or group as the engine takes it. `None` while it is unfinished (no value
/// chosen yet) and for what the engine cannot evaluate: neither filters anything.
pub fn engine_rule(e: &Fields, relations: &[RelationDef]) -> Option<Json> {
    if let Some((any, nested)) = views::group(e) {
        let nested: Vec<Json> = nested
            .iter()
            .filter_map(Value::entries)
            .filter_map(|rule| engine_rule(rule, relations))
            .collect();
        let operator = if any { "or" } else { "and" };
        return (!nested.is_empty()).then(|| json!({ "operator": operator, "nested": nested }));
    }
    let key = entry_str(e, "key").unwrap_or("");
    if VIRTUAL_FILTER_KEYS.contains(&key) || key.is_empty() {
        return None;
    }
    let condition = entry_str(e, "condition").unwrap_or("equal");
    let values: Vec<&str> = e
        .get("value")
        .map(|v| v.items())
        .unwrap_or_default()
        .iter()
        .filter_map(|i| i.as_str())
        .collect();
    let dated = key == "createdAt" || key == "updatedAt";
    let format = if dated {
        "number"
    } else {
        relations
            .iter()
            .find(|r| r.key == key)
            .map_or("shorttext", |r| r.format.as_str())
    };
    let dated = dated || format == "date";
    let mut rule = serde_json::Map::new();
    rule.insert("key".into(), json!(key));
    rule.insert("condition".into(), json!(condition));
    if matches!(condition, "empty" | "notEmpty" | "exists") {
        return Some(Json::Object(rule));
    }
    // A relative-date rule: a range of days (`lastWeek`), or one counted or chosen by the value.
    // "Is within" compares with a range, so a bare date is its day.
    let quick_option = match entry_str(e, "quickOption").unwrap_or("") {
        "" if dated && condition == "in" => "exactDate",
        quick => quick,
    };
    let number = || values.first().filter(|v| !v.trim().is_empty()).map(|v| js_number(v)).filter(|n| !n.is_null());
    let value = if !quick_option.is_empty() {
        rule.insert("quickOption".into(), json!(quick_option));
        if quick_needs_value(quick_option) { Some(number()?) } else { None }
    } else if format == "checkbox" {
        Some(json!(true))
    } else if matches!(condition, "in" | "notIn" | "allIn" | "exactIn") {
        values.iter().any(|v| !v.is_empty()).then(|| json!(values))
    } else if format == "number" || format == "date" {
        Some(number()?)
    } else {
        values.first().filter(|v| !v.is_empty()).map(|v| json!(v))
    };
    match value {
        Some(value) => drop(rule.insert("value".into(), value)),
        None if quick_option.is_empty() => return None,
        None => {}
    }
    Some(Json::Object(rule))
}

/// `engineFiltersOf`: the engine filters of a set/query object's `viewFields`.
/// An unsourced query (empty `setOf`) also excludes the system types.
pub fn engine_filters_of(fields: &Fields, relations: &[RelationDef]) -> Vec<Json> {
    let mut out: Vec<Json> = fields
        .get("viewFilters")
        .map(Value::items)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::entries)
        .filter_map(|rule| engine_rule(rule, relations))
        .collect();
    if fields
        .get("setOf")
        .map(|v| v.items())
        .unwrap_or_default()
        .is_empty()
    {
        out.push(json!({ "key": "typeKey", "condition": "notIn", "value": SYSTEM_TYPE_KEYS }));
    }
    out
}

/// `spaceFilterOf`: a set/query only matches objects of its own space; the
/// default space also includes unstamped objects.
pub fn space_filter_of(fields: &Fields, default_space_id: &str) -> Json {
    let owning = field_str(fields, "channel");
    let owning = if owning.is_empty() {
        default_space_id
    } else {
        owning
    };
    if owning == default_space_id {
        json!({ "key": "channel", "condition": "in", "value": [owning, ""] })
    } else {
        json!({ "key": "channel", "condition": "equal", "value": owning })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(rule: &[(&str, &str)], value: &[&str]) -> Fields {
        let mut e = Fields::new();
        for (k, v) in rule {
            e.insert((*k).into(), Value::string(*v));
        }
        e.insert(
            "value".into(),
            Value::values(value.iter().map(|v| Value::string(*v)).collect()),
        );
        let mut fields = Fields::new();
        fields.insert("viewFilters".into(), Value::values(vec![Value::map(e)]));
        fields.insert("setOf".into(), Value::values(vec![Value::string("note")]));
        fields
    }

    /// "Modified more than 30 days ago" reaches the engine as its quick
    /// option with the day count as a number.
    #[test]
    fn relative_dates_pass_quick_option() {
        let fields = view(
            &[
                ("key", "updatedAt"),
                ("condition", "less"),
                ("quickOption", "numberOfDaysAgo"),
            ],
            &["30"],
        );
        assert_eq!(
            engine_filters_of(&fields, &[]),
            [
                json!({"key": "updatedAt", "condition": "less", "quickOption": "numberOfDaysAgo", "value": 30})
            ]
        );
        // A date property too, and no day count yet = no filter.
        let rel = RelationDef {
            key: "due".into(),
            format: "date".into(),
            ..RelationDef::default()
        };
        let fields = view(
            &[
                ("key", "due"),
                ("condition", "greaterOrEqual"),
                ("quickOption", "numberOfDaysAgo"),
            ],
            &["7"],
        );
        assert_eq!(
            engine_filters_of(&fields, std::slice::from_ref(&rel)),
            [
                json!({"key": "due", "condition": "greaterOrEqual", "quickOption": "numberOfDaysAgo", "value": 7})
            ]
        );
        let blank = view(
            &[
                ("key", "due"),
                ("condition", "less"),
                ("quickOption", "numberOfDaysAgo"),
            ],
            &[],
        );
        assert!(engine_filters_of(&blank, &[rel]).is_empty());
    }

    /// `rules` as they are stored, and what the engine is asked.
    fn asked(rules: Json) -> Vec<Json> {
        fn stored(v: &Json) -> Json {
            match v {
                Json::String(s) => json!({ "stringValue": s }),
                Json::Array(a) => json!({ "valuesValue": { "items": a.iter().map(stored).collect::<Vec<_>>() } }),
                Json::Object(o) => {
                    let entries: serde_json::Map<_, _> = o.iter().map(|(k, v)| (k.clone(), stored(v))).collect();
                    json!({ "mapValue": { "entries": entries } })
                }
                _ => Json::Null,
            }
        }
        let rel = |key: &str, format: &str| RelationDef { key: key.into(), format: format.into(), ..Default::default() };
        let mut fields = Fields::new();
        fields.insert("viewFilters".into(), serde_json::from_value(stored(&rules)).unwrap());
        fields.insert("setOf".into(), Value::values(vec![Value::string("note")]));
        engine_filters_of(&fields, &[rel("due", "date"), rel("done", "checkbox"), rel("n", "number")])
    }

    /// What isn't finished is left out, and a group with nothing finished in it as a whole.
    #[test]
    fn groups_reach_the_engine_without_their_unfinished_rules() {
        let open = json!({ "key": "name", "condition": "like", "value": [] });
        let done = json!({ "key": "done", "condition": "equal", "value": [] });
        let rules = json!([
            { "operator": "or", "nested": [open, done, { "operator": "and", "nested": [
                { "key": "n", "condition": "greater", "value": ["5"] },
                { "key": "name", "condition": "like", "value": ["x"] }
            ] }] },
            { "operator": "and", "nested": [open, { "operator": "or", "nested": [] }] },
            { "key": "n", "condition": "equal", "value": [""] },
        ]);
        assert_eq!(
            asked(rules),
            [json!({ "operator": "or", "nested": [
                { "key": "done", "condition": "equal", "value": true },
                { "operator": "and", "nested": [
                    { "key": "n", "condition": "greater", "value": 5 },
                    { "key": "name", "condition": "like", "value": "x" }
                ] }
            ] })]
        );
    }

    /// "Is today" is finished as it is; a number of days or a date has to be chosen first.
    #[test]
    fn a_quick_option_needs_a_value_only_when_it_counts_or_names_a_day() {
        let due = |condition: &str, quick: &str, value: &[&str]| {
            asked(json!([{ "key": "due", "condition": condition, "quickOption": quick, "value": value }]))
        };
        let within = json!({ "key": "due", "condition": "in", "quickOption": "lastMonth" });
        assert_eq!(due("in", "lastMonth", &[]), [within]);
        assert!(due("equal", "exactDate", &[]).is_empty() && due("in", "", &[]).is_empty());
        let day = json!({ "key": "due", "condition": "equal", "quickOption": "exactDate", "value": 86_400_000 });
        assert_eq!(due("equal", "exactDate", &["86400000"]), [day]);
        assert_eq!(due("empty", "today", &[]), [json!({ "key": "due", "condition": "empty" })]);
    }
}
