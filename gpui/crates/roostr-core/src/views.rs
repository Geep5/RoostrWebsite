//! How an object (a query, a collection, a type) stores its views.
//!
//! The first view's settings are the object's own fields ([`SETTINGS`]), where the harness, the
//! sidebar and older apps read them. `views` lists every view in order as maps of `id`, `name`
//! and, from the second on, that view's settings under the same names. An object without it has
//! one view. `roostr-views` parses and writes them; this is what the rest needs to know.

use crate::types::{Fields, Value};

/// The field that lists the views.
pub const VIEWS: &str = "views";

/// What a view can set: fields of the object for its first view, entries of its map for the rest.
pub const SETTINGS: &[&str] = &[
    "viewType",
    "viewFilters",
    "viewSorts",
    "viewRelations",
    "viewGroupKey",
    "viewDateKey",
    "viewEndKey",
    "viewCover",
    "viewCoverFit",
    "viewCardSize",
    "viewListSize",
    "viewHideIcon",
    "viewWrap",
    "viewGroupColors",
    "viewGroups",
    "viewCardOrder",
    "viewPageLimit",
    "viewDefaultType",
    "viewDefaultTemplate",
];

/// Whether `value` is a list of views: a property a person named "Views" has the same key.
pub fn is_list(value: Option<&Value>) -> bool {
    value.is_some_and(|v| v.items().iter().any(|i| i.entries().is_some()))
}

/// The settings of every view of the object with `fields`, the first view's first.
pub fn each(fields: &Fields) -> impl Iterator<Item = &Fields> {
    let listed = fields.get(VIEWS).map(Value::items).unwrap_or_default();
    let others = listed.iter().filter_map(Value::entries).skip(1);
    std::iter::once(fields).chain(others)
}

fn text<'a>(rule: &'a Fields, key: &str) -> &'a str {
    rule.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A stored rule that is a group of others: joined by "or", else by "and".
pub fn group(rule: &Fields) -> Option<(bool, &[Value])> {
    let any = text(rule, "operator") == "or";
    let nested = rule.get("nested").map(Value::items);
    match nested {
        Some(nested) => Some((any, nested)),
        None => (!text(rule, "operator").is_empty()).then_some((any, &[])),
    }
}

/// The filter rules of a view's `settings`, those of its groups in their place; `required` leaves
/// out what is in an "or" group, which a record can do without.
pub fn rules(settings: &Fields, required: bool) -> Vec<&Fields> {
    fn walk<'a>(items: &'a [Value], required: bool, out: &mut Vec<&'a Fields>) {
        for rule in items.iter().filter_map(Value::entries) {
            match group(rule) {
                Some((true, _)) if required => {}
                Some((_, nested)) => walk(nested, required, out),
                None => out.push(rule),
            }
        }
    }
    let mut out = Vec::new();
    walk(settings.get("viewFilters").map(Value::items).unwrap_or_default(), required, &mut out);
    out
}

/// Whether a view with `settings` filters, sorts, groups or places its records by property `key`.
pub fn uses(settings: &Fields, key: &str) -> bool {
    let sorts = settings.get("viewSorts").map(Value::items).unwrap_or_default();
    rules(settings, false)
        .into_iter()
        .chain(sorts.iter().filter_map(Value::entries))
        .any(|rule| text(rule, "key") == key)
        || ["viewGroupKey", "viewDateKey", "viewEndKey", "viewCover"].iter().any(|k| text(settings, k) == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_property_any_view_uses_is_used() {
        let fields: Fields = serde_json::from_value(serde_json::json!({
            "viewGroupKey": { "stringValue": "stage" },
            "views": { "valuesValue": { "items": [
                { "mapValue": { "entries": { "id": { "stringValue": "main" } } } },
                { "mapValue": { "entries": {
                    "id": { "stringValue": "b" },
                    "viewFilters": { "valuesValue": { "items": [{ "mapValue": { "entries": {
                        "operator": { "stringValue": "or" },
                        "nested": { "valuesValue": { "items": [
                            { "mapValue": { "entries": { "key": { "stringValue": "due" } } } }
                        ] } }
                    } } }] } }
                } } }
            ] } }
        }))
        .unwrap();
        let used = |key: &str| each(&fields).any(|v| uses(v, key));
        assert!(used("stage") && used("due") && !used("owner"));
        assert_eq!(each(&fields).count(), 2);
        assert!(is_list(fields.get(VIEWS)));
        assert!(!is_list(Some(&Value::int(1200))), "how often a video was watched");
        let second = each(&fields).nth(1).unwrap();
        assert!(rules(second, true).is_empty(), "either side of an or will do");
    }
}
