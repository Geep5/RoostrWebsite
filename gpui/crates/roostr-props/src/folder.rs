//! An agent's Project folder: which computer it must be on, and how that computer sees it.

use anyhow::{Result, anyhow};
use roostr_core::types::{field_str, guest_agents};
use roostr_core::{Object, State};
use roostr_rt::Task;
use serde_json::{Value as Json, json};

/// The computer an object's Project folder must be on: its own Served by, else (an object
/// agents work on) the first of its agents that has one.
pub fn folder_computer(object: &Object, s: &State) -> String {
    let own = field_str(&object.fields, "served_by");
    if !own.is_empty() || object.type_key == "agent" {
        return own.to_string();
    }
    let served = |id: &String| s.store.agent(id).map(|a| a.served_by.clone());
    guest_agents(&object.fields)
        .iter()
        .filter_map(served)
        .find(|m| !m.is_empty())
        .unwrap_or_default()
}

/// Asks this computer's harness how it sees `path`: whether it is there, and what to say.
pub fn check(path: &str, s: &State) -> Task<Result<(bool, String)>> {
    let Some(h) = s.harness.clone() else {
        return Task::ready(Err(anyhow!("Roostr isn't running on this computer.")));
    };
    let body = json!({ "path": path });
    s.rt.background(async move {
        let r = h.post_json("/workspace/check", &body).await?;
        let said = |k: &str| r.get(k).and_then(Json::as_str);
        Ok(match r.get("ok").and_then(Json::as_bool) {
            Some(true) => (true, said("summary").unwrap_or_default().to_string()),
            _ => (false, said("error").unwrap_or("Not found").to_string()),
        })
    })
}

/// Opens the folder window of this computer; none when it was closed.
pub fn choose(s: &State) -> Task<Result<Option<String>>> {
    let Some(h) = s.harness.clone() else {
        return Task::ready(Err(anyhow!("Roostr isn't running on this computer.")));
    };
    s.rt.background(async move {
        let r = h.post_json("/workspace/pick", &json!({})).await?;
        let said = |k: &str| r.get(k).and_then(Json::as_str).map(str::to_string);
        match (said("path"), said("error")) {
            (None, Some(why)) => Err(anyhow!(why)),
            (path, _) => Ok(path),
        }
    })
}

/// Where the folder must be, when it can't be chosen here.
pub fn where_note(is_agent: bool, served: bool) -> &'static str {
    match (is_agent, served) {
        (true, true) => "The folder must be on this agent's computer; it checks it there, and a problem shows on its Error.",
        (false, true) => "The folder must be on the computer this object's agents run on; it's checked there, and a problem shows on this object's Error.",
        (true, false) => "Set Served by first - the folder must be on that computer.",
        (false, false) => "Its agents need a Served by first - the folder must be on that computer.",
    }
}

/// What a Project folder does.
pub fn about(is_agent: bool) -> &'static str {
    if is_agent {
        "Optional. When set, the agent works there: it's told the folder is its project (and its git repo), reads its AGENTS.md, and its shell starts there."
    } else {
        "Optional. When set, this object's agents work there for it, instead of their own Project folder: they're told it's the project (and its git repo), read its AGENTS.md, and their shell starts there."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::store::AgentRef;
    use roostr_core::{Fields, Value};

    #[test]
    fn an_object_s_folder_is_on_its_agents_computer() {
        let mut s = State::unopened();
        let agent = |id: &str, on: &str| AgentRef {
            id: id.into(),
            name: id.into(),
            icon: String::new(),
            channel: String::new(),
            chat_color: String::new(),
            served_by: on.into(),
        };
        s.store.agents = vec![agent("a", ""), agent("b", "mac")];
        let mut object = Object { type_key: "task".into(), ..Object::default() };
        let links = ["a", "b"].map(|id| Value::link(id, "agent")).to_vec();
        object.fields = Fields::from([("agent".to_string(), Value::values(links))]);
        assert_eq!(folder_computer(&object, &s), "mac");
        object.fields.insert("served_by".into(), Value::string("mini"));
        assert_eq!(folder_computer(&object, &s), "mini");
        // An agent's is its own, whoever else it names.
        object.fields.remove("served_by");
        object.type_key = "agent".into();
        assert_eq!(folder_computer(&object, &s), "");
    }
}
