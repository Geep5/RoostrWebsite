//! What Jev says of a value it set: how sure it is, which Skill asked, and asking again.

use anyhow::{Result, anyhow};
use roostr_core::{Object, State};
use roostr_rt::Task;
use serde_json::json;

#[derive(Clone, Debug, PartialEq)]
pub struct Judged {
    /// "82% sure", "40% yes".
    pub text: String,
    /// Which Skill set it, for which agent, and when.
    pub title: String,
    /// The Skill whose page is the question.
    pub skill_id: String,
}

/// Jev's note on `object`'s value for `key`, if it set it.
pub fn judged(s: &State, object: &Object, key: &str) -> Option<Judged> {
    let e = object.field("judged")?.entries()?.get(key)?.entries()?;
    let number = |k: &str| e.get(k).and_then(|v| v.as_number());
    let text = match number("probability") {
        Some(p) => format!("{}% yes", (p * 100.).round()),
        None => format!("{}% sure", (number("confidence")? * 100.).round()),
    };
    let skill_id = e.get("skill").and_then(|v| v.string_value.clone()).unwrap_or_default();
    let skill = s
        .store
        .summary(&skill_id)
        .map(|s| s.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "a Jev Skill".into());
    let agent = e
        .get("agent")
        .and_then(|v| s.store.agent(v.as_str()?))
        .map(|a| format!(" ({})", a.name))
        .unwrap_or_default();
    let at = e
        .get("at")
        .and_then(|v| v.int_value)
        .filter(|a| *a != 0)
        .map(|a| format!(" · {}", crate::repeat::fmt_long(a)))
        .unwrap_or_default();
    Some(Judged { text, title: format!("Set by {skill}{agent}{at}"), skill_id })
}

/// Has the Skill answer again, on this computer's harness.
pub fn ask_again(id: &str, key: &str, s: &State) -> Task<Result<()>> {
    let Some(h) = s.harness.clone() else {
        return Task::ready(Err(anyhow!("Roostr isn't running on this computer.")));
    };
    let body = json!({ "object": id, "key": key });
    let asked = s.rt.background(async move { h.post_json("/jev/again", &body).await });
    let id = id.to_string();
    s.rt.spawn(async move |cx| {
        asked.await?;
        cx.update(|s| crate::credentials::changed(&id, s));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::{Fields, Value};

    #[test]
    fn a_probability_says_yes_and_a_confidence_says_sure() {
        let s = State::unopened();
        let note = |k: &str, n: f64| Value::map(Fields::from([(k.into(), Value::float(n)), ("skill".into(), Value::string("sk"))]));
        let mut object = Object::default();
        let notes = Fields::from([("a".into(), note("probability", 0.4)), ("b".into(), note("confidence", 0.816)), ("c".into(), note("other", 1.0))]);
        object.fields.insert("judged".into(), Value::map(notes));
        let of = |key: &str| judged(&s, &object, key);
        assert_eq!(of("a").unwrap().text, "40% yes");
        assert_eq!(of("b").unwrap(), Judged { text: "82% sure".into(), title: "Set by a Jev Skill".into(), skill_id: "sk".into() });
        assert_eq!(of("c"), None);
        assert_eq!(of("d"), None);
    }
}
