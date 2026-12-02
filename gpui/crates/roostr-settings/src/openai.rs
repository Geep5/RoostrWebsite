//! Settings › OpenAI: one API key for the OpenAI credential of every space
//! this identity owns (`openai-<spaceId>`, service `openai`, the key in
//! `key_api_key`). Finder's voice and generated covers use it. The app
//! writes the synced credentials itself, so it works the same on desktop,
//! web and iOS without a harness.

use std::time::Duration;

use anyhow::Result;
use roostr_core::types::{Fields, QueryRow, Value, field_str};
use roostr_core::{State, api, http};
use roostr_rt::Task;
use serde_json::json;

pub(crate) const SERVICE: &str = "openai";
pub(crate) const KEY_FIELD: &str = "key_api_key";
const CREDENTIAL_TYPE: &str = "credential";
/// A key check that hangs gives up and saves the key unchecked.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// The model list is a few KB; the body is never read beyond its status.
const CHECK_LIMIT: u64 = 4 << 20;

/// The key as the owned spaces' OpenAI credentials hold it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeyStatus {
    /// Spaces this identity owns.
    pub owned: usize,
    /// Owned spaces whose OpenAI credential has a key.
    pub saved: usize,
    /// The distinct last four characters of the saved keys, sorted.
    pub endings: Vec<String>,
}

/// One credential write of a save or a removal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Write {
    /// Set `key_api_key` on this credential.
    Set(String),
    /// The space has no OpenAI credential: make `openai-<space>` with the
    /// key, served by the computer serving the space's other credentials.
    Create {
        space: String,
        served_by: Option<Value>,
    },
}

/// What a key check found.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Check {
    Works,
    /// OpenAI answered 401/403.
    Refused,
    /// No answer, or an answer that says nothing about the key: why.
    Unchecked(String),
}

/// The spaces this identity administers (`SpaceJSON.owner` "").
pub(crate) fn owned_spaces(s: &State) -> Vec<String> {
    s.store
        .channels
        .iter()
        .filter(|c| c.owner.is_empty())
        .map(|c| c.id.clone())
        .collect()
}

fn credentials_of<'a>(creds: &'a [QueryRow], space: &str) -> impl Iterator<Item = &'a QueryRow> {
    creds
        .iter()
        .filter(move |c| field_str(&c.fields, "channel") == space)
}

fn is_openai(c: &QueryRow) -> bool {
    field_str(&c.fields, "service") == SERVICE
}

/// The space's OpenAI credential as the harness picks it
/// (`spaceCredential`): the first active one, else the oldest.
fn space_credential<'a>(creds: &'a [QueryRow], space: &str) -> Option<&'a QueryRow> {
    let mut mine: Vec<&QueryRow> = credentials_of(creds, space)
        .filter(|c| is_openai(c))
        .collect();
    mine.sort_by_key(|c| c.created_at);
    mine.iter()
        .find(|c| field_str(&c.fields, "status") == "active")
        .or(mine.first())
        .copied()
}

fn last4(key: &str) -> String {
    let n = key.chars().count();
    key.chars().skip(n.saturating_sub(4)).collect()
}

pub(crate) fn status(owned: &[String], creds: &[QueryRow]) -> KeyStatus {
    let mut endings: Vec<String> = Vec::new();
    let mut saved = 0;
    for space in owned {
        let key = space_credential(creds, space).map_or("", |c| field_str(&c.fields, KEY_FIELD));
        if key.is_empty() {
            continue;
        }
        saved += 1;
        let end = last4(key);
        if !endings.contains(&end) {
            endings.push(end);
        }
    }
    endings.sort();
    KeyStatus {
        owned: owned.len(),
        saved,
        endings,
    }
}

/// The writes that put `key` on every owned space's OpenAI credential, or
/// (`key` "") clear every key on them. A credential that already holds the
/// key is left alone; shared spaces are never touched.
pub(crate) fn writes(owned: &[String], creds: &[QueryRow], key: &str) -> Vec<Write> {
    let mut out = Vec::new();
    for space in owned {
        if key.is_empty() {
            out.extend(
                credentials_of(creds, space)
                    .filter(|c| is_openai(c) && !field_str(&c.fields, KEY_FIELD).is_empty())
                    .map(|c| Write::Set(c.id.clone())),
            );
            continue;
        }
        match space_credential(creds, space) {
            Some(c) if field_str(&c.fields, KEY_FIELD) == key => {}
            Some(c) => out.push(Write::Set(c.id.clone())),
            None => {
                let served_by = credentials_of(creds, space)
                    .filter_map(|c| c.fields.get("served_by"))
                    .find(|v| **v != Value::default() && v.as_str() != Some(""))
                    .cloned();
                out.push(Write::Create {
                    space: space.clone(),
                    served_by,
                });
            }
        }
    }
    out
}

/// The section's status line: how many owned spaces hold a key and the
/// key's last four characters - never the key.
pub(crate) fn status_line(status: &KeyStatus) -> String {
    let spaces = |n: usize| {
        if n == 1 {
            "1 space".to_string()
        } else {
            format!("{n} spaces")
        }
    };
    if status.owned == 0 {
        return "You own no spaces yet".into();
    }
    if status.saved == 0 {
        return "No key yet".into();
    }
    let in_spaces = if status.saved == status.owned {
        spaces(status.saved)
    } else {
        format!("{} of {}", status.saved, spaces(status.owned))
    };
    format!(
        "Saved in {in_spaces} · key ending {}",
        status.endings.join(", ")
    )
}

fn credentials(s: &State) -> Task<Result<Vec<QueryRow>>> {
    api::query_all(
        json!({ "filters": [{ "key": "typeKey", "condition": "equal", "value": CREDENTIAL_TYPE }] }),
        s,
    )
}

/// The owned spaces' key status.
pub(crate) fn load(s: &mut State) -> Task<Result<KeyStatus>> {
    let owned = owned_spaces(s);
    let creds = credentials(s);
    s.rt.spawn(async move |_| Ok(status(&owned, &creds.await?)))
}

/// Where OpenAI answers: `OPENAI_BASE_URL` (as the harness reads it - the
/// tests' fake server) on a desktop, else api.openai.com.
fn base_url() -> String {
    #[cfg(not(target_family = "wasm"))]
    if let Ok(base) = std::env::var("OPENAI_BASE_URL")
        && !base.is_empty()
    {
        return base.trim_end_matches('/').to_string();
    }
    "https://api.openai.com".into()
}

/// Asks OpenAI for its model list with `key` (the browser can: the API
/// allows any origin).
pub(crate) fn check(s: &State, key: &str) -> Task<Check> {
    let url = format!("{}/v1/models", base_url());
    let auth = format!("Bearer {key}");
    s.rt.background(async move {
        match http::get(
            &url,
            &[("Authorization", &auth)],
            Some(CHECK_TIMEOUT),
            CHECK_LIMIT,
        )
        .await
        {
            Ok(res) if res.status == 401 || res.status == 403 => Check::Refused,
            Ok(res) if (200..300).contains(&res.status) => Check::Works,
            Ok(res) => Check::Unchecked(format!("OpenAI answered {}", res.status)),
            Err(error) => Check::Unchecked(format!("{error:#}")),
        }
    })
}

/// Puts `key` on every owned space's OpenAI credential (`key` "" clears
/// them); resolves to how many credentials it wrote.
pub(crate) fn write(s: &mut State, key: String) -> Task<Result<usize>> {
    let owned = owned_spaces(s);
    let creds = credentials(s);
    s.rt.spawn(async move |cx| {
        let plan = writes(&owned, &creds.await?, &key);
        let tasks: Vec<Task<Result<()>>> =
            cx.update(|s| plan.into_iter().map(|w| apply(w, &key, s)).collect());
        let n = tasks.len();
        for task in tasks {
            task.await?;
        }
        Ok(n)
    })
}

fn apply(write: Write, key: &str, s: &mut State) -> Task<Result<()>> {
    match write {
        Write::Set(id) => {
            let task = api::note::set_field(&id, KEY_FIELD, Value::string(key), s);
            s.rt.spawn(async move |_| task.await.map(drop))
        }
        Write::Create { space, served_by } => {
            let mut fields = Fields::new();
            fields.insert("channel".into(), Value::string(space.as_str()));
            fields.insert("service".into(), Value::string(SERVICE));
            fields.insert(KEY_FIELD.into(), Value::string(key));
            if let Some(served_by) = served_by {
                fields.insert("served_by".into(), served_by);
            }
            let id = format!("{SERVICE}-{space}");
            let first = create(Some(&id), &fields, s);
            s.rt.spawn(async move |cx| match first.await {
                // A person deleted `openai-<space>` for good: the id stays
                // retired, a fresh one holds the key.
                Err(error) if error.to_string().contains("was deleted") => {
                    cx.update(|s| create(None, &fields, s)).await
                }
                other => other,
            })
        }
    }
}

fn create(id: Option<&str>, fields: &Fields, s: &mut State) -> Task<Result<()>> {
    let mut params = json!({
        "name": "OpenAI",
        "type_key": CREDENTIAL_TYPE,
        "fields": serde_json::to_value(fields).expect("serializable"),
    });
    if let Some(id) = id {
        params["id"] = json!(id);
    }
    let serde_json::Value::Object(params) = params else {
        unreachable!("an object")
    };
    let task = api::mutate("create", params, s);
    s.rt.spawn(async move |_| task.await.map(drop))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cred(id: &str, space: &str, service: &str, extra: &[(&str, &str)]) -> QueryRow {
        let mut fields = Fields::new();
        fields.insert("channel".into(), Value::string(space));
        fields.insert("service".into(), Value::string(service));
        for (k, v) in extra {
            fields.insert((*k).into(), Value::string(*v));
        }
        QueryRow {
            id: id.into(),
            type_key: CREDENTIAL_TYPE.into(),
            fields,
            ..QueryRow::default()
        }
    }

    fn owned() -> Vec<String> {
        vec!["a".into(), "b".into()]
    }

    fn creds() -> Vec<QueryRow> {
        vec![
            cred("openai-a", "a", SERVICE, &[]),
            cred("anthropic-b", "b", "anthropic", &[("served_by", "mac-1")]),
            // A shared space's credential: never written.
            cred("openai-c", "c", SERVICE, &[]),
        ]
    }

    #[test]
    fn a_save_writes_each_owned_space_and_creates_the_missing_credential() {
        assert_eq!(
            writes(&owned(), &creds(), "sk-new"),
            vec![
                Write::Set("openai-a".into()),
                Write::Create {
                    space: "b".into(),
                    served_by: Some(Value::string("mac-1")),
                },
            ]
        );
    }

    #[test]
    fn a_credential_already_holding_the_key_is_left_alone() {
        let creds = vec![cred("openai-a", "a", SERVICE, &[(KEY_FIELD, "sk-new")])];
        assert_eq!(writes(&["a".into()], &creds, "sk-new"), vec![]);
    }

    #[test]
    fn a_removal_clears_only_owned_credentials_that_hold_a_key() {
        let creds = vec![
            cred("openai-a", "a", SERVICE, &[(KEY_FIELD, "sk-1234")]),
            cred("openai-b", "b", SERVICE, &[]),
            cred("openai-c", "c", SERVICE, &[(KEY_FIELD, "sk-1234")]),
        ];
        assert_eq!(
            writes(&owned(), &creds, ""),
            vec![Write::Set("openai-a".into())]
        );
    }

    #[test]
    fn the_status_counts_owned_spaces_and_shows_only_the_last_four() {
        let creds = vec![
            cred("openai-a", "a", SERVICE, &[(KEY_FIELD, "sk-aaaa1234")]),
            cred("openai-b", "b", SERVICE, &[]),
            cred("openai-c", "c", SERVICE, &[(KEY_FIELD, "sk-cccc9999")]),
        ];
        assert_eq!(
            status(&owned(), &creds),
            KeyStatus {
                owned: 2,
                saved: 1,
                endings: vec!["1234".into()],
            }
        );
        let line = status_line(&status(&owned(), &creds));
        assert_eq!(line, "Saved in 1 of 2 spaces · key ending 1234");
        assert!(!line.contains("aaaa"), "{line}");
        let none = KeyStatus {
            owned: 3,
            ..KeyStatus::default()
        };
        assert_eq!(status_line(&none), "No key yet");
    }

    #[test]
    fn the_active_credential_wins_over_an_older_one() {
        let mut old = cred("openai-old", "a", SERVICE, &[]);
        old.created_at = 1;
        let mut active = cred("openai-a", "a", SERVICE, &[("status", "active")]);
        active.created_at = 2;
        assert_eq!(
            writes(&["a".into()], &[old, active], "sk-x"),
            vec![Write::Set("openai-a".into())]
        );
    }
}
