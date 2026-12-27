//! Whether what an object links works: its agents, logins, skills and tools.

use std::collections::HashMap;

use anyhow::Result;
use roostr_core::serving::{fetch_machines, machine_name, served_by_machine_id};
use roostr_core::types::{field_str, is_builtin_tool};
use roostr_core::{Fields, State};
use roostr_rt::Task;
use serde_json::json;

use crate::credentials::credential_status_text;

/// The properties whose links have a state to show.
pub const KEYS: [&str; 4] = ["agent", "credentials", "skills", "tools"];

/// What is known of one linked object.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub name: String,
    /// Its state in words.
    pub says: String,
    /// It doesn't work: something is to be fixed.
    pub bad: bool,
}

fn first<'a>(options: &[&'a str]) -> &'a str {
    options.iter().find(|o| !o.is_empty()).copied().unwrap_or_default()
}

/// An id's start, for something that has no name here.
pub fn short(id: &str) -> String {
    format!("{}…", id.chars().take(8).collect::<String>())
}

fn login(fields: &Fields) -> Note {
    let of = |key| field_str(fields, key);
    let status = of("status");
    let who = first(&[of("account"), of("service")]);
    let state = credential_status_text(status);
    Note {
        name: first(&[of("name"), of("service"), "Credential"]).to_string(),
        says: if who.is_empty() { state } else { format!("{who} · {state}") },
        bad: matches!(status, "broken" | "needs_auth"),
    }
}

fn tool(fields: &Fields) -> Note {
    let error = field_str(fields, "error");
    let kind = if is_builtin_tool(fields) { "built-in tool" } else { "tool" };
    Note {
        name: first(&[field_str(fields, "name"), "Tool"]).to_string(),
        says: first(&[error, kind]).to_string(),
        bad: !error.is_empty(),
    }
}

/// `working`: the names of the computers its software works on.
fn skill(fields: &Fields, working: &[String]) -> Note {
    let key = field_str(fields, "key");
    let (says, bad) = match (key.is_empty(), working.is_empty()) {
        (true, _) => ("instructions".to_string(), false),
        (_, false) => (format!("working on {}", working.join(", ")), false),
        _ => ("not working on any computer yet".to_string(), true),
    };
    Note { name: first(&[field_str(fields, "name"), key, "Skill"]).to_string(), says, bad }
}

/// The state of each of `ids`, linked by the property `key` (one of [`KEYS`]). An agent has a
/// note only once it is deleted.
pub fn look(key: &str, ids: Vec<String>, s: &State) -> Task<Result<HashMap<String, Note>>> {
    if ids.is_empty() {
        return Task::ready(Ok(HashMap::new()));
    }
    if key == "agent" {
        return deleted_agents(ids, s);
    }
    let rows = s.store.query_all(json!({ "filters": [{ "key": "id", "condition": "in", "value": ids }] }));
    if key != "skills" {
        let note = if key == "tools" { tool } else { login };
        return s.rt.spawn(async move |_| Ok(rows.await?.into_iter().map(|r| (r.id, note(&r.fields))).collect()));
    }
    let (machines, software) = (fetch_machines(s), s.store.query_all(json!({ "type": "capability" })));
    s.rt.spawn(async move |_| {
        let ((_, machines), software) = (machines.await?, software.await?);
        let mut working: HashMap<&str, Vec<String>> = HashMap::new();
        for c in software.iter().filter(|c| field_str(&c.fields, "status") == "active") {
            let on = served_by_machine_id(&c.fields, &machines);
            let names = working.entry(field_str(&c.fields, "key")).or_default();
            let name = machine_name(&machines, &on);
            if !on.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        let note = |f: &Fields| skill(f, working.get(field_str(f, "key")).map_or(&[], Vec::as_slice));
        Ok(rows.await?.into_iter().map(|r| (r.id, note(&r.fields))).collect())
    })
}

/// Of the agents this device does not list, those that are deleted; the others are still coming.
fn deleted_agents(ids: Vec<String>, s: &State) -> Task<Result<HashMap<String, Note>>> {
    let missing: Vec<String> = ids.into_iter().filter(|id| s.store.agent(id).is_none()).collect();
    if missing.is_empty() {
        return Task::ready(Ok(HashMap::new()));
    }
    let ledger = s.store.fetch_object("__vanished__");
    let asked: Vec<_> = missing.into_iter().map(|id| (s.store.fetch_object(&id), id)).collect();
    s.rt.spawn(async move |_| {
        let ledger = ledger.await.map(|o| o.fields).unwrap_or_default();
        let mut gone = HashMap::new();
        for (object, id) in asked {
            if ledger.contains_key(&format!("vanished:{id}")) || object.await.is_ok_and(|o| o.deleted) {
                let note = Note { name: short(&id), says: "deleted: remove it".into(), bad: true };
                gone.insert(id, note);
            }
        }
        Ok(gone)
    })
}

/// Which computer does an object's work, in words; true when it can't be as asked.
pub fn serving(id: &str, s: &State) -> Task<Result<(String, bool)>> {
    let asked = roostr_core::serving::resolve_serving(id, s);
    s.rt.spawn(async move |_| {
        let (serving, machines) = asked.await?;
        let copy = roostr_core::serving::serving_copy(&serving, &machines);
        Ok((copy.text.strip_prefix("served by ").unwrap_or(&copy.text).to_string(), copy.warning))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::Value;

    fn fields(all: &[(&str, &str)]) -> Fields {
        all.iter().map(|(k, v)| (k.to_string(), Value::string(*v))).collect()
    }

    #[test]
    fn what_does_not_work_is_bad_and_says_why() {
        let login = |status| login(&fields(&[("name", "Mail"), ("account", "me@x.org"), ("status", status)]));
        assert_eq!(login("active"), Note { name: "Mail".into(), says: "me@x.org · Connected".into(), bad: false });
        assert!(login("needs_auth").bad && login("broken").bad && !login("connecting").bad);

        assert!(tool(&fields(&[("name", "t"), ("error", "no such file")])).bad);
        assert!(!tool(&fields(&[("name", "t")])).bad);

        // A Skill with a key needs software; one without is only words.
        let keyed = fields(&[("name", "Browser"), ("key", "browserless")]);
        assert_eq!(skill(&keyed, &[]).says, "not working on any computer yet");
        assert_eq!(skill(&keyed, &["Mac".into()]), Note { name: "Browser".into(), says: "working on Mac".into(), bad: false });
        assert!(!skill(&fields(&[("name", "Tone")]), &[]).bad);
    }
}
