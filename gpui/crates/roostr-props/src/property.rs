//! A property's own page: the objects that have a value for it, and deleting it with them.

use anyhow::Result;
use roostr_core::relations::space_filter;
use roostr_core::{QueryRow, RelationDef, State, Value, api};
use roostr_rt::Task;
use serde_json::json;

use crate::rows::{date_label, number_text, plain_text};

/// What a property's own text field says while it is empty.
pub const DEFINITION_HINT: &str = "What is this property for? Agents read this.";

/// The objects of `space` that have a value for the property `key`, the last changed first.
pub fn holders(key: &str, space: &str, s: &State) -> Task<Result<Vec<QueryRow>>> {
    holding(key, "notEmpty", space, s)
}

fn holding(key: &str, condition: &str, space: &str, s: &State) -> Task<Result<Vec<QueryRow>>> {
    let rows = s.store.query_all(
        json!({ "filters": [{ "key": key, "condition": condition }, space_filter(space, &s.store)] }),
    );
    s.rt.spawn(async move |_| {
        let mut rows = rows.await?;
        rows.retain(|r| r.type_key != "relation" && r.type_key != "type");
        rows.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
        Ok(rows)
    })
}

/// The space a property's values are in: its own, else the first.
fn home(rel: &RelationDef, s: &State) -> String {
    let own = rel.space.clone().filter(|s| !s.is_empty());
    own.or_else(|| Some(s.store.channels.first()?.id.clone())).unwrap_or_default()
}

/// How many objects lose a value when `rel` is deleted.
pub fn uses(rel: &RelationDef, s: &State) -> Task<Result<usize>> {
    let rows = holding(&rel.key, "exists", &home(rel, s), s);
    s.rt.spawn(async move |_| Ok(rows.await?.len()))
}

/// What deleting does, `uses` once they are counted.
pub fn delete_warning(uses: Option<usize>) -> String {
    let from = match uses {
        None => "every object".to_string(),
        Some(1) => "1 object".to_string(),
        Some(n) => format!("{n} objects"),
    };
    format!(
        "This deletes the property and removes its value from {from} — on every device, forever. This cannot be undone."
    )
}

/// Takes `rel`'s value off every object of its space that has one, then deletes it for good.
pub fn delete(rel: RelationDef, s: &State) -> Task<Result<()>> {
    let space = home(&rel, s);
    s.rt.spawn(async move |cx| {
        let rows = cx.update(|s| holding(&rel.key, "exists", &space, s)).await?;
        for row in rows {
            cx.update(|s| api::note::delete_field(&row.id, &rel.key, s)).await?;
        }
        cx.update(|s| api::note::vanish(std::slice::from_ref(&rel.id), s)).await?;
        cx.update(|s| s.store.refresh_all());
        Ok(())
    })
}

/// A value on one line, in its property's format. Options and links are drawn, not said.
pub fn value_line(v: Option<&Value>, format: &str) -> String {
    let Some(v) = v else { return String::new() };
    if format == "repeat" {
        return String::new();
    }
    match (v.bool_value, v.int_value, v.float_value) {
        (Some(on), ..) => if on { "☑" } else { "☐" }.into(),
        (_, Some(0), _) if format == "date" => String::new(),
        (_, Some(n), _) if format == "date" => date_label(n),
        (.., Some(n)) => number_text(n),
        _ => plain_text(Some(v)).split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_reads_as_its_format() {
        assert_eq!(value_line(None, "shorttext"), "");
        assert_eq!(value_line(Some(&Value::string("a\n b")), "longtext"), "a b");
        assert_eq!(value_line(Some(&Value::string("x")), "repeat"), "");
        assert_eq!(value_line(Some(&Value::float(2.5)), "number"), "2.5");
        assert_eq!(value_line(Some(&Value::bool(true)), "checkbox"), "☑");
        assert_eq!(value_line(Some(&Value::int(0)), "date"), "");
        assert_eq!(value_line(Some(&Value::int(7)), "number"), "7");
    }

    #[test]
    fn the_warning_counts() {
        assert!(delete_warning(Some(1)).contains("from 1 object —"));
        assert!(delete_warning(Some(3)).contains("from 3 objects —"));
    }
}
