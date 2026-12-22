//! Records as cards: a board's columns, a calendar's days.

use roostr_core::{QueryRow, RelationDef, Value};

/// A board's column: the cards that hold one value.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Option text, "true"/"false" for checkbox, "" for none.
    pub id: String,
    pub name: String,
    pub color: String,
}

pub fn columns(rel: &RelationDef) -> Vec<Column> {
    if rel.format == "checkbox" {
        return vec![
            Column {
                id: "false".into(),
                name: "Not done".into(),
                color: String::new(),
            },
            Column {
                id: "true".into(),
                name: "Done".into(),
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
        name: format!(
            "No {}",
            if rel.name.is_empty() {
                &rel.key
            } else {
                &rel.name
            }
        ),
        color: String::new(),
    });
    out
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
    let one = |v: &str| Value::values(vec![Value::string(v)]);
    Some(match rel.format.as_str() {
        "checkbox" => Some(Value::bool(to == "true")),
        "status" => (!to.is_empty()).then(|| one(to)),
        _ => {
            // Several values: the others stay.
            let mut kept: Vec<String> = values_of(rel, row).into_iter().filter(|v| v != from).collect();
            if !to.is_empty() && !kept.iter().any(|v| v == to) {
                kept.push(to.to_string());
            }
            (!kept.is_empty()).then(|| Value::values(kept.into_iter().map(Value::string).collect()))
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
}
