//! The view configuration a query / collection / type object carries
//! (`viewFilters`, `viewSorts`, `viewRelations`, `viewType`, `viewGroupKey`,
//! `viewDateKey`), a view's other settings in [`crate::view`], and the conditions a
//! property can be filtered by.

use std::collections::HashMap;

use roostr_core::filters::{engine_rule, quick_needs_value};
use roostr_core::{Fields, RelationDef, Value, views};

/// An enum stored by a word: `ALL` its values in the order they are offered, `id` the word, and
/// `of` the value of a word; the first one for a word it doesn't know.
macro_rules! stored {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $value:ident = $id:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub enum $name {
            #[default]
            $($(#[$vdoc])* $value),+
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$value),+];

            pub fn id(self) -> &'static str {
                match self {
                    $(Self::$value => $id),+
                }
            }

            pub fn of(id: &str) -> Self {
                Self::ALL.iter().copied().find(|v| v.id() == id).unwrap_or_default()
            }
        }
    };
}
pub(crate) use stored;

stored! {
    /// How the rules of a group are joined.
    Operator { And = "and", Or = "or" }
}

/// One stored filter: a rule about the property `key`, or with an `operator` a group of the
/// `nested` ones. Values are always strings. `quick_option` is the engine's range of days a
/// date is compared with ([`quick_options`]); empty for any other property.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilterRule {
    pub key: String,
    pub condition: String,
    pub quick_option: String,
    pub value: Vec<String>,
    pub operator: Option<Operator>,
    pub nested: Vec<FilterRule>,
}

/// One stored sort rule (`SortRule`).
#[derive(Clone, Debug, PartialEq)]
pub struct SortRule {
    pub key: String,
    pub desc: bool,
    /// Where empty values sort: "start" | "end".
    pub empty_start: bool,
}

impl SortRule {
    pub fn type_str(&self) -> &'static str {
        if self.desc { "desc" } else { "asc" }
    }
}

stored! {
    /// What a column says of all its values; [`crate::total`] works it out.
    Formula {
        None = "",
        Count = "count",
        /// Different values; several of one record count as one.
        Values = "values",
        Distinct = "distinct",
        Empty = "empty",
        NotEmpty = "notEmpty",
        PercentEmpty = "percentEmpty",
        PercentNotEmpty = "percentNotEmpty",
        Sum = "sum",
        Average = "average",
        Median = "median",
        Min = "min",
        Max = "max",
        Range = "range",
    }
}

stored! {
    Align { Left = "left", Center = "center", Right = "right" }
}

/// A property as a view shows it (Anytype viewRelation).
#[derive(Clone, Debug, PartialEq)]
pub struct Col {
    pub key: String,
    /// 0 for the Name column's own share ([`name_column`]).
    pub width: f32,
    /// A hidden one keeps its place and the rest of its settings.
    pub visible: bool,
    pub formula: Formula,
    pub align: Align,
}

impl Col {
    /// `key` shown at the usual width.
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into(), width: DEFAULT_WIDTH, visible: true, formula: Formula::None, align: Align::Left }
    }
}

pub const DEFAULT_WIDTH: f32 = 150.;
pub const MIN_WIDTH: f32 = 60.;
/// Name's share when it has no width of its own.
pub const NAME_MIN_WIDTH: f32 = 180.;
/// Anytype default grid columns for a fresh view.
const DEFAULT_COLUMNS: &[&str] = &["type", "updatedAt"];

fn str_items(v: Option<&Value>) -> Vec<String> {
    v.map(|v| {
        v.items()
            .iter()
            .filter_map(|i| i.string_value.clone())
            .collect()
    })
    .unwrap_or_default()
}

fn entry_str<'a>(e: &'a Fields, key: &str) -> Option<&'a str> {
    e.get(key).and_then(Value::as_str)
}

pub fn parse_filters(fields: &Fields) -> Vec<FilterRule> {
    let Some(v) = fields.get("viewFilters") else {
        return Vec::new();
    };
    v.items()
        .iter()
        .filter_map(Value::entries)
        .map(parse_rule)
        .collect()
}

fn parse_rule(e: &Fields) -> FilterRule {
    if let Some((any, nested)) = views::group(e) {
        let nested = nested.iter().filter_map(Value::entries).map(parse_rule).collect();
        return FilterRule::group(if any { Operator::Or } else { Operator::And }, nested);
    }
    FilterRule {
        key: entry_str(e, "key").unwrap_or("").to_string(),
        condition: entry_str(e, "condition").unwrap_or("equal").to_string(),
        quick_option: entry_str(e, "quickOption").unwrap_or("").to_string(),
        value: str_items(e.get("value")),
        ..FilterRule::default()
    }
}

pub fn parse_sorts(fields: &Fields) -> Vec<SortRule> {
    let Some(v) = fields.get("viewSorts") else {
        return Vec::new();
    };
    v.items()
        .iter()
        .filter_map(Value::entries)
        .map(|e| SortRule {
            key: entry_str(e, "key").unwrap_or("").to_string(),
            desc: entry_str(e, "type") == Some("desc"),
            empty_start: entry_str(e, "empty") == Some("start"),
        })
        .collect()
}

/// The object page's `viewSorts` (keyed rules only), as the views take them.
pub fn view_sorts(fields: &Fields) -> Vec<SortRule> {
    parse_sorts(fields)
        .into_iter()
        .filter(|s| !s.key.is_empty())
        .collect()
}

pub fn filters_value(rules: &[FilterRule]) -> Value {
    Value::values(rules.iter().map(|f| Value::map(rule_fields(f))).collect())
}

fn rule_fields(f: &FilterRule) -> Fields {
    let mut e = Fields::new();
    // A group has no `key`: what knows no groups passes over it.
    if let Some(operator) = f.operator {
        e.insert("operator".into(), Value::string(operator.id()));
        e.insert("nested".into(), filters_value(&f.nested));
        return e;
    }
    e.insert("key".into(), Value::string(&f.key));
    e.insert("condition".into(), Value::string(&f.condition));
    if !f.quick_option.is_empty() {
        e.insert("quickOption".into(), Value::string(&f.quick_option));
    }
    e.insert(
        "value".into(),
        Value::values(f.value.iter().map(Value::string).collect()),
    );
    e
}

pub fn sorts_value(rules: &[SortRule]) -> Value {
    Value::values(
        rules
            .iter()
            .map(|s| {
                let mut e = Fields::new();
                e.insert("key".into(), Value::string(&s.key));
                e.insert("type".into(), Value::string(s.type_str()));
                e.insert(
                    "empty".into(),
                    Value::string(if s.empty_start { "start" } else { "end" }),
                );
                Value::map(e)
            })
            .collect(),
    )
}

/// Every column of the view in order, the hidden ones too ([`Col::visible`]); without any,
/// a fresh table's. Name is [`name_column`].
pub fn all_columns(fields: &Fields) -> Vec<Col> {
    let stored = fields.get("viewRelations").map(Value::items).unwrap_or_default();
    let out: Vec<Col> = stored.iter().filter_map(parse_col).filter(|c| c.key != "name").collect();
    if out.is_empty() {
        return DEFAULT_COLUMNS.iter().map(|k| Col::new(*k)).collect();
    }
    out
}

/// A hidden column is stored as `hidden` instead of `key`: what knows nothing of hidden columns
/// (the harness, an older app) passes over it.
fn parse_col(item: &Value) -> Option<Col> {
    if let Some(key) = item.as_str() {
        return Some(Col::new(key));
    }
    let e = item.entries()?;
    let shown = entry_str(e, "key").filter(|k| !k.is_empty());
    let key = shown.or_else(|| entry_str(e, "hidden").filter(|k| !k.is_empty()))?;
    let width = e.get("width").and_then(|w| w.int_value);
    Some(Col {
        key: key.to_string(),
        width: width.map_or(if key == "name" { 0. } else { DEFAULT_WIDTH }, |w| w as f32),
        visible: shown.is_some(),
        formula: Formula::of(entry_str(e, "formula").unwrap_or("")),
        align: Align::of(entry_str(e, "align").unwrap_or("")),
    })
}

/// The columns shown (`viewRelations`), defaults for a fresh view.
pub fn stored_columns(fields: &Fields) -> Vec<Col> {
    all_columns(fields).into_iter().filter(|c| c.visible).collect()
}

/// The Name column, which always comes first: its width (0: its own share), whether a card says
/// it (a table always does), its formula and side.
pub fn name_column(fields: &Fields) -> Col {
    let stored = fields.get("viewRelations").map(Value::items).unwrap_or_default();
    let mut col = stored
        .iter()
        .filter(|i| i.entries().is_some())
        .filter_map(parse_col)
        .find(|c| c.key == "name")
        .unwrap_or_else(|| Col { width: 0., ..Col::new("name") });
    if col.width < MIN_WIDTH {
        col.width = 0.;
    }
    col
}

/// The Name column's persisted width; `None` = auto.
pub fn stored_name_width(fields: &Fields) -> Option<f32> {
    Some(name_column(fields).width).filter(|w| *w > 0.)
}

/// What a card says of its record, hidden properties too: only what was chosen for it, with no
/// usual columns (nor an old table's list of bare names).
pub fn card_columns(fields: &Fields) -> Vec<Col> {
    let stored = fields.get("viewRelations").map(Value::items).unwrap_or_default();
    let chosen = stored.iter().filter(|i| i.entries().is_some());
    chosen.filter_map(parse_col).filter(|c| c.key != "name").collect()
}

/// The visible relation keys a gallery card shows ([`card_columns`]).
pub fn visible_keys(fields: &Fields) -> Vec<String> {
    card_columns(fields).into_iter().filter(|c| c.visible).map(|c| c.key).collect()
}

/// `cols` and the Name column as `viewRelations`.
pub fn columns_value(cols: &[Col], name: &Col) -> Value {
    let item = |c: &Col| {
        let mut e = Fields::new();
        e.insert(if c.visible { "key" } else { "hidden" }.into(), Value::string(&c.key));
        if c.width > 0. {
            e.insert("width".into(), Value::int(c.width.round() as i64));
        }
        if c.formula != Formula::None {
            e.insert("formula".into(), Value::string(c.formula.id()));
        }
        if c.align != Align::Left {
            e.insert("align".into(), Value::string(c.align.id()));
        }
        Value::map(e)
    };
    let plain = Col { width: 0., ..Col::new("name") };
    let name = Some(name).filter(|n| **n != plain);
    Value::values(cols.iter().chain(name).map(item).collect())
}

/// `cols` with the visible ones in `order`, those it doesn't name after them; the hidden ones
/// stay where they are.
pub fn with_order(cols: Vec<Col>, order: &[String]) -> Vec<Col> {
    let slots: Vec<bool> = cols.iter().map(|c| c.visible).collect();
    let (mut shown, hidden): (Vec<Col>, Vec<Col>) = cols.into_iter().partition(|c| c.visible);
    shown.sort_by_key(|c| order.iter().position(|k| *k == c.key).unwrap_or(usize::MAX));
    let (mut shown, mut hidden) = (shown.into_iter(), hidden.into_iter());
    slots.into_iter().filter_map(|visible| if visible { shown.next() } else { hidden.next() }).collect()
}

/// `cols` with `key` shown or hidden; one the view doesn't have yet goes last.
pub fn with_shown(mut cols: Vec<Col>, key: &str, visible: bool) -> Vec<Col> {
    match cols.iter_mut().find(|c| c.key == key) {
        Some(col) => col.visible = visible,
        None => cols.push(Col { visible, ..Col::new(key) }),
    }
    cols
}

/// `setOf` source type keys: what a query shows. None: every kind of object.
pub fn sources(fields: &Fields) -> Vec<String> {
    let mut keys = str_items(fields.get("setOf"));
    keys.retain(|k| !k.is_empty());
    keys
}

/// `keys` as a query's `setOf`.
pub fn sources_value(keys: &[String]) -> Value {
    Value::values(keys.iter().map(Value::string).collect())
}

impl FilterRule {
    /// The rule asked of another property: its first condition there, with nothing chosen yet.
    pub fn of(relations: &[RelationDef], key: String) -> Self {
        let first = &conditions_for(relations, &key)[0];
        Self { condition: first.id.into(), quick_option: first.quick.into(), key, ..Self::default() }
    }

    pub fn group(operator: Operator, nested: Vec<Self>) -> Self {
        Self { operator: Some(operator), nested, ..Self::default() }
    }

    /// A new group, as Anytype makes one: by name, with nothing typed yet.
    pub fn fresh_group() -> Self {
        Self::group(Operator::And, vec![Self { key: "name".into(), condition: "like".into(), ..Self::default() }])
    }

    pub fn is_group(&self) -> bool {
        self.operator.is_some()
    }

    /// Whether it filters anything yet: a rule whose value isn't chosen doesn't, nor does a
    /// group of such rules.
    pub fn is_active(&self, relations: &[RelationDef]) -> bool {
        if self.key == "serving" {
            return self.value.iter().any(|v| !v.is_empty());
        }
        self.nested.iter().any(|f| f.is_active(relations)) || engine_rule(&rule_fields(self), relations).is_some()
    }
}

/// `collectionIds` members.
pub fn member_ids(fields: &Fields) -> Vec<String> {
    roostr_core::collection::members(fields)
}

pub fn field_or<'a>(fields: &'a Fields, key: &str, default: &'a str) -> &'a str {
    match fields.get(key).and_then(Value::as_str) {
        Some(s) if !s.is_empty() => s,
        _ => default,
    }
}

pub fn view_type(fields: &Fields) -> &str {
    field_or(fields, "viewType", "table")
}

pub fn group_key(fields: &Fields) -> &str {
    field_or(fields, "viewGroupKey", "")
}

pub fn date_key(fields: &Fields) -> &str {
    field_or(fields, "viewDateKey", "createdDate")
}

// ── Condition catalog per relation format ─────────────────────

#[derive(Debug, PartialEq)]
pub struct ConditionDef {
    pub id: &'static str,
    /// The quick option it starts with (`""` = none).
    pub quick: &'static str,
    /// The menu row's label in [`flat_conditions_for`].
    pub label: &'static str,
    /// The condition button's label once chosen there (the value follows it).
    pub chip: &'static str,
    /// Text after the value field there (`days ago`).
    pub unit: &'static str,
    /// Whether it compares with something; see [`needs_value`] for a rule.
    pub needs_value: bool,
    /// What Anytype calls it.
    pub name: &'static str,
    /// What Anytype's filter chip says before the value: `Due: Before today`, `Tag: urgent`.
    pub short: &'static str,
}

impl ConditionDef {
    /// Is this the condition `f` stores? A date stored without a quick option is a date chosen.
    pub fn matches(&self, f: &FilterRule) -> bool {
        self.id == f.condition
            && (self.quick == f.quick_option || (self.quick == EXACT_DATE && f.quick_option.is_empty()))
    }
}

const fn c(
    id: &'static str,
    label: &'static str,
    needs_value: bool,
    name: &'static str,
    short: &'static str,
) -> ConditionDef {
    ConditionDef {
        id,
        quick: "",
        label,
        chip: label,
        unit: "",
        needs_value,
        name,
        short,
    }
}

/// The engine's relative-date quick option: the value is a day count.
pub const DAYS_AGO: &str = "numberOfDaysAgo";
/// The quick option of a date chosen: the value is any moment of that (UTC) day, in ms.
pub const EXACT_DATE: &str = "exactDate";

/// A date's condition; `quick` is what it compares with until something else is chosen.
const fn d(id: &'static str, quick: &'static str, label: &'static str, name: &'static str, short: &'static str) -> ConditionDef {
    ConditionDef { quick, ..c(id, label, true, name, short) }
}

/// A relative-date condition: `less` = before the start of the day N days
/// ago, `greaterOrEqual` = within the last N days (`quick_option_range`).
const fn days(
    id: &'static str,
    label: &'static str,
    chip: &'static str,
    unit: &'static str,
) -> ConditionDef {
    ConditionDef {
        chip,
        unit,
        ..d(id, DAYS_AGO, label, label, "")
    }
}

const EMPTY: ConditionDef = c("empty", "is empty", false, "Is empty", "Is empty");
const NOT_EMPTY: ConditionDef = c("notEmpty", "is not empty", false, "Is not empty", "isn't empty");
const TEXT_CONDITIONS: &[ConditionDef] = &[
    c("like", "contains", true, "Contains", ""),
    c("notLike", "doesn't contain", true, "Doesn't contain", "Not"),
    c("equal", "is", true, "Is", "Is"),
    c("notEqual", "is not", true, "Is not", "Is not"),
    c("in", "is any of", true, "Is any of", "Is any of"),
    c("notIn", "is none of", true, "Is none of", "Is none of"),
    EMPTY,
    NOT_EMPTY,
];
const NUMBER_CONDITIONS: &[ConditionDef] = &[
    c("equal", "=", true, "=", "="),
    c("notEqual", "≠", true, "≠", "≠"),
    c("greater", ">", true, ">", ">"),
    c("less", "<", true, "<", "<"),
    c("greaterOrEqual", "≥", true, "≥", "≥"),
    c("lessOrEqual", "≤", true, "≤", "≤"),
    EMPTY,
    NOT_EMPTY,
];
/// Dates (and Created / Updated): each but the last two with a quick option.
const DATE_CONDITIONS: &[ConditionDef] = &[
    d("equal", EXACT_DATE, "=", "Is", ""),
    d("notEqual", EXACT_DATE, "≠", "Is not", "Not"),
    d("greater", EXACT_DATE, ">", "Is after", "After"),
    d("less", EXACT_DATE, "<", "Is before", "Before"),
    d("greaterOrEqual", EXACT_DATE, "≥", "Is on or after", "From"),
    d("lessOrEqual", EXACT_DATE, "≤", "Is on or before", "Until"),
    d("in", "today", "is within", "Is within", ""),
    EMPTY,
    NOT_EMPTY,
];
/// Conditions of dates that count days, for the menus without a choice of quick option.
const DAY_CONDITIONS: &[ConditionDef] = &[
    days("less", "is more than … days ago", "more than", "days ago"),
    days(
        "greaterOrEqual",
        "is within the last … days",
        "within the last",
        "days",
    ),
];
const SELECT_CONDITIONS: &[ConditionDef] = &[
    c("in", "has any of", true, "Contains any", ""),
    c("allIn", "has all of", true, "Contains all", "All"),
    c("exactIn", "is exactly", true, "Is exactly", "Exactly"),
    c("notIn", "has none of", true, "Doesn't contain", "Not"),
    EMPTY,
    NOT_EMPTY,
];
/// Links: which objects it holds (by id), or whether it holds any.
const OBJECT_CONDITIONS: &[ConditionDef] = &[
    c("in", "has any of", true, "Contains any", ""),
    c("allIn", "has all of", true, "Contains all", "All"),
    c("notIn", "has none of", true, "Doesn't contain", "Not"),
    EMPTY,
    NOT_EMPTY,
];
/// Repeat is a rule, not a value: the only question is whether there is one.
const REPEAT_CONDITIONS: &[ConditionDef] = &[
    c("notEmpty", "is recurring", false, "Is recurring", "Is recurring"),
    c("empty", "is not recurring", false, "Is not recurring", "Is not recurring"),
];
const CHECKBOX_CONDITIONS: &[ConditionDef] = &[
    c("equal", "is checked", false, "Is checked", "Is checked"),
    c("notEqual", "is unchecked", false, "Is unchecked", "Is unchecked"),
];
/// The serving resolver's reasons plus the two rolled-up states.
const SERVING_CONDITIONS: &[ConditionDef] =
    &[c("equal", "is", true, "Is", ""), c("notEqual", "is not", true, "Is not", "Not")];
pub const SERVING_OPTIONS: &[&str] = &[
    "attention",
    "ok",
    "pinned",
    "agent",
    "capability",
    "unsatisfied",
    "pinned-uncapable",
    "unserved",
];

/// A range of days a date is compared with.
#[derive(Debug, PartialEq)]
pub struct QuickDef {
    pub id: &'static str,
    /// What Anytype calls it.
    pub name: &'static str,
    /// It takes a value: a number of days, or for [`EXACT_DATE`] the date.
    pub needs_value: bool,
}

const fn q(id: &'static str, name: &'static str, needs_value: bool) -> QuickDef {
    QuickDef { id, name, needs_value }
}

/// In Anytype's order: a day, a week, a month or a year, then a number of days and a date.
const QUICK_OPTIONS: &[QuickDef; 15] = &[
    q("today", "Today", false),
    q("tomorrow", "Tomorrow", false),
    q("yesterday", "Yesterday", false),
    q("lastWeek", "Last week", false),
    q("currentWeek", "Current week", false),
    q("nextWeek", "Next week", false),
    q("lastMonth", "Last month", false),
    q("currentMonth", "Current month", false),
    q("nextMonth", "Next month", false),
    q("lastYear", "Last year", false),
    q("currentYear", "Current year", false),
    q("nextYear", "Next year", false),
    q(DAYS_AGO, "Number of days ago", true),
    q("numberOfDaysNow", "Number of days from now", true),
    q(EXACT_DATE, "Exact date", true),
];

/// What the property `key` can be compared with under `condition`; nothing unless it is a date.
pub fn quick_options(relations: &[RelationDef], key: &str, condition: &str) -> Vec<&'static QuickDef> {
    let (single, ranges, counted) = (&QUICK_OPTIONS[..3], &QUICK_OPTIONS[..12], &QUICK_OPTIONS[12..]);
    let parts: [&[QuickDef]; 2] = match condition {
        _ if !is_date(relations, key) => return Vec::new(),
        "equal" | "notEqual" => [single, counted],
        "greater" | "less" | "greaterOrEqual" | "lessOrEqual" => [ranges, counted],
        "in" => [ranges, &[]],
        _ => [&[], &[]],
    };
    parts.into_iter().flatten().collect()
}

/// The quick option of a date's rule: a date stored without one is an [`EXACT_DATE`].
pub fn quick_of(f: &FilterRule) -> Option<&'static QuickDef> {
    let id = if f.quick_option.is_empty() { EXACT_DATE } else { &f.quick_option };
    QUICK_OPTIONS.iter().find(|q| q.id == id)
}

/// Conditions that take a list of values (a date's "in" takes a quick option instead).
pub fn multi_value(condition: &str) -> bool {
    matches!(condition, "in" | "notIn" | "allIn" | "exactIn")
}

fn find<'a>(relations: &'a [RelationDef], key: &str) -> Option<&'a RelationDef> {
    relations.iter().find(|r| r.key == key)
}

pub fn filter_format(relations: &[RelationDef], key: &str) -> String {
    if key == "type" || key == "id" {
        return "shorttext".into();
    }
    if key == "createdAt" || key == "updatedAt" {
        return "number".into();
    }
    find(relations, key).map_or_else(|| "shorttext".into(), |r| r.format.clone())
}

/// Whether `key` holds a moment, when the object was made and changed among them.
pub fn is_date(relations: &[RelationDef], key: &str) -> bool {
    matches!(key, "createdAt" | "updatedAt") || find(relations, key).is_some_and(|r| r.format == "date")
}

/// What `key` can be filtered by. A date's conditions then take a [`quick_options`] choice.
pub fn conditions_for(relations: &[RelationDef], key: &str) -> &'static [ConditionDef] {
    if key == "serving" {
        return SERVING_CONDITIONS;
    }
    if key == "repeat" {
        return REPEAT_CONDITIONS;
    }
    if key == "createdAt" || key == "updatedAt" {
        return DATE_CONDITIONS;
    }
    match filter_format(relations, key).as_str() {
        "date" => DATE_CONDITIONS,
        "number" => NUMBER_CONDITIONS,
        "tag" | "status" => SELECT_CONDITIONS,
        "checkbox" => CHECKBOX_CONDITIONS,
        "object" => OBJECT_CONDITIONS,
        _ => TEXT_CONDITIONS,
    }
}

/// The condition of rule `f`, if the key's catalog has it.
pub fn condition_of(relations: &[RelationDef], f: &FilterRule) -> Option<&'static ConditionDef> {
    conditions_for(relations, &f.key).iter().find(|c| c.id == f.condition)
}

/// [`conditions_for`] with the day counts among a date's conditions, for a menu that doesn't
/// ask for the quick option by itself.
pub fn flat_conditions_for(relations: &[RelationDef], key: &str) -> Vec<&'static ConditionDef> {
    let all = conditions_for(relations, key).iter();
    if !is_date(relations, key) {
        return all.collect();
    }
    let mut out: Vec<_> = all.filter(|c| c.id != "in").collect();
    let at = out.len() - 2; // Before "is empty".
    out.splice(at..at, DAY_CONDITIONS);
    out
}

/// The [`flat_conditions_for`] entry of rule `f`.
pub fn flat_condition_of(relations: &[RelationDef], f: &FilterRule) -> Option<&'static ConditionDef> {
    let flat = flat_conditions_for(relations, &f.key).into_iter().find(|c| c.matches(f));
    flat.or_else(|| condition_of(relations, f))
}

pub fn options_for(relations: &[RelationDef], key: &str) -> Vec<String> {
    if key == "serving" {
        return SERVING_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    }
    find(relations, key)
        .map(|r| r.options.iter().map(|o| o.text.clone()).collect())
        .unwrap_or_default()
}

/// An option's own tag colour name.
pub fn option_color(relations: &[RelationDef], key: &str, text: &str) -> String {
    find(relations, key)
        .and_then(|r| r.options.iter().find(|o| o.text == text))
        .map(|o| o.color.clone())
        .unwrap_or_default()
}

/// Whether rule `f` asks for a value beside its condition and quick option.
pub fn needs_value(relations: &[RelationDef], f: &FilterRule) -> bool {
    condition_of(relations, f).is_none_or(|c| c.needs_value)
        && (!is_date(relations, &f.key) || quick_needs_value(&f.quick_option))
}

/// The options of every select, each in its own order: a view sorts by it.
pub type OptionOrders = HashMap<String, Vec<String>>;

pub fn option_orders(relations: &[RelationDef]) -> OptionOrders {
    relations
        .iter()
        .filter(|r| matches!(r.format.as_str(), "status" | "tag") && !r.options.is_empty())
        .map(|r| (r.key.clone(), r.options.iter().map(|o| o.text.clone()).collect()))
        .collect()
}

/// What a rule can be about, Name first; inside a group (`nested`) nothing the engine can't
/// answer ("Served by").
pub fn rule_keys(relations: &[RelationDef], nested: bool) -> Vec<String> {
    let keys = filter_keys(relations).into_iter().filter(|k| k != "name" && !(nested && k == "serving"));
    std::iter::once("name".to_owned()).chain(keys).collect()
}

/// Filterable keys: virtual keys + every non-hidden relation, unique.
pub fn filter_keys(relations: &[RelationDef]) -> Vec<String> {
    let mut out: Vec<String> = vec!["type".into()];
    for r in relations {
        if !r.hidden && r.key != "setOf" && r.key != "served_by" && !out.contains(&r.key) {
            out.push(r.key.clone());
        }
    }
    for k in ["createdAt", "updatedAt", "serving", "repeat"] {
        if !out.iter().any(|x| x == k) {
            out.push(k.into());
        }
    }
    out
}

pub fn label_of(relations: &[RelationDef], key: &str) -> String {
    match key {
        "name" => "Name".into(),
        "serving" => "Served by".into(),
        "repeat" => "Repeat".into(),
        "type" => "Type".into(),
        "createdAt" => "Created".into(),
        "updatedAt" => "Updated".into(),
        _ => find(relations, key)
            .map(|r| r.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| key.to_string()),
    }
}

/// A property choice as the menu shows it: its emoji, then its name.
pub fn option_label(relations: &[RelationDef], key: &str) -> String {
    let glyph = match key {
        "type" => "▦".to_string(),
        "createdAt" | "updatedAt" => "🗓️".to_string(),
        "serving" => "🖥️".to_string(),
        "repeat" => "↻".to_string(),
        _ => find(relations, key)
            .and_then(|r| r.icon_emoji.clone())
            .unwrap_or_default(),
    };
    let label = label_of(relations, key);
    if glyph.is_empty() {
        label
    } else {
        format!("{glyph} {label}")
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A property a board can group by or a calendar can place records on.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewProp {
    pub key: String,
    pub name: String,
    pub emoji: String,
}

/// Does `v` hold a value (QueryControls `hasValue`)?
pub fn has_value(v: &Value) -> bool {
    if v.bool_value.is_some() {
        return true;
    }
    if let Some(vv) = &v.values_value {
        return !vv.items.is_empty();
    }
    if let Some(s) = &v.string_value {
        return !s.is_empty();
    }
    v.int_value.is_some_and(|n| n != 0) || v.float_value.is_some_and(|n| n != 0.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_round_trip() {
        let rules = vec![
            FilterRule {
                key: "tag".into(),
                condition: "in".into(),
                value: vec!["a".into(), "b".into()],
                ..FilterRule::default()
            },
            FilterRule {
                key: "updatedAt".into(),
                condition: "less".into(),
                quick_option: DAYS_AGO.into(),
                value: vec!["30".into()],
                ..FilterRule::default()
            },
        ];
        let mut fields = Fields::new();
        fields.insert("viewFilters".into(), filters_value(&rules));
        assert_eq!(parse_filters(&fields), rules);
    }

    #[test]
    fn a_query_without_types_shows_everything() {
        let mut fields = Fields::new();
        assert!(sources(&fields).is_empty());
        fields.insert("setOf".into(), Value::values(vec![Value::string("task"), Value::string("")]));
        assert_eq!(sources(&fields), ["task"]);
        fields.insert("setOf".into(), sources_value(&["a".into(), "b".into()]));
        assert_eq!(sources(&fields), ["a", "b"]);
    }

    /// Dates offer the relative rules beside the comparisons; plain numbers don't.
    #[test]
    fn dates_offer_relative_days() {
        let rule = FilterRule {
            key: "updatedAt".into(),
            condition: "less".into(),
            quick_option: DAYS_AGO.into(),
            value: vec!["30".into()],
            ..FilterRule::default()
        };
        assert_eq!(flat_condition_of(&[], &rule).map(|c| c.chip), Some("more than"));
        let absolute = FilterRule {
            quick_option: String::new(),
            ..rule
        };
        assert_eq!(flat_condition_of(&[], &absolute).map(|c| c.label), Some("<"));
        let num = RelationDef {
            key: "n".into(),
            format: "number".into(),
            ..RelationDef::default()
        };
        assert!(
            conditions_for(&[num], "n")
                .iter()
                .all(|c| c.quick.is_empty())
        );
    }

    fn stored(cols: &[Col], name: &Col) -> Fields {
        Fields::from([("viewRelations".to_owned(), columns_value(cols, name))])
    }

    #[test]
    fn columns_skip_name_entry() {
        let status = Col { width: 130., ..Col::new("status") };
        let fields = stored(std::slice::from_ref(&status), &Col { width: 260., ..Col::new("name") });
        assert_eq!(stored_columns(&fields), [status]);
        assert_eq!(stored_name_width(&fields), Some(260.));
    }

    /// What the harness and older apps read (`key` of each entry) are the columns shown.
    #[test]
    fn a_hidden_column_keeps_its_settings_and_older_readers_pass_over_it() {
        let hidden = Col { width: 90., visible: false, formula: Formula::Sum, align: Align::Right, ..Col::new("cost") };
        let cols = [Col::new("status"), hidden.clone(), Col { formula: Formula::Count, ..Col::new("due") }];
        let name = Col { width: 0., visible: false, formula: Formula::NotEmpty, ..Col::new("name") };
        let fields = stored(&cols, &name);
        assert_eq!(all_columns(&fields), cols);
        assert_eq!(name_column(&fields), name);
        let keys: Vec<&str> = fields["viewRelations"].items().iter().filter_map(|i| entry_str(i.entries()?, "key")).collect();
        assert_eq!(keys, ["status", "due"]);
        assert_eq!(visible_keys(&fields), ["status", "due"]);
        let shown = with_shown(cols.to_vec(), "cost", true);
        assert_eq!(shown[1], Col { visible: true, ..hidden }, "back where it was, as it was");
        // Nothing left to show isn't a view without columns of its own.
        let fields = stored(&[Col { visible: false, ..Col::new("status") }], &Col { width: 0., ..Col::new("name") });
        assert!(stored_columns(&fields).is_empty());
        assert_eq!(stored_columns(&Fields::new()), [Col::new("type"), Col::new("updatedAt")]);
    }

    #[test]
    fn columns_are_put_in_order_around_the_hidden_ones() {
        let col = |key: &str, visible| Col { visible, ..Col::new(key) };
        let cols = vec![col("a", true), col("b", false), col("c", true), col("d", true)];
        let order = ["d".to_owned(), "a".to_owned()];
        let keys: Vec<String> = with_order(cols, &order).into_iter().map(|c| c.key).collect();
        assert_eq!(keys, ["d", "b", "a", "c"]);
    }

    fn rel(key: &str, format: &str) -> RelationDef {
        RelationDef { key: key.into(), format: format.into(), ..RelationDef::default() }
    }

    fn rule(key: &str, condition: &str, quick: &str, value: &[&str]) -> FilterRule {
        FilterRule {
            key: key.into(),
            condition: condition.into(),
            quick_option: quick.into(),
            value: value.iter().map(|v| (*v).to_owned()).collect(),
            ..FilterRule::default()
        }
    }

    #[test]
    fn groups_round_trip() {
        let inner = FilterRule::group(Operator::And, vec![rule("due", "in", "lastMonth", &[]), rule("n", "equal", "", &["1"])]);
        let rules = vec![rule("name", "like", "", &["x"]), FilterRule::group(Operator::Or, vec![inner, FilterRule::fresh_group()])];
        let fields = Fields::from([("viewFilters".to_owned(), filters_value(&rules))]);
        assert_eq!(parse_filters(&fields), rules);
    }

    /// As Anytype's `isFilterActive`.
    #[test]
    fn a_rule_without_its_value_is_not_active() {
        let relations = [rel("due", "date"), rel("done", "checkbox"), rel("tag", "tag"), rel("n", "number")];
        let active = |f: FilterRule| f.is_active(&relations);
        assert!(!active(rule("name", "like", "", &[])) && active(rule("name", "like", "", &["x"])));
        assert!(active(rule("name", "empty", "", &[])) && active(rule("done", "equal", "", &[])));
        assert!(!active(rule("tag", "in", "", &[])) && active(rule("tag", "in", "", &["a"])));
        assert!(active(rule("due", "equal", "today", &[])) && active(rule("due", "in", "nextYear", &[])));
        assert!(!active(rule("due", "equal", EXACT_DATE, &[])) && !active(rule("due", "less", DAYS_AGO, &[])));
        assert!(active(rule("due", "less", DAYS_AGO, &["0"])) && active(rule("n", "equal", "", &["0"])));
        assert!(!active(rule("serving", "equal", "", &[])) && active(rule("serving", "equal", "", &["ok"])));
        assert!(!active(FilterRule::fresh_group()));
        assert!(active(FilterRule::group(Operator::Or, vec![rule("n", "less", "", &[]), rule("n", "empty", "", &[])])));
    }

    #[test]
    fn a_date_is_compared_with_what_anytype_offers() {
        let relations = [rel("due", "date"), rel("n", "number")];
        let ids = |condition: &str| quick_options(&relations, "due", condition).iter().map(|q| q.id).collect::<Vec<_>>();
        assert_eq!(ids("equal"), ["today", "tomorrow", "yesterday", DAYS_AGO, "numberOfDaysNow", EXACT_DATE]);
        assert_eq!((ids("less").len(), ids("in").len(), ids("empty").len()), (15, 12, 0));
        assert!(quick_options(&relations, "n", "equal").is_empty());
        assert!(!quick_options(&relations, "createdAt", "equal").is_empty());
        let names: Vec<&str> = conditions_for(&relations, "due").iter().map(|c| c.name).collect();
        assert_eq!(names[..4], ["Is", "Is not", "Is after", "Is before"]);
        let new = FilterRule::of(&relations, "due".into());
        assert_eq!((new.condition.as_str(), new.quick_option.as_str()), ("equal", EXACT_DATE));
        assert!(needs_value(&relations, &new));
        assert!(!needs_value(&relations, &rule("due", "less", "lastWeek", &[])));
        // Every range offered is one the engine knows, by the name it knows it by.
        assert!(QUICK_OPTIONS.iter().all(|q| q.needs_value == quick_needs_value(q.id)));
        let old = rule("due", "less", "", &["1"]);
        assert_eq!(quick_of(&old).map(|q| q.id), Some(EXACT_DATE));
    }

    /// Filtering on an object property (Agent, Linked projects...) can ask
    /// which objects it holds - it offered only "is empty" / "is not empty".
    #[test]
    fn object_properties_filter_by_which_objects() {
        let rel = RelationDef {
            key: "agent".into(),
            format: "object".into(),
            ..RelationDef::default()
        };
        let ids: Vec<&str> = conditions_for(&[rel], "agent")
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["in", "allIn", "notIn", "empty", "notEmpty"]);
    }
}
