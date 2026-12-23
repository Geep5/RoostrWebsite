//! What a saved view's filters say about anything made inside it
//! (`src/lib/view-seeds.ts`): every equal / in / allIn filter on a property
//! becomes that property's value, so a record born in a filtered view
//! satisfies the view.

use chrono::{DateTime, Months, TimeDelta, Utc};

use crate::types::{Fields, RelationDef, Value};
use crate::views;

/// `Number(s) || 0`-style parse: blank, junk or zero → `None`.
fn number(s: &str) -> Option<f64> {
    let t = s.trim();
    let n = if t.is_empty() {
        0.
    } else {
        t.parse::<f64>().ok()?
    };
    (n != 0. && n.is_finite()).then_some(n)
}

/// A moment in the days `quick` names (`value`: how many, or the date itself).
fn moment(quick: &str, value: Option<&str>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let days = |n: i64| now.checked_add_signed(TimeDelta::try_days(n)?);
    let counted = || value.and_then(number).map_or(0, |n| n as i64);
    match quick {
        "today" | "currentWeek" | "currentMonth" | "currentYear" => Some(now),
        "yesterday" => days(-1),
        "tomorrow" => days(1),
        "lastWeek" => days(-7),
        "nextWeek" => days(7),
        "lastMonth" => now.checked_sub_months(Months::new(1)),
        "nextMonth" => now.checked_add_months(Months::new(1)),
        "lastYear" => now.checked_sub_months(Months::new(12)),
        "nextYear" => now.checked_add_months(Months::new(12)),
        "numberOfDaysAgo" => value.and_then(|_| days(-counted())),
        "numberOfDaysNow" => value.and_then(|_| days(counted())),
        // A date; one that isn't is now.
        _ => value.map(|v| number(v).and_then(|n| DateTime::from_timestamp_millis(n as i64)).unwrap_or(now)),
    }
}

/// The fields the view (its `viewFilters`) gives a new object. What is in an "or" group asks
/// nothing of it.
pub fn seeds_from_view(view_fields: &Fields, relations: &[RelationDef]) -> Fields {
    seeds_at(view_fields, relations, Utc::now())
}

fn seeds_at(view_fields: &Fields, relations: &[RelationDef], now: DateTime<Utc>) -> Fields {
    let mut fields = Fields::new();
    for e in views::rules(view_fields, true) {
        let text = |key: &str| e.get(key).and_then(Value::as_str).unwrap_or("");
        let key = text("key");
        let condition = e
            .get("condition")
            .and_then(Value::as_str)
            .unwrap_or("equal");
        let values: Vec<&str> = e
            .get("value")
            .map(|v| v.items())
            .unwrap_or_default()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let Some(rel) = relations.iter().find(|r| r.key == key) else {
            continue;
        };
        let ordered = matches!(condition, "greaterOrEqual" | "lessOrEqual") && matches!(rel.format.as_str(), "number" | "date");
        if !ordered && !matches!(condition, "equal" | "in" | "allIn") {
            continue;
        }
        if rel.format == "checkbox" {
            // Equal means "checked" unless an explicit first value says otherwise.
            fields.insert(
                key.to_string(),
                Value::bool(values.first().is_none_or(|v| *v != "false")),
            );
            continue;
        }
        if rel.format == "date" {
            if let Some(at) = moment(text("quickOption"), values.first().copied(), now) {
                fields.insert(key.to_string(), Value::int(at.timestamp_millis()));
            }
            continue;
        }
        let Some(first) = values.first() else {
            continue;
        };
        let value = match rel.format.as_str() {
            "tag" | "status" => Value::values(values.iter().map(|v| Value::string(*v)).collect()),
            "number" => Value::float(number(first).unwrap_or(0.)),
            _ => Value::string(*first),
        };
        fields.insert(key.to_string(), value);
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeds(rules: &[(&str, &str, &str, &[&str])], now: &str) -> Fields {
        let rule = |(key, condition, quick, value): &(&str, &str, &str, &[&str])| {
            let mut e = Fields::new();
            e.insert("key".into(), Value::string(*key));
            e.insert("condition".into(), Value::string(*condition));
            e.insert("quickOption".into(), Value::string(*quick));
            e.insert("value".into(), Value::values(value.iter().map(|v| Value::string(*v)).collect()));
            Value::map(e)
        };
        let rel = |key: &str, format: &str| RelationDef { key: key.into(), format: format.into(), ..Default::default() };
        let view = Fields::from([("viewFilters".to_owned(), Value::values(rules.iter().map(rule).collect()))]);
        seeds_at(&view, &[rel("due", "date"), rel("n", "number"), rel("name", "shorttext")], now.parse().unwrap())
    }

    #[test]
    fn a_record_made_in_a_dated_view_is_in_it() {
        let due = |condition: &str, quick: &str, value: &[&str]| {
            let made = seeds(&[("due", condition, quick, value)], "2024-03-31T12:00:00Z");
            made.get("due").and_then(Value::as_int).and_then(DateTime::from_timestamp_millis).map(|d| d.date_naive().to_string())
        };
        assert_eq!(due("equal", "tomorrow", &[]).as_deref(), Some("2024-04-01"));
        assert_eq!(due("in", "lastMonth", &[]).as_deref(), Some("2024-02-29"));
        assert_eq!(due("greaterOrEqual", "numberOfDaysAgo", &["7"]).as_deref(), Some("2024-03-24"));
        assert_eq!(due("equal", "numberOfDaysAgo", &[]), None, "how many isn't said yet");
        assert_eq!(due("less", "today", &[]), None);
        assert_eq!(due("equal", "", &["86400000"]).as_deref(), Some("1970-01-02"));
    }

    #[test]
    fn a_bound_is_a_value_of_numbers_only() {
        let made = seeds(&[("n", "greaterOrEqual", "", &["5"]), ("name", "lessOrEqual", "", &["x"])], "2024-03-31T12:00:00Z");
        assert_eq!(made, Fields::from([("n".to_owned(), Value::float(5.))]));
    }
}
