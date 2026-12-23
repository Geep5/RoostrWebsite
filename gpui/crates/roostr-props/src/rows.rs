//! Which properties an object shows, in which section, and what their values say.

use std::collections::HashSet;

use roostr_core::relations::{is_reserved_key, object_space_id};
use roostr_core::types::{field_str, guest_agents, repeat_of};
use roostr_core::{Fields, Object, RelationDef, State, Value, api, views};
use roostr_rt::Task;
use serde_json::json;

use crate::role::{ROLES, Role, SETUP_TYPES, role_of};

/// Types that never have an agent of their own (`AGENTLESS_TYPES`).
pub const AGENTLESS_TYPES: &[&str] = &[
    "agent",
    "channel",
    "relation",
    "skill",
    "tool",
    "credential",
    "program",
    "typescript",
    "json",
    "proto",
    "pinned_fact",
    "milestone",
    "machine",
];

pub const AGENT_PRIORITY: &[&str] = &[
    "served_by",
    "repo_path",
    "agent",
    "model",
    "prompt",
    "skills",
    "tools",
    "credentials",
    "capability",
    "chat_color",
];

pub const CREDENTIAL_PROPS: &[(&str, &str, &str, &str)] = &[
    ("status", "Status", "status", ""),
    ("served_by", "Served by", "object", ""),
    ("account", "Account", "shorttext", "🪪"),
    ("service", "Service", "shorttext", "🧩"),
    ("description", "Description", "longtext", ""),
    ("login_url", "Login page", "url", "🔗"),
    ("session_host", "Signed-in host", "shorttext", "🌐"),
    ("session_cookie", "Signed-in cookie", "shorttext", "🍪"),
];

pub const CAPABILITY_PROPS: &[(&str, &str, &str, &str)] = &[
    ("status", "Status", "status", ""),
    ("served_by", "Served by", "object", ""),
    ("key", "Key", "shorttext", "🧩"),
    ("checked_at", "Checked", "date", ""),
    ("description", "Description", "longtext", ""),
];

/// The serving computer's harness writes these on a capability: they show, never edit.
pub const OWN_READONLY: &[&str] = &["served_by", "key", "checked_at"];

pub const JEV_KEYS: &[&str] = &["jev_answer", "jev_writes"];

pub const SYSTEM_KEYS: &[&str] = &[
    "done",
    "due_date",
    "status",
    "tag",
    "description",
    "url",
    "email",
    "phone",
    "created_date",
    "modified_date",
    "createdDate",
    "modifiedDate",
];

pub const TOOL_KEYS: &[&str] = &["tool_inputs", "tool_builtin", "tool_version"];

pub const COOKIE_META: &str = "cookie_meta";

pub const COOKIE_PREFIX: &str = "cookie_";

pub fn prop_rank(key: &str) -> u8 {
    // The Error leads its section: it says what to fix.
    if key == "error" {
        0
    } else if SYSTEM_KEYS.contains(&key) {
        1
    } else if TOOL_KEYS.contains(&key) {
        2
    } else if JEV_KEYS.contains(&key) {
        3
    } else {
        4
    }
}

/// `plain(v, format)` for list formats: the ids/texts a value holds.
pub fn plain_list(v: Option<&Value>) -> Vec<String> {
    let Some(v) = v else { return vec![] };
    if let Some(s) = &v.string_value {
        return if s.is_empty() {
            vec![]
        } else {
            vec![s.clone()]
        };
    }
    if v.values_value.is_some() {
        return v
            .items()
            .iter()
            .map(|i| {
                i.string_value
                    .clone()
                    .or_else(|| i.link_value.as_ref().map(|l| l.target_id.clone()))
                    .unwrap_or_default()
            })
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some(l) = &v.link_value {
        return if l.target_id.is_empty() {
            vec![]
        } else {
            vec![l.target_id.clone()]
        };
    }
    if let Some(l) = &v.list_value {
        return l.values.clone();
    }
    vec![]
}

/// `String(plain(v))` for scalar formats.
pub fn plain_text(v: Option<&Value>) -> String {
    let Some(v) = v else { return String::new() };
    if let Some(s) = &v.string_value {
        return s.clone();
    }
    if let Some(n) = v.int_value {
        return n.to_string();
    }
    if let Some(f) = v.float_value {
        return number_text(f);
    }
    if let Some(b) = v.bool_value {
        return b.to_string();
    }
    if v.values_value.is_some() || v.link_value.is_some() || v.list_value.is_some() {
        return plain_list(Some(v)).join(", ");
    }
    String::new()
}

pub fn type_key_of(object: &Object, s: &State) -> String {
    if object.type_key != "template" {
        return object.type_key.clone();
    }
    let target = object.field_str("target_type");
    s.store
        .types
        .iter()
        .find(|t| t.id == target)
        .map_or_else(|| object.type_key.clone(), |t| t.key.clone())
}

/// The credential's / capability's own rows (stand-in defs until the harness seeds them).
pub fn own_rows(object: &Object, type_key: &str, relations: &[RelationDef]) -> Vec<RelationDef> {
    let is_capability = type_key == "capability";
    if type_key != "credential" && !is_capability {
        return vec![];
    }
    let def = |key: &str, name: &str, format: &str, emoji: &str| {
        let mut rel = relations
            .iter()
            .find(|r| r.key == key)
            .cloned()
            .unwrap_or_else(|| RelationDef {
                id: format!("{type_key}-{key}"),
                key: key.into(),
                format: format.into(),
                name: name.into(),
                icon_emoji: (!emoji.is_empty()).then(|| emoji.to_string()),
                max_count: if format == "status" { 1 } else { 0 },
                ..Default::default()
            });
        if is_capability && OWN_READONLY.contains(&key) {
            rel.read_only = true;
        }
        rel
    };
    if is_capability {
        return CAPABILITY_PROPS
            .iter()
            .map(|(k, n, f, e)| def(k, n, f, e))
            .collect();
    }
    let mut rows: Vec<RelationDef> = CREDENTIAL_PROPS
        .iter()
        .map(|(k, n, f, e)| def(k, n, f, e))
        .collect();
    for key in object
        .fields
        .keys()
        .filter(|k| k.starts_with("key_") && *k != "key_fields")
    {
        let words = key["key_".len()..].replace('_', " ");
        let mut chars = words.chars();
        let name = chars
            .next()
            .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
            .unwrap_or_default();
        rows.push(def(key, &name, "shorttext", "🔑"));
    }
    for key in object
        .fields
        .keys()
        .filter(|k| k.starts_with(COOKIE_PREFIX) && *k != COOKIE_META)
    {
        rows.push(def(
            key,
            &format!("Cookie {}", &key[COOKIE_PREFIX.len()..]),
            "shorttext",
            "🍪",
        ));
    }
    if object.fields.contains_key(COOKIE_META) {
        rows.push(def(COOKIE_META, "Cookie details", "longtext", "🍪"));
    }
    rows
}

/// Featured order first, then the agent block, then the rest.
pub fn shown(
    view_keys: &HashSet<String>,
    object: &Object,
    type_key: &str,
    relations: &[RelationDef],
    own_keys: &HashSet<String>,
) -> Vec<RelationDef> {
    let fields = &object.fields;
    let is_credential = type_key == "credential";
    let machine_bound = ["agent", "capability", "credential"].contains(&type_key);
    let agent_config: &[&str] = if type_key == "agent" {
        &[
            "prompt",
            "model",
            "skills",
            "tools",
            "credentials",
            "served_by",
            "repo_path",
            "chat_color",
        ]
    } else {
        &[]
    };
    let tool_config: &[&str] = if type_key == "tool" {
        &["description", "tool_inputs", "tool_builtin", "tool_version"]
    } else {
        &[]
    };
    let skill_config: &[&str] = if type_key == "skill" && field_str(fields, "key").is_empty() {
        JEV_KEYS
    } else {
        &[]
    };
    let repeating = repeat_of(fields).is_some();
    let has = |k: &str| fields.contains_key(k);
    let mut present: Vec<RelationDef> = relations
        .iter()
        .filter(|r| {
            let k = r.key.as_str();
            if own_keys.contains(k) || (is_credential && (k == "key_fields" || k == "secret")) {
                return false;
            }
            if is_reserved_key(k) || (k == views::VIEWS && views::is_list(fields.get(k))) {
                return false;
            }
            if agent_config.contains(&k) || tool_config.contains(&k) || skill_config.contains(&k) {
                return true;
            }
            match k {
                // The Error property: a row while it holds something (State).
                "error" => has(k),
                _ if type_key == "channel" => k == "agent",
                "keep_all_files" | "autostart" => type_key == "machine" || has(k),
                // Where its agents work on it: shown once it has an agent.
                "repo_path" => !guest_agents(fields).is_empty() || has(k),
                "served_by" => machine_bound || has(k),
                "credentials" | "skills" | "tools" => has(k),
                "check_first" => repeating || has(k),
                // What each run asks of the agent: wherever runs happen
                // (a Repeat, or pushes into a Check first).
                "repeat_instructions" => repeating || has("check_first") || has(k),
                "agent" => !AGENTLESS_TYPES.contains(&type_key) || has(k),
                "model" => type_key == "agent" || has(k),
                _ => !r.hidden && (has(k) || view_keys.contains(k)),
            }
        })
        .cloned()
        .collect();
    let featured: Vec<String> = fields
        .get("featuredRelations")
        .map(|v| {
            v.items()
                .iter()
                .filter_map(|i| i.string_value.clone())
                .collect()
        })
        .unwrap_or_default();
    let rank = |k: &str| featured.iter().position(|f| f == k).unwrap_or(999);
    let agent_rank = |k: &str| AGENT_PRIORITY.iter().position(|f| *f == k).unwrap_or(999);
    present.sort_by_key(|r| (rank(&r.key), agent_rank(&r.key)));
    present
}

/// Whether `key` holds something to show: a checked box, a non-empty text, list or number.
pub fn is_set(fields: &Fields, key: &str) -> bool {
    match fields.get(key) {
        None => false,
        Some(v) => match v.bool_value {
            Some(b) => b,
            None => !plain_text(Some(v)).is_empty(),
        },
    }
}

/// The pane's sections in [`ROLES`] order: the type's own rows, then the shown rows, each
/// under its role (Setup rows sit under Details on types without a Setup section; a
/// credential's / capability's own rows are its Setup). State and Details rows show only
/// once set (Add property offers the rest); Who and When keep offering theirs empty. Within
/// a section the system properties come first; within a rank they keep the space's
/// relation order (the backend's list order), as GPUI's pane did.
pub fn sections(
    own: &[RelationDef],
    shown: &[RelationDef],
    type_key: &str,
    set: impl Fn(&str) -> bool,
) -> Vec<(Role, Vec<RelationDef>)> {
    let setup_here = SETUP_TYPES.contains(&type_key);
    let place = |r: &RelationDef, own: bool| match role_of(r) {
        Role::Setup if !setup_here => Role::Details,
        Role::Details if own && r.role.is_empty() && r.key != "description" => Role::Setup,
        role => role,
    };
    ROLES
        .into_iter()
        .map(|role| {
            let mut rows: Vec<RelationDef> = own
                .iter()
                .filter(|r| place(r, true) == role)
                .cloned()
                .collect();
            let only_set = matches!(role, Role::State | Role::Details);
            let mut rest: Vec<RelationDef> = shown
                .iter()
                .filter(|r| place(r, false) == role && (!only_set || set(&r.key)))
                .cloned()
                .collect();
            rest.sort_by_key(|r| prop_rank(&r.key));
            rows.extend(rest);
            (role, rows)
        })
        .collect()
}

/// A row's name: the property's, else its key.
pub fn row_label(rel: &RelationDef) -> String {
    if rel.name.is_empty() {
        rel.key.clone()
    } else {
        rel.name.clone()
    }
}

/// A pasted key (`key_*`, not `key_fields`) or a saved cookie value (`cookie_*`, not `cookie_meta`).
pub fn is_secret_field(key: &str) -> bool {
    if let Some(rest) = key.strip_prefix("key_") {
        return !rest.is_empty() && key != "key_fields";
    }
    key.starts_with(COOKIE_PREFIX) && key.len() > COOKIE_PREFIX.len() && key != COOKIE_META
}

/// JS `String(number)` for the values we store.
pub fn number_text(n: f64) -> String {
    if n.fract() == 0. && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// Object-format values: link lists (relation-stamped); legacy rows may be plain strings.
pub fn object_ids(value: Option<&Value>) -> Vec<String> {
    let Some(v) = value else { return vec![] };
    if let Some(link) = &v.link_value
        && !link.target_id.is_empty()
    {
        return vec![link.target_id.clone()];
    }
    if let Some(s) = &v.string_value
        && !s.is_empty()
    {
        return vec![s.clone()];
    }
    v.items()
        .iter()
        .map(|i| {
            i.link_value
                .as_ref()
                .map(|l| l.target_id.clone())
                .or_else(|| i.string_value.clone())
                .unwrap_or_default()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// `showDate(ms, {year: numeric, month: short, day: numeric})` → "Oct 18, 2026".
pub fn date_label(ms: i64) -> String {
    roostr_core::dates::show_date_with(ms, roostr_core::dates::DateStyle::MonthDayYear)
}

/// Whether an undone object's due day is past: due today is not late yet.
pub fn overdue(fields: &Fields, now: i64) -> bool {
    let day = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms).map(|at| at.with_timezone(&chrono::Local).date_naive())
    };
    let due = fields.get("due_date").and_then(Value::as_int).filter(|ms| *ms != 0);
    let done = fields.get("done").and_then(|d| d.bool_value) == Some(true);
    !done && due.is_some_and(|due| day(due) < day(now))
}

/// Where Open takes a web address, an email or a phone number; none for an empty value and
/// for a property of another kind.
pub fn href(format: &str, value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    match format {
        "email" => Some(format!("mailto:{value}")),
        "phone" => Some(format!("tel:{value}")),
        "url" if value.starts_with("http://") || value.starts_with("https://") => Some(value.into()),
        "url" => Some(format!("https://{value}")),
        _ => None,
    }
}

/// How a Skill becomes a Jev Skill, in Markdown; shown on one that has no software.
pub const SKILL_HELP: &str = "Give this Skill an **Answer** to make it a Jev Skill: its page becomes the question (a numbered list of levels for a Score, bullets for a Choice, `Yes:` / `No:` lines for Yes or no), and agents that have it in their Skills run it with `jev_score`, filling **Writes to** (default: this Skill's name). They need a TypeSafe credential.";

/// Today a Repeat run is what triggers a phone alert: a ticked one without says so.
pub fn alert_hint(key: &str, fields: &Fields) -> Option<&'static str> {
    let on = key == "mobile_alert" && fields.get(key).and_then(|v| v.bool_value) == Some(true);
    (on && repeat_of(fields).is_none()).then_some("Alerts on each Repeat run; this has no Repeat")
}

/// `Number(raw)` for a typed number ("" is not a value here: onchange of an emptied box is ignored).
pub fn parse_js_number(raw: &str) -> Option<f64> {
    let t = raw.trim();
    if t.is_empty() {
        return Some(0.);
    }
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Type keys the relation is limited to (Anytype relationFormatObjectTypes).
pub fn allowed_type_keys(s: &State, rel: &RelationDef) -> Vec<String> {
    rel.object_types
        .iter()
        .flatten()
        .filter_map(|id| {
            s.store
                .types
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.key.clone())
        })
        .filter(|k| !k.is_empty())
        .collect()
}

/// The type a typed name becomes (relations other than agent / prompt):
/// the first type the relation is limited to, else a page.
pub fn create_type(s: &State, rel: &RelationDef) -> String {
    allowed_type_keys(s, rel)
        .into_iter()
        .next()
        .unwrap_or_else(|| "page".into())
}

/// The columns and filters of the views `object` belongs to count as its properties: a query
/// filtering on Priority shows Priority on its objects.
pub fn view_keys(object: &Object, s: &mut State) -> Task<HashSet<String>> {
    let space = object_space_id(&s.store, &object.fields);
    let views = api::query_all(
        json!({ "filters": [{ "key": "typeKey", "condition": "in", "value": ["query", "set", "collection"] }, { "key": "channel", "condition": "equal", "value": space }] }),
        s,
    );
    let (oid, type_key) = (object.id.clone(), object.type_key.clone());
    s.rt.spawn(async move |_| {
        let mut keys = HashSet::new();
        if let Ok(views) = views.await {
            for v in views {
                if v.id == oid {
                    continue;
                }
                let items = |k: &str| {
                    v.fields
                        .get(k)
                        .map(|x| x.items().to_vec())
                        .unwrap_or_default()
                };
                let member = if v.type_key == "collection" {
                    items("collectionIds")
                        .iter()
                        .any(|i| i.as_str() == Some(oid.as_str()))
                } else {
                    items("setOf")
                        .iter()
                        .any(|i| i.as_str() == Some(type_key.as_str()))
                };
                if !member {
                    continue;
                }
                for view in views::each(&v.fields) {
                    let columns = view.get("viewRelations").map(Value::items).unwrap_or_default();
                    let columns = columns.iter().filter_map(|i| i.as_str().or_else(|| i.entries()?.get("key")?.as_str()));
                    // A filter's property (only real properties make rows: `serving`
                    // and the like match none).
                    let rules = views::rules(view, false);
                    let rules = rules.iter().filter_map(|e| e.get("key")?.as_str());
                    keys.extend(columns.chain(rules).filter(|k| !k.is_empty()).map(str::to_owned));
                }
            }
        }
        keys
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_from_the_day_after() {
        let day = 86_400_000;
        let now = chrono::Utc::now().timestamp_millis();
        let due = |ms, done| Fields::from([("due_date".into(), Value::int(ms)), ("done".into(), Value::bool(done))]);
        assert!(overdue(&due(now - day, false), now));
        assert!(!overdue(&due(now - day, true), now));
        assert!(!overdue(&due(now, false), now));
        assert!(!overdue(&due(0, false), now));
    }

    /// A query's list of views isn't the property somebody named "Views".
    #[test]
    fn a_query_s_views_are_no_property_of_it() {
        let relation = |key: &str| RelationDef { key: key.into(), format: "number".into(), ..RelationDef::default() };
        let relations = [relation("views"), relation("viewWrap"), relation("cost")];
        let keys = |views: Value| -> Vec<String> {
            let fields = Fields::from([("views".into(), views), ("viewWrap".into(), Value::bool(true)), ("cost".into(), Value::int(1))]);
            let object = Object { type_key: "query".into(), fields, ..Object::default() };
            let rows = shown(&HashSet::new(), &object, "query", &relations, &HashSet::new());
            rows.into_iter().map(|r| r.key).collect()
        };
        assert_eq!(keys(Value::values(vec![Value::map(Fields::new())])), ["cost"]);
        assert_eq!(keys(Value::int(1200)).len(), 2);
    }

    #[test]
    fn what_open_opens() {
        assert_eq!(href("url", "roostr.space").as_deref(), Some("https://roostr.space"));
        assert_eq!(href("url", "http://a.b").as_deref(), Some("http://a.b"));
        assert_eq!(href("email", " a@b.c ").as_deref(), Some("mailto:a@b.c"));
        assert_eq!(href("phone", "+1 555").as_deref(), Some("tel:+1 555"));
        assert_eq!(href("url", " "), None);
        assert_eq!(href("shorttext", "a.b"), None);
    }
}
