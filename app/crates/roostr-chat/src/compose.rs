//! A message being written: the `@agent` or `!object` at the caret, who a text addresses, and
//! the text as it is sent.

use std::collections::HashMap;
use std::ops::Range;

use roostr_core::{ObjectSummary, Store};

use crate::threads::ObjectAgentOption;

/// An object linked into the next message with `!Name`.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectTag {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub type_key: String,
}

/// An open `@…` / `!…` menu: the byte offset of its sigil and the text typed after it.
#[derive(Clone, Debug, PartialEq)]
pub struct TagQuery {
    pub start: usize,
    pub query: String,
}

/// `(?:^|\s)<sigil>([^<forbid>]*)$` over the text before the caret.
pub fn tag_query(before: &str, sigil: char, forbid: &[char]) -> Option<TagQuery> {
    let at = before.rfind(sigil)?;
    let query = &before[at + sigil.len_utf8()..];
    if query.contains(forbid) {
        return None;
    }
    if at > 0
        && !before[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        return None;
    }
    Some(TagQuery {
        start: at,
        query: query.to_string(),
    })
}

/// JS `\w` (no unicode flag).
pub fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `name.replace(/\(.*?\)/g, "")`, then the first and last words' first letters, uppercase.
pub fn initials_of(name: &str) -> String {
    let mut stripped = String::new();
    let mut rest = name;
    while let Some(open) = rest.find('(') {
        match rest[open..].find(')') {
            Some(close) => {
                stripped.push_str(&rest[..open]);
                rest = &rest[open + close + 1..];
            }
            None => break,
        }
    }
    stripped.push_str(rest);
    let words: Vec<&str> = stripped.split_whitespace().collect();
    let first = words.first().and_then(|w| w.chars().next());
    let last = if words.len() > 1 {
        words.last().and_then(|w| w.chars().next())
    } else {
        None
    };
    first
        .into_iter()
        .chain(last)
        .collect::<String>()
        .to_uppercase()
}

/// The tag a message's origin shows: that object's name, or none when the object is gone or
/// is this chat's own object (a repeat posting in its own chat would only link to the page
/// already open).
pub fn origin_label(id: &str, here: &str, store: &Store) -> Option<String> {
    if id == here {
        return None;
    }
    store.summary(id).map(|s| {
        if s.name.is_empty() {
            "Untitled".to_string()
        } else {
            s.name.clone()
        }
    })
}

/// Where `text` has `sigil` + `name` as a whole name ("@Ann" is not in "@Anne").
fn names(text: &str, sigil: char, name: &str) -> bool {
    let label = format!("{sigil}{name}");
    !name.is_empty()
        && text
            .match_indices(&label)
            .any(|(at, _)| !text[at + label.len()..].starts_with(is_word_char))
}

/// The agents `text` addresses, in the order the options come.
pub fn addressed(text: &str, options: &[ObjectAgentOption]) -> Vec<ObjectAgentOption> {
    options
        .iter()
        .filter(|o| names(text, '@', &o.agent_name))
        .cloned()
        .collect()
}

/// The `@agents` and `!objects` a text names, in order: where, and which one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tag<'a> {
    Agent(&'a ObjectAgentOption),
    Object(&'a ObjectTag),
}

pub fn tags_in<'a>(
    text: &str,
    agents: &'a [ObjectAgentOption],
    objects: &'a [ObjectTag],
) -> Vec<(Range<usize>, Tag<'a>)> {
    let agents = agents.iter().map(|a| (a.agent_name.as_str(), '@', Tag::Agent(a)));
    let objects = objects.iter().map(|o| (o.name.as_str(), '!', Tag::Object(o)));
    let mut known: Vec<_> = agents.chain(objects).filter(|(name, ..)| !name.is_empty()).collect();
    // "@Grant Email" is not "@Grant" and a word.
    known.sort_by_key(|(name, ..)| std::cmp::Reverse(name.len()));
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(['@', '!']).map(|at| from + at) {
        let sigil = text[at..].chars().next().unwrap_or_default();
        let rest = &text[at + 1..];
        let hit = known.iter().find(|(name, of, _)| {
            *of == sigil && rest.strip_prefix(name).is_some_and(|r| !r.starts_with(is_word_char))
        });
        from = at + 1;
        if let Some((name, _, tag)) = hit {
            from += name.len();
            out.push((at..from, *tag));
        }
    }
    out
}

/// The agents an `@query` offers: those not addressed yet.
pub fn agents_for(
    query: &str,
    text: &str,
    options: &[ObjectAgentOption],
) -> Vec<ObjectAgentOption> {
    // "@Grant Email " (a space typed after the name) still lists it.
    let q = query.trim_end().to_lowercase();
    options
        .iter()
        .filter(|o| q.is_empty() || o.agent_name.to_lowercase().contains(&q))
        .filter(|o| o.agent_name.to_lowercase() == q || !names(text, '@', &o.agent_name))
        .take(8)
        .cloned()
        .collect()
}

/// The objects of `space` a `!query` offers, the ones opened last first (`opened`: each one's
/// place in the recently opened).
pub fn objects_for(
    query: &str,
    space: &str,
    tagged: &[ObjectTag],
    opened: &HashMap<String, usize>,
    store: &Store,
) -> Vec<ObjectTag> {
    let q = query.trim().to_lowercase();
    let first = store.channels.first().map(|c| c.id.as_str()).unwrap_or("");
    let mut rows: Vec<&ObjectSummary> = store
        .summaries
        .iter()
        .filter(|o| {
            let of = if o.channel_id.is_empty() { first } else { &o.channel_id };
            of == space && !o.name.trim().is_empty()
        })
        .filter(|o| !tagged.iter().any(|t| t.id == o.id))
        .filter(|o| q.is_empty() || o.name.to_lowercase().contains(&q))
        .collect();
    let rank = |o: &ObjectSummary| opened.get(&o.id).copied().unwrap_or(usize::MAX);
    rows.sort_by(|a, b| rank(a).cmp(&rank(b)).then(b.updated_at.cmp(&a.updated_at)));
    rows.into_iter()
        .take(50)
        .map(|o| ObjectTag {
            id: o.id.clone(),
            name: o.name.trim().to_string(),
            icon: o.icon.clone(),
            type_key: o.type_key.clone(),
        })
        .collect()
}

/// `text` with what the caret is writing (`at`) replaced by `label` and one space, and where
/// the caret goes.
pub fn completed(text: &str, at: &TagQuery, label: &str) -> (String, usize) {
    let end = (at.start + 1 + at.query.len()).min(text.len());
    let rest = &text[end..];
    let gap = if rest.starts_with(' ') { "" } else { " " };
    (
        format!("{}{label}{gap}{rest}", &text[..at.start]),
        at.start + label.len() + 1,
    )
}

/// The message as sent: every live `!Name` becomes a link to its object.
pub fn linked(text: &str, tagged: &[ObjectTag]) -> String {
    if tagged.is_empty() {
        return text.to_string();
    }
    let mut names: Vec<&str> = tagged
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    names.dedup();
    let mut out = String::new();
    let mut i = 0;
    let mut copied = 0;
    let bytes = text.as_bytes();
    while i < text.len() {
        let at_boundary = i == 0
            || text[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if bytes[i] == b'!' && at_boundary {
            let after = &text[i + 1..];
            if let Some(name) = names
                .iter()
                .find(|n| after.starts_with(**n) && !after[n.len()..].starts_with(is_word_char))
                && let Some(tag) = tagged.iter().find(|t| t.name == *name)
            {
                out.push_str(&text[copied..i]);
                out.push_str(&format!(
                    "[{}](/app/object/{})",
                    tag.name.replace(['[', ']'], ""),
                    tag.id
                ));
                i += 1 + name.len();
                copied = i;
                continue;
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::AgentEndpoint;

    fn agent(name: &str) -> ObjectAgentOption {
        ObjectAgentOption {
            endpoint: AgentEndpoint { object_id: "page".into(), agent_id: name.into() },
            name: "Page".into(),
            agent_name: name.into(),
            icon: String::new(),
        }
    }

    #[test]
    fn a_text_addresses_whole_names() {
        let options = [agent("Ann"), agent("Anne"), agent("Grant Email")];
        let to = |text: &str| -> Vec<String> {
            addressed(text, &options).into_iter().map(|o| o.agent_name).collect()
        };
        assert_eq!(to("@Anne hi"), ["Anne"]);
        assert_eq!(to("hey @Grant Email, @Ann?"), ["Ann", "Grant Email"]);
        assert!(to("Ann").is_empty());
    }

    #[test]
    fn the_tags_of_a_text_are_found_where_they_are() {
        let agents = [agent("Grant"), agent("Grant Email")];
        let plan = ObjectTag { id: "x".into(), name: "Plan 🐓".into(), icon: String::new(), type_key: "page".into() };
        let text = "é @Grant Email, see !Plan 🐓 and @Grants or @Grant!";
        let found = tags_in(text, &agents, std::slice::from_ref(&plan));
        let names: Vec<&str> = found.iter().map(|(at, _)| &text[at.clone()]).collect();
        assert_eq!(names, ["@Grant Email", "!Plan 🐓", "@Grant"]);
        assert_eq!(found[0].1, Tag::Agent(&agents[1]));
        assert_eq!(found[1].1, Tag::Object(&plan));
    }

    #[test]
    fn a_pick_replaces_what_was_typed() {
        let text = "ask @gra about it";
        let at = tag_query(&text[..8], '@', &['@', '\n']).expect("a query");
        assert_eq!(completed(text, &at, "@Grant Email"), ("ask @Grant Email about it".into(), 17));
        let at = tag_query("@gra", '@', &['@', '\n']).expect("a query");
        assert_eq!(completed("@gra", &at, "@Grant Email"), ("@Grant Email ".into(), 13));
    }

    #[test]
    fn a_tagged_object_is_sent_as_its_link() {
        let tag = ObjectTag { id: "x1".into(), name: "Plan".into(), icon: String::new(), type_key: "page".into() };
        assert_eq!(linked("see !Plan, not !Planet", &[tag]), "see [Plan](/app/object/x1), not !Planet");
    }
}
