//! What a column says under a table: a formula over the values of every record, as Anytype's.

use std::collections::HashSet;

use roostr_core::dates::show_date;
use roostr_core::{QueryRow, RelationDef, Value, repeat_of};

use crate::config::Formula;
use crate::query::find_rel;
use crate::rows::js_number_string;

/// Where a formula stands in the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Count,
    Percent,
    Math,
    Date,
}

impl Section {
    pub fn name(self) -> &'static str {
        match self {
            Self::Count => "Count",
            Self::Percent => "Percentage",
            Self::Math => "Math",
            Self::Date => "Date",
        }
    }
}

/// A formula as a property offers it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FormulaDef {
    pub formula: Formula,
    /// The menu row's label.
    pub name: &'static str,
    /// What stands before the result.
    pub short: &'static str,
    pub section: Section,
}

const fn f(formula: Formula, name: &'static str, short: &'static str, section: Section) -> FormulaDef {
    FormulaDef { formula, name, short, section }
}

const COMMON: &[FormulaDef] = &[
    f(Formula::Count, "Count", "Count", Section::Count),
    f(Formula::Values, "Count values", "Values", Section::Count),
    f(Formula::Distinct, "Count unique values", "Unique", Section::Count),
    f(Formula::Empty, "Count empty", "Empty", Section::Count),
    f(Formula::NotEmpty, "Count not empty", "Not empty", Section::Count),
    f(Formula::PercentEmpty, "Percentage empty", "Empty", Section::Percent),
    f(Formula::PercentNotEmpty, "Percentage not empty", "Not empty", Section::Percent),
];
const CHECKBOX: &[FormulaDef] = &[
    f(Formula::Count, "Count all", "Count", Section::Count),
    f(Formula::NotEmpty, "Count checked", "Checked", Section::Count),
    f(Formula::Empty, "Count unchecked", "Unchecked", Section::Count),
    f(Formula::PercentNotEmpty, "Percentage checked", "Not empty", Section::Percent),
    f(Formula::PercentEmpty, "Percentage unchecked", "Empty", Section::Percent),
];
const NUMBER: &[FormulaDef] = &[
    f(Formula::Sum, "Sum", "Sum", Section::Math),
    f(Formula::Average, "Average", "Average", Section::Math),
    f(Formula::Median, "Median", "Median", Section::Math),
    f(Formula::Min, "Minimum", "Minimum", Section::Math),
    f(Formula::Max, "Maximum", "Maximum", Section::Math),
    f(Formula::Range, "Range", "Range", Section::Math),
];
const DATE: &[FormulaDef] = &[
    f(Formula::Min, "Earliest date", "Earliest", Section::Date),
    f(Formula::Max, "Latest date", "Latest", Section::Date),
    f(Formula::Range, "Date range", "Range", Section::Date),
];

/// How the values of column `key` are read: its property's format, and the built-in columns'.
fn format_of<'a>(relations: &'a [RelationDef], key: &str) -> &'a str {
    match key {
        "name" | "type" => "shorttext",
        "createdAt" | "updatedAt" => "date",
        "repeat" | "serving" => "",
        _ => find_rel(relations, key).map_or("shorttext", |r| r.format.as_str()),
    }
}

/// The formulas column `key` offers, by section; "None" is the menu's to add.
pub fn formulas_for(relations: &[RelationDef], key: &str) -> Vec<FormulaDef> {
    let (own, more): (&[FormulaDef], &[FormulaDef]) = match format_of(relations, key) {
        "checkbox" => (CHECKBOX, &[]),
        "number" => (COMMON, NUMBER),
        "date" => (COMMON, DATE),
        _ => (COMMON, &[]),
    };
    // Several values in one record: only then can they be counted as one.
    let many = find_rel(relations, key)
        .is_some_and(|r| matches!(r.format.as_str(), "tag" | "object") && r.max_count != 1);
    let offers = |f: &&FormulaDef| match (key, f.formula) {
        // Who serves a record is worked out for the rows on screen.
        ("serving", formula) => formula == Formula::Count,
        // A rule is there or isn't.
        ("repeat", Formula::Distinct) | (_, Formula::Values) if !many => false,
        // Every record has these.
        ("type" | "createdAt" | "creator", formula) => !matches!(
            formula,
            Formula::Empty | Formula::NotEmpty | Formula::PercentEmpty | Formula::PercentNotEmpty
        ),
        _ => true,
    };
    own.iter().chain(more).filter(offers).copied().collect()
}

/// The definition of the formula column `key` has, none when it has none (or can't have it).
pub fn formula_of(relations: &[RelationDef], key: &str, formula: Formula) -> Option<FormulaDef> {
    formulas_for(relations, key).into_iter().find(|f| f.formula == formula)
}

/// What a formula came to.
#[derive(Clone, Debug, PartialEq)]
pub enum Total {
    /// No value to say anything of.
    Nothing,
    Number(f64),
    Percent(f64),
    /// A moment, in ms.
    Date(i64),
    /// The time between two, in ms.
    Span(i64),
}

impl Total {
    pub fn text(&self) -> String {
        match self {
            Self::Nothing => String::new(),
            Self::Number(n) => number(*n),
            Self::Percent(n) => format!("{}%", number(*n)),
            Self::Date(ms) => show_date(*ms),
            Self::Span(ms) => span(*ms),
        }
    }
}

/// To three places, the thousands of a long one apart: `1 234 567.5`.
fn number(n: f64) -> String {
    let text = js_number_string((n * 1000.).round() / 1000.);
    if text.len() < 6 {
        return text;
    }
    let (whole, rest) = text.split_once('.').map_or((text.as_str(), None), |(w, r)| (w, Some(r)));
    let (sign, digits) = whole.strip_prefix('-').map_or(("", whole), |d| ("-", d));
    let mut out = sign.to_owned();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(' ');
        }
        out.push(digit);
    }
    if let Some(rest) = rest {
        out.push('.');
        out.push_str(rest);
    }
    out
}

/// In the largest unit it fills.
fn span(ms: i64) -> String {
    let s = ms / 1000;
    let units = [(365 * 86_400, "y"), (86_400, "d"), (3_600, "h"), (60, "min"), (1, "s")];
    let unit = units.iter().find(|(length, _)| s >= *length);
    unit.map(|(length, sign)| format!("{}{sign}", s / length)).unwrap_or_default()
}

/// A cell's value, as formulas take it.
struct Cell<'a> {
    row: &'a QueryRow,
    key: &'a str,
    format: &'a str,
}

impl Cell<'_> {
    fn value(&self) -> Option<&Value> {
        self.row.fields.get(self.key)
    }

    /// Its number, a date's in ms.
    fn number(&self) -> Option<f64> {
        match self.key {
            "createdAt" => Some(self.row.created_at as f64),
            "updatedAt" => Some(self.row.updated_at as f64),
            _ => self.value()?.as_number(),
        }
    }

    /// Its values, each as text.
    fn items(&self) -> Vec<String> {
        match (self.key, self.format) {
            ("type", _) => return vec![self.row.type_key.clone()],
            (_, "date") => return self.number().filter(|n| *n != 0.).map(|n| show_date(n as i64)).into_iter().collect(),
            _ => {}
        }
        let Some(value) = self.value() else { return Vec::new() };
        let listed = value.list_value.iter().flat_map(|l| l.values.iter().cloned());
        let mut out: Vec<String> = value.link_ids().into_iter().chain(listed).collect();
        out.extend(value.as_number().filter(|n| *n != 0.).map(js_number_string));
        out
    }

    /// As the filter "is empty" has it: a number or a date of 0 was never given.
    fn is_empty(&self) -> bool {
        match (self.key, self.format) {
            ("repeat", _) => repeat_of(&self.row.fields).is_none(),
            (_, "checkbox") => self.value().and_then(|v| v.bool_value) != Some(true),
            ("name", _) => self.items().iter().all(|n| n.is_empty() || n == "Untitled"),
            _ => self.items().is_empty(),
        }
    }
}

/// What `formula` says of column `key` of `rows`, which are all the records there are.
pub fn total(formula: Formula, key: &str, relations: &[RelationDef], rows: &[QueryRow]) -> Total {
    let format = format_of(relations, key);
    let cells = || rows.iter().map(|row| Cell { row, key, format });
    let count = |empty: bool| cells().filter(|c| c.is_empty() == empty).count() as f64;
    let of_all = |n: f64| if rows.is_empty() { 0. } else { n / rows.len() as f64 };
    // A record without a number counts as 0 in a sum, an average and a median.
    let sum = || cells().filter_map(|c| c.number()).sum::<f64>();
    let given = || cells().filter_map(|c| c.number()).filter(|n| format != "date" || *n != 0.);
    let (min, max) = (|| given().reduce(f64::min), || given().reduce(f64::max));
    let one = |n: Option<f64>| match n {
        None => Total::Nothing,
        Some(n) if format == "date" => Total::Date(n as i64),
        Some(n) => Total::Number(n),
    };
    match formula {
        Formula::None => Total::Nothing,
        Formula::Count => Total::Number(rows.len() as f64),
        Formula::Values => {
            let sets: HashSet<Vec<String>> = cells()
                .map(|c| {
                    let mut items = c.items();
                    items.sort();
                    items.dedup();
                    items
                })
                .filter(|items| !items.is_empty())
                .collect();
            Total::Number(sets.len() as f64)
        }
        Formula::Distinct => {
            let all: HashSet<String> = cells().filter(|c| !c.is_empty()).flat_map(|c| c.items()).collect();
            Total::Number(all.len() as f64)
        }
        Formula::Empty => Total::Number(count(true)),
        Formula::NotEmpty => Total::Number(count(false)),
        Formula::PercentEmpty => Total::Percent(of_all(count(true)) * 100.),
        Formula::PercentNotEmpty => Total::Percent(of_all(count(false)) * 100.),
        Formula::Sum => Total::Number(sum()),
        Formula::Average => Total::Number(of_all(sum())),
        Formula::Median => {
            let mut all: Vec<f64> = cells().map(|c| c.number().unwrap_or(0.)).collect();
            all.sort_by(f64::total_cmp);
            let half = all.len() / 2;
            match all.len() {
                0 => Total::Nothing,
                n if n % 2 == 1 => Total::Number(all[half]),
                _ => Total::Number((all[half - 1] + all[half]) / 2.),
            }
        }
        Formula::Min => one(min()),
        Formula::Max => one(max()),
        Formula::Range => match (min(), max()) {
            (Some(min), Some(max)) if format == "date" => Total::Span((max - min) as i64),
            (Some(min), Some(max)) => Total::Number(max - min),
            _ => Total::Nothing,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relations() -> Vec<RelationDef> {
        let rel = |key: &str, format: &str| RelationDef { key: key.into(), format: format.into(), ..Default::default() };
        let status = RelationDef { max_count: 1, ..rel("stage", "status") };
        vec![rel("n", "number"), rel("due", "date"), rel("done", "checkbox"), rel("tags", "tag"), status, rel("note", "longtext")]
    }

    /// `None` is a record without the property.
    fn totals(key: &str, values: Vec<Option<Value>>) -> impl Fn(Formula) -> String {
        let row = |v: Option<Value>| QueryRow { fields: v.map(|v| (key.to_owned(), v)).into_iter().collect(), ..QueryRow::default() };
        let rows: Vec<QueryRow> = values.into_iter().map(row).collect();
        let key = key.to_owned();
        move |formula| total(formula, &key, &relations(), &rows).text()
    }

    #[test]
    fn numbers() {
        let of = totals("n", vec![Some(Value::int(4)), Some(Value::float(1.5)), None, Some(Value::int(4))]);
        assert_eq!([of(Formula::Count), of(Formula::Distinct), of(Formula::Empty), of(Formula::NotEmpty)], ["4", "2", "1", "3"]);
        assert_eq!([of(Formula::PercentEmpty), of(Formula::PercentNotEmpty)], ["25%", "75%"]);
        assert_eq!([of(Formula::Sum), of(Formula::Average), of(Formula::Median)], ["9.5", "2.375", "2.75"]);
        assert_eq!([of(Formula::Min), of(Formula::Max), of(Formula::Range)], ["1.5", "4", "2.5"]);
        let none = totals("n", vec![]);
        assert_eq!([none(Formula::Min), none(Formula::Median), none(Formula::Average), none(Formula::PercentEmpty)], ["", "", "0", "0%"]);
        assert_eq!(totals("n", vec![Some(Value::int(0)), Some(Value::int(3))])(Formula::Min), "0");
    }

    #[test]
    fn long_numbers_are_read_in_threes() {
        assert_eq!([number(1234567.5), number(-123456.), number(12345.), number(1. / 3.)], ["1 234 567.5", "-123 456", "12345", "0.333"]);
    }

    #[test]
    fn dates() {
        let day = 86_400_000;
        // Noon of three days, two on the same one, and one cleared.
        let at = |d: i64, h: i64| Some(Value::int(1_700_000_000_000 / day * day + d * day + h * 3_600_000));
        let of = totals("due", vec![at(0, 18), at(3, 18), at(3, 18), Some(Value::int(0)), None]);
        assert_eq!([of(Formula::Distinct), of(Formula::Empty), of(Formula::Range)], ["2", "2", "3d"]);
        assert_eq!(of(Formula::Min), show_date(at(0, 18).unwrap().int_value.unwrap()));
        assert_eq!(totals("due", vec![None])(Formula::Range), "");
        assert_eq!([span(400 * day), span(7_200_000), span(0)], ["1y", "2h", ""]);
    }

    #[test]
    fn lists_boxes_and_text() {
        let tags = |t: &[&str]| Some(Value::values(t.iter().map(|t| Value::string(*t)).collect()));
        let of = totals("tags", vec![tags(&["a", "b"]), tags(&["b", "a"]), tags(&["b"]), tags(&[]), None]);
        assert_eq!([of(Formula::Values), of(Formula::Distinct), of(Formula::Empty)], ["2", "2", "2"]);
        let of = totals("done", vec![Some(Value::bool(true)), Some(Value::bool(false)), None, None]);
        assert_eq!([of(Formula::NotEmpty), of(Formula::PercentNotEmpty), of(Formula::Empty)], ["1", "25%", "3"]);
        let of = totals("note", vec![Some(Value::string("x")), Some(Value::string("")), Some(Value::string("x"))]);
        assert_eq!([of(Formula::Distinct), of(Formula::NotEmpty)], ["1", "2"]);
        let of = totals("name", vec![Some(Value::string("Untitled")), Some(Value::string("Plan"))]);
        assert_eq!(of(Formula::Empty), "1");
    }

    /// As Anytype's `formulaByType`.
    #[test]
    fn each_kind_of_property_offers_its_own() {
        let count = |key: &str| formulas_for(&relations(), key).len();
        assert_eq!([count("note"), count("tags"), count("stage")], [6, 7, 6], "values are counted where there are several");
        assert_eq!([count("n"), count("due"), count("done")], [12, 9, 5]);
        assert_eq!([count("type"), count("createdAt"), count("serving")], [2, 5, 1]);
        assert_eq!(formula_of(&relations(), "due", Formula::Max).map(|f| f.short), Some("Latest"));
        assert_eq!(formula_of(&relations(), "note", Formula::Sum), None);
    }
}
