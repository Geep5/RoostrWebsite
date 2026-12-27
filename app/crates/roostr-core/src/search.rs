//! Searching a space: what is asked of the store, and its answers grouped by type.

use serde_json::{Value as Json, json};

use crate::{State, TypeDef};
use crate::objects::kind_name;
use crate::relations::current_space_id;
use crate::types::{QueryRow, SYSTEM_TYPE_KEYS};

pub const RECENT_LIMIT: u64 = 20;

pub const SEARCH_LIMIT: u64 = 200;

pub struct Group {
    pub key: String,
    pub name: String,
    pub rows: Vec<QueryRow>,
}

/// Space scope (+ the system-type exclusion, + picked chips).
pub fn scope_filters(channel: &str, is_default: bool, chips: &[String]) -> Vec<Json> {
    let scope = if is_default {
        json!({ "operator": "or", "nested": [
            { "key": "channel", "condition": "equal", "value": channel },
            { "key": "channel", "condition": "empty" },
        ] })
    } else {
        json!({ "key": "channel", "condition": "equal", "value": channel })
    };
    let mut filters = vec![
        scope,
        json!({ "key": "type", "condition": "notIn", "value": SYSTEM_TYPE_KEYS }),
    ];
    if !chips.is_empty() {
        filters.push(json!({ "key": "type", "condition": "in", "value": chips }));
    }
    filters
}

pub fn type_name(s: &State, key: &str) -> String {
    s.store
        .types
        .iter()
        .find(|t| t.key == key)
        .map(|t| t.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| kind_name(key))
}

/// How well a title answers the (lowercased) query, as the store ranks rows
/// (core/query.odin `text_rank`): 0 the whole title, 1 its start, 2 the start
/// of a word in it, 3 anywhere in it, 4 not in it.
pub fn title_rank(name: Option<&str>, q: &str) -> u8 {
    let name = name.unwrap_or("").trim().to_lowercase();
    if q.is_empty() || !name.contains(q) {
        return 4;
    }
    if name == q {
        return 0;
    }
    if name.starts_with(q) {
        return 1;
    }
    let bytes = name.as_bytes();
    let word_start = name
        .match_indices(q)
        .any(|(at, _)| at == 0 || !bytes[at - 1].is_ascii_alphanumeric());
    if word_start { 2 } else { 3 }
}

/// Recents in one "Recently edited" group; results grouped by type.
pub fn grouped(shown: Vec<QueryRow>, query: &str, s: &State) -> Vec<Group> {
    if query.trim().is_empty() {
        return if shown.is_empty() {
            vec![]
        } else {
            vec![Group {
                key: String::new(),
                name: "Recently edited".into(),
                rows: shown,
            }]
        };
    }
    let mut groups: Vec<Group> = Vec::new();
    for r in shown {
        match groups.iter_mut().find(|g| g.key == r.type_key) {
            Some(g) => g.rows.push(r),
            None => groups.push(Group {
                key: r.type_key.clone(),
                name: type_name(s, &r.type_key),
                rows: vec![r],
            }),
        }
    }
    // The type holding the best title match leads (the store ranks rows the same
    // way: core/query.odin `text_rank`), then most matches.
    let q = query.trim().to_lowercase();
    let best = |g: &Group| {
        g.rows
            .iter()
            .map(|r| title_rank(r.name.as_deref(), &q))
            .min()
            .unwrap_or(4)
    };
    groups.sort_by(|a, b| {
        best(a)
            .cmp(&best(b))
            .then_with(|| b.rows.len().cmp(&a.rows.len()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    groups
}

/// The query a search sends: a space's recent edits when nothing is asked, else its matches.
pub fn asks(query: &str, chips: &[String], s: &State) -> Json {
    let space = current_space_id(s);
    let first = s.store.channels.first().is_some_and(|c| c.id == space);
    let q = query.trim();
    if q.is_empty() {
        let filters = scope_filters(&space, first, chips);
        return json!({ "filters": filters, "sorts": [{ "key": "updatedAt", "type": "desc" }], "limit": RECENT_LIMIT });
    }
    json!({ "textQuery": q, "filters": scope_filters(&space, first, &[]), "limit": SEARCH_LIMIT })
}

/// A type to narrow a search to, and how many results are of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    pub key: String,
    pub name: String,
    /// Unknown while nothing is asked.
    pub count: Option<usize>,
}

/// The types a search can be narrowed to: the space's while nothing is asked, else those of
/// the results, most first.
pub fn chips(query: &str, results: &[QueryRow], s: &State) -> Vec<Chip> {
    if query.trim().is_empty() {
        let space = current_space_id(s);
        let types = s.store.types.iter().filter(|t| t.space == space);
        return types
            .map(|t| Chip {
                key: t.key.clone(),
                name: type_name(s, &t.key),
                count: None,
            })
            .collect();
    }
    let mut out: Vec<Chip> = Vec::new();
    for r in results {
        match out.iter_mut().find(|c| c.key == r.type_key) {
            Some(chip) => chip.count = chip.count.map(|n| n + 1),
            None => out.push(Chip {
                key: r.type_key.clone(),
                name: type_name(s, &r.type_key),
                count: Some(1),
            }),
        }
    }
    out.sort_by_key(|c| (std::cmp::Reverse(c.count), c.name.to_lowercase()));
    out
}

/// The results shown: with a query, the picked chips narrow them here (without one, the store
/// did).
pub fn narrowed(results: &[QueryRow], query: &str, chips: &[String]) -> Vec<QueryRow> {
    let keep = |r: &&QueryRow| {
        query.trim().is_empty() || chips.is_empty() || chips.contains(&r.type_key)
    };
    results.iter().filter(keep).cloned().collect()
}

/// The space's types whose name holds the query, at most five; none while chips are picked.
pub fn matching_types(query: &str, chips: &[String], s: &State) -> Vec<TypeDef> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || !chips.is_empty() {
        return Vec::new();
    }
    let space = current_space_id(s);
    let named = |t: &&TypeDef| {
        let name = if t.name.is_empty() { &t.key } else { &t.name };
        t.space == space && name.to_lowercase().contains(&q)
    };
    s.store.types.iter().filter(named).take(5).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: &str) -> QueryRow {
        QueryRow {
            type_key: kind.into(),
            ..QueryRow::default()
        }
    }

    #[test]
    fn results_are_narrowed_to_the_types_picked_and_counted_whole() {
        let s = State::unopened();
        let found = [row("task"), row("page"), row("task")];
        let all = chips("x", &found, &s);
        let counted: Vec<_> = all.iter().map(|c| (c.key.as_str(), c.count)).collect();
        assert_eq!(counted, [("task", Some(2)), ("page", Some(1))]);
        assert_eq!(narrowed(&found, "x", &["page".into()]).len(), 1);
        assert_eq!(narrowed(&found, "x", &[]).len(), 3);
        // Nothing asked: the store already narrowed them.
        assert_eq!(narrowed(&found, "", &["page".into()]).len(), 3);
    }
}
