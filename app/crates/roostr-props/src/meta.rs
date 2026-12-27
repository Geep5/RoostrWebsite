//! The line under an object's title: its type, who runs it, and what links to it.

use anyhow::Result;
use roostr_core::objects::{builtin_glyph, kind_name};
use roostr_core::repeat::describe_repeat;
use roostr_core::types::{guest_agents, repeat_of};
use roostr_core::{Fields, Object, QueryRow, State, api};
use roostr_rt::Task;
use serde_json::json;

/// An object's type: the type object to open (none for a built-in kind), its icon and name.
#[derive(Clone, Debug, PartialEq)]
pub struct Kind {
    pub id: Option<String>,
    pub icon: String,
    pub name: String,
}

pub fn kind(object: &Object, space: &str, s: &State) -> Kind {
    let def = s.store.types.iter().find(|t| t.key == object.type_key && t.space == space);
    let own = |text: Option<&String>| text.filter(|t| !t.is_empty()).cloned();
    Kind {
        id: def.map(|t| t.id.clone()),
        icon: own(def.map(|t| &t.icon)).unwrap_or_else(|| builtin_glyph(&object.type_key).to_string()),
        name: own(def.map(|t| &t.name)).unwrap_or_else(|| kind_name(&object.type_key)),
    }
}

/// Who runs an object that repeats; no `id` while it has no agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Runner {
    pub id: Option<String>,
    pub icon: String,
    pub name: String,
    /// Who runs it and when, in full.
    pub says: String,
}

pub fn runner(object: &Object, s: &State) -> Option<Runner> {
    let when = describe_repeat(&repeat_of(&object.fields)?);
    let mut ids = guest_agents(&object.fields);
    if let Some(a) = object.field("assignee") {
        ids.extend(guest_agents(&Fields::from([("agent".to_string(), a.clone())])));
    }
    let Some(id) = ids.into_iter().next() else {
        return Some(Runner {
            id: None,
            icon: "↻".into(),
            name: "Repeats".into(),
            says: format!("Repeats · {when} · no agent: add one to its Agent property"),
        });
    };
    let agent = s.store.agent(&id);
    let icon = agent.map(|a| a.icon.clone()).filter(|i| !i.is_empty()).unwrap_or_else(|| "🤖".into());
    let name = agent
        .map(|a| a.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("{}…", id.chars().take(8).collect::<String>()));
    Some(Runner { says: format!("{name} runs this · {when}"), id: Some(id), icon, name })
}

/// The objects that link to `id`: the engine's `$links` holds every link field, list of links
/// and collection membership.
pub fn backlinks(id: &str, s: &mut State) -> Task<Result<Vec<QueryRow>>> {
    let found = api::query_all(
        json!({ "filters": [{ "key": "$links", "condition": "in", "value": [id] }] }),
        s,
    );
    let id = id.to_string();
    s.rt.spawn(async move |_| {
        let mut rows = found.await?;
        rows.retain(|r| r.id != id);
        Ok(rows)
    })
}

pub fn backlinks_label(n: usize) -> String {
    format!("{n} backlink{}", if n == 1 { "" } else { "s" })
}
