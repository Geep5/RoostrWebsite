//! The space's pages ranked for a request, its agents, and the agent a request goes to.

use roostr_core::types::{Fields, QueryRow, field_str};

pub const SESSION_TYPE: &str = "finder_session";

/// Types that are setup, not pages a request belongs on.
const NOT_PAGES: &[&str] = &[
    "relation",
    "type",
    "agent",
    "credential",
    "system_prompt",
    "tool",
    "skill",
    "template",
    "machine",
    "capability",
    "channel",
    "file",
    "reaction",
    SESSION_TYPE,
];

/// The space's Finder agent.
pub fn finder_id(space: &str) -> String {
    format!("finder-agent-{space}")
}

pub fn is_page(type_key: &str) -> bool {
    !NOT_PAGES.contains(&type_key)
}

/// One page as Finder sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct PageHit {
    pub id: String,
    pub name: String,
    pub type_key: String,
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Pages of `space` matching `query`: each word of three letters or more scores when it is a
/// word of a page's name (2), or - four letters or more - part of one (1); a request naming
/// every word of a page's name scores more; recent edits break ties.
pub fn rank_pages(rows: &[QueryRow], space: &str, query: &str, limit: usize) -> Vec<PageHit> {
    let asked: Vec<String> = words(query)
        .into_iter()
        .filter(|w| w.chars().count() > 2)
        .collect();
    let mut scored: Vec<(usize, i64, PageHit)> = rows
        .iter()
        .filter(|r| field_str(&r.fields, "channel") == space && is_page(&r.type_key))
        .filter_map(|r| {
            let name = field_str(&r.fields, "name").trim();
            if name.is_empty() {
                return None;
            }
            let lower = name.to_lowercase();
            let name_words = words(name);
            let matched: usize = asked
                .iter()
                .map(|w| {
                    if name_words.contains(w) {
                        2
                    } else if w.chars().count() > 3 && lower.contains(w.as_str()) {
                        // Part of a word only for longer words: "hi" is not "Things".
                        1
                    } else {
                        0
                    }
                })
                .sum();
            let named = matched > 0 && name_words.iter().all(|w| asked.contains(w));
            let score = matched + if named { 3 } else { 0 };
            (score > 0).then(|| {
                (
                    score,
                    r.updated_at,
                    PageHit {
                        id: r.id.clone(),
                        name: name.to_string(),
                        type_key: r.type_key.clone(),
                    },
                )
            })
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    scored.into_iter().take(limit).map(|(_, _, h)| h).collect()
}

/// The space's agents a request can go to: every agent but its Finder.
pub fn agents(rows: &[QueryRow]) -> impl Iterator<Item = &QueryRow> {
    rows.iter()
        .filter(|r| r.type_key == "agent" && !r.id.starts_with("finder-agent-"))
}

/// The agent a hand-off goes to: the one asked for, else the page's own, else the space agent.
/// `fallback`: not the one asked for (the person confirms it first).
pub fn hand_off_agent(
    rows: &[QueryRow],
    page: &QueryRow,
    space: &str,
    space_name: &str,
    asked: &str,
) -> Option<(String, bool)> {
    let known = |id: &str| agents(rows).any(|a| a.id == id);
    if !asked.is_empty() && known(asked) {
        return Some((asked.to_string(), false));
    }
    if let Some(own) = page
        .fields
        .get("agent")
        .map(|v| v.link_ids())
        .unwrap_or_default()
        .into_iter()
        .find(|id| known(id))
    {
        return Some((own, true));
    }
    let space_agent = format!("space-agent-{space}");
    let named = format!("{space_name} Space");
    agents(rows)
        .find(|a| a.id == space_agent)
        .or_else(|| agents(rows).find(|a| field_str(&a.fields, "name") == named))
        .map(|a| (a.id.clone(), true))
}

/// The space's agents with their job properties, for the prompt.
pub fn roster(rows: &[QueryRow]) -> String {
    agents(rows)
        .map(|a| {
            let line = |k: &str| {
                field_str(&a.fields, k)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            let role = line("agent_role");
            let mut out = format!(
                "- {} (id {}): {}",
                field_str(&a.fields, "name"),
                a.id,
                if role.is_empty() {
                    "no Role yet"
                } else {
                    &role
                }
            );
            for (key, label) in [("good_for", "Good for"), ("not_for", "Not for")] {
                let v = line(key);
                if !v.is_empty() {
                    out.push_str(&format!(" | {label}: {v}"));
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A page as chat shows it: a link the app draws as the page's pill.
pub fn page_link(id: &str, name: &str) -> String {
    format!("[{}](/app/object/{id})", name.replace(['[', ']'], ""))
}

/// The first value of a choice property (Model, Voice): a list's first item or a plain string.
pub fn first_choice(fields: &Fields, key: &str) -> String {
    fields
        .get(key)
        .and_then(|v| {
            v.items()
                .first()
                .and_then(|i| i.as_str())
                .or_else(|| v.as_str())
        })
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::types::Value;

    fn row(
        id: &str,
        type_key: &str,
        name: &str,
        updated_at: i64,
        extra: &[(&str, Value)],
    ) -> QueryRow {
        let mut fields: Fields = [
            ("name".to_string(), Value::string(name)),
            ("channel".to_string(), Value::string("sp")),
        ]
        .into();
        for (k, v) in extra {
            fields.insert(k.to_string(), v.clone());
        }
        QueryRow {
            id: id.into(),
            type_key: type_key.into(),
            updated_at,
            fields,
            ..QueryRow::default()
        }
    }

    #[test]
    fn a_request_naming_a_page_ranks_it_first_and_setup_never_shows() {
        let rows = vec![
            row("hunt", "page", "Hunter Overview", 1, &[]),
            row("notes", "page", "Hunting notes", 9, &[]),
            row("agent", "agent", "Hunter Overview", 9, &[]),
            row("other", "page", "Groceries", 9, &[]),
            row("things", "page", "Things to try", 9, &[]),
        ];
        let hits = rank_pages(&rows, "sp", "add this link to the hunter overview", 8);
        // "Hunting notes" shares no word with it; "hunting" finds both, the whole word first.
        let hunting = rank_pages(&rows, "sp", "my hunting", 8);
        assert_eq!(hunting.first().map(|h| h.id.as_str()), Some("notes"));
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            ["hunt"]
        );
        // Two-letter words ("hi", "to") are ignored.
        assert!(rank_pages(&rows, "sp", "hi", 8).is_empty());
        // Another space's page never shows.
        assert!(rank_pages(&rows, "elsewhere", "hunter", 8).is_empty());
    }

    #[test]
    fn a_hand_off_goes_to_the_asked_agent_else_the_pages_else_the_space_agent() {
        let page = row(
            "p",
            "page",
            "P",
            0,
            &[("agent", Value::link("a-page", "agent"))],
        );
        let bare = row("q", "page", "Q", 0, &[]);
        let rows = vec![
            row("a-asked", "agent", "Asked", 0, &[]),
            row("a-page", "agent", "Page's", 0, &[]),
            row("space-agent-sp", "agent", "Sp Space", 0, &[]),
            row("finder-agent-sp", "agent", "Finder", 0, &[]),
        ];
        let pick = |page: &QueryRow, asked: &str| hand_off_agent(&rows, page, "sp", "Sp", asked);
        assert_eq!(pick(&page, "a-asked"), Some(("a-asked".into(), false)));
        assert_eq!(pick(&page, "nobody"), Some(("a-page".into(), true)));
        assert_eq!(pick(&bare, ""), Some(("space-agent-sp".into(), true)));
        // Finder never hands to itself.
        assert_eq!(
            pick(&bare, "finder-agent-sp"),
            Some(("space-agent-sp".into(), true))
        );
    }
}
