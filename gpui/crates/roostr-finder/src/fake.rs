//! A vault in memory and a Claude on this computer: Finder tried without a store, a model or a
//! voice service.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Once};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use roostr_core::types::{
    Block, BlockContent, CustomContent, Object, ObjectSummary, QueryResult, QueryRow, RelationDef, Settings, Space,
    Value, field_str,
};
use roostr_core::{Backend, BackendEvent, JsonMap, State};
use roostr_rt::{BoxFuture, BoxStream, boxed, boxed_stream};
use serde_json::{Value as Json, json};

/// The person whose vault it is.
pub const ME: &str = "me";
pub const SPACE: &str = "sp";
pub const FINDER: &str = "finder-agent-sp";

/// One space, "Personal", with its Finder, an agent and two pages.
#[derive(Clone, Default)]
pub struct Vault(Arc<Held>);

#[derive(Default)]
struct Held {
    objects: Mutex<BTreeMap<String, Object>>,
    writes: AtomicUsize,
    /// Why writes are refused, when they are.
    refusing: Mutex<Option<String>>,
}

impl Vault {
    pub fn new() -> Self {
        let vault = Self::default();
        let named = |name: &str| vec![("name", Value::string(name)), ("channel", Value::string(SPACE))];
        vault.put("hunt", "page", named("Hunter Overview"));
        vault.put("groceries", "page", named("Groceries"));
        vault.put("space-agent-sp", "agent", named("Personal Space"));
        vault.put("writer", "agent", named("Writer"));
        let mut finder = named("Finder");
        finder.push(("credentials", Value::link("claude", "credentials")));
        vault.put(FINDER, "agent", finder);
        vault.put(SPACE, "channel", vec![("name", Value::string("Personal"))]);
        vault
    }

    pub fn put(&self, id: &str, type_key: &str, fields: Vec<(&str, Value)>) {
        let object = Object {
            id: id.into(),
            type_key: type_key.into(),
            fields: fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            updated_at: roostr_chat::live::now_ms(),
            ..Object::default()
        };
        self.0.objects.lock().insert(id.into(), object);
    }

    /// Gives the Finder agent a key for Claude.
    pub fn sign_in(&self) {
        let fields = vec![
            ("name", Value::string("Anthropic")),
            ("service", Value::string("anthropic")),
            ("key_api_key", Value::string("sk-test")),
        ];
        self.put("claude", "credential", fields);
    }

    pub fn refuse(&self, why: Option<&str>) {
        *self.0.refusing.lock() = why.map(str::to_string);
    }

    pub fn object(&self, id: &str) -> Option<Object> {
        self.0.objects.lock().get(id).cloned()
    }

    pub fn edit(&self, id: &str, change: impl FnOnce(&mut Object)) {
        change(self.0.objects.lock().get_mut(id).expect("in the vault"));
    }

    /// The Finder sessions, oldest first.
    pub fn sessions(&self) -> Vec<String> {
        let objects = self.0.objects.lock();
        objects.values().filter(|o| o.type_key == crate::pages::SESSION_TYPE).map(|o| o.id.clone()).collect()
    }

    /// An object's chat: who said what.
    pub fn chat(&self, id: &str) -> Vec<(String, String)> {
        let object = self.object(id).unwrap_or_default();
        let lines = object.blocks.into_iter().filter_map(|b| b.content.custom).filter(|c| c.content_type == "chat");
        let metas = lines.filter_map(|c| c.meta);
        metas.map(|m| (m["author"].clone(), m["text"].clone())).collect()
    }

    /// An app on this vault, its tabs and settings its own.
    pub fn state(&self) -> State {
        static OWN: Once = Once::new();
        OWN.call_once(|| {
            let kept = std::env::temp_dir().join(format!("roostr-finder-test-{}.json", std::process::id()));
            // SAFETY: set once, before any app of this test binary reads it.
            unsafe { std::env::set_var("ROOSTR_UI_STATE", kept) };
        });
        State::new(Arc::new(self.clone()), None)
    }

    fn write(&self, action: &str, params: &JsonMap) -> Result<JsonMap> {
        if let Some(why) = self.0.refusing.lock().clone() {
            return Err(anyhow!(why));
        }
        let text = |k: &str| params.get(k).and_then(Json::as_str).unwrap_or_default().to_string();
        let mut objects = self.0.objects.lock();
        let id = format!("made-{:04}", self.0.writes.fetch_add(1, Ordering::Relaxed));
        match action {
            "create" => {
                let mut fields: roostr_core::types::Fields =
                    serde_json::from_value(params.get("fields").cloned().unwrap_or(json!({})))?;
                fields.insert("name".into(), Value::string(text("name")));
                let object = Object {
                    id: id.clone(),
                    type_key: text("type_key"),
                    fields,
                    updated_at: roostr_chat::live::now_ms(),
                    ..Object::default()
                };
                objects.insert(id.clone(), object);
            }
            "chat_post" => {
                let author = Some(text("as_author")).filter(|a| !a.is_empty()).unwrap_or_else(|| ME.to_string());
                let object = objects.get_mut(&text("object_id")).ok_or_else(|| anyhow!("no such object"))?;
                let ts = roostr_chat::live::now_ms() + object.blocks.len() as i64;
                let meta = [("author", author), ("ts", ts.to_string()), ("text", text("text"))];
                if object.blocks.is_empty() {
                    object.blocks.push(Block {
                        id: roostr_chat::chat::DISCUSSION.into(),
                        content: custom("discussion", BTreeMap::new()),
                        ..Block::default()
                    });
                }
                object.blocks[0].children_ids.push(id.clone());
                let meta = meta.map(|(k, v)| (k.to_string(), v)).into();
                object.blocks.push(Block { id: id.clone(), content: custom("chat", meta), ..Block::default() });
            }
            "set_field" => {
                let object = objects.get_mut(&text("object_id")).ok_or_else(|| anyhow!("no such object"))?;
                object.fields.insert(text("key"), serde_json::from_value(params["value"].clone())?);
            }
            "delete" => {
                objects.remove(&text("object_id"));
            }
            _ => {}
        }
        Ok(serde_json::from_value(json!({ "id": id }))?)
    }
}

fn custom(kind: &str, meta: BTreeMap<String, String>) -> BlockContent {
    let custom = CustomContent { content_type: kind.into(), meta: Some(meta.into_iter().collect()), data: None };
    BlockContent { custom: Some(custom), ..BlockContent::default() }
}

fn ready<T: Send + 'static>(v: T) -> BoxFuture<T> {
    boxed(std::future::ready(v))
}

impl Backend for Vault {
    fn describe(&self) -> String {
        "a vault in memory".into()
    }

    fn settings(&self) -> BoxFuture<Result<Settings>> {
        ready(Ok(Settings { has_key: true, author_id: ME.into(), ..Settings::default() }))
    }

    fn objects(&self) -> BoxFuture<Result<Vec<ObjectSummary>>> {
        let objects = self.0.objects.lock();
        let summary = |o: &Object| ObjectSummary {
            id: o.id.clone(),
            type_key: o.type_key.clone(),
            name: o.name().into(),
            channel_id: o.field_str("channel").into(),
            updated_at: o.updated_at,
            ..ObjectSummary::default()
        };
        ready(Ok(objects.values().map(summary).collect()))
    }

    fn object(&self, id: &str) -> BoxFuture<Result<Object>> {
        ready(Vault::object(self, id).ok_or_else(|| anyhow!("no such object")))
    }

    fn channels(&self) -> BoxFuture<Result<Vec<Space>>> {
        ready(Ok(vec![Space { id: SPACE.into(), name: "Personal".into(), created_at: 1, ..Space::default() }]))
    }

    fn relations(&self) -> BoxFuture<Result<Vec<RelationDef>>> {
        ready(Ok(Vec::new()))
    }

    fn query(&self, body: &Json) -> BoxFuture<Result<QueryResult>> {
        let objects = self.0.objects.lock();
        let filters = body["filters"].as_array();
        let space = filters.into_iter().flatten().find(|f| f["key"] == "channel").and_then(|f| f["value"].as_str());
        let records: Vec<QueryRow> = objects
            .values()
            .filter(|o| body["type"].as_str().is_none_or(|t| t == o.type_key))
            .filter(|o| space.is_none_or(|s| field_str(&o.fields, "channel") == s))
            .map(|o| QueryRow {
                id: o.id.clone(),
                type_key: o.type_key.clone(),
                updated_at: o.updated_at,
                fields: o.fields.clone(),
                ..QueryRow::default()
            })
            .collect();
        ready(Ok(QueryResult { total: records.len() as u64, records }))
    }

    fn mutate(&self, action: &str, params: JsonMap) -> BoxFuture<Result<JsonMap>> {
        ready(self.write(action, &params))
    }

    fn serving(&self, _: &[String]) -> BoxFuture<Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }

    fn sync_digest(&self) -> BoxFuture<Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }

    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        boxed_stream(futures::stream::pending())
    }
}

/// A Claude that gives set replies, one per question, and remembers the questions.
pub struct Claude {
    url: String,
    asked: Arc<Mutex<Vec<Json>>>,
}

impl Claude {
    /// Answers with `replies` (each the `content` of a message), then with an error.
    pub fn new(replies: Vec<Json>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let url = format!("http://{}/v1/messages", listener.local_addr().expect("an address"));
        let asked: Arc<Mutex<Vec<Json>>> = Arc::default();
        let heard = asked.clone();
        std::thread::spawn(move || {
            let mut replies = replies.into_iter();
            for stream in listener.incoming() {
                let mut stream = stream.expect("a connection");
                let mut reader = BufReader::new(stream.try_clone().expect("a connection"));
                let (mut line, mut length, mut key) = (String::new(), 0, String::new());
                while reader.read_line(&mut line).expect("a header") > 2 {
                    if let Some((name, value)) = line.trim().split_once(": ") {
                        match name.to_ascii_lowercase().as_str() {
                            "content-length" => length = value.parse().expect("a length"),
                            "x-api-key" => key = value.to_string(),
                            _ => {}
                        }
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).expect("a body");
                let mut body: Json = serde_json::from_slice(&body).expect("JSON");
                body["key"] = json!(key);
                heard.lock().push(body);
                let (status, reply) = match replies.next() {
                    Some(content) => ("200 OK", json!({ "content": content })),
                    None => ("529 Overloaded", json!({ "error": { "message": "Overloaded" } })),
                };
                let reply = reply.to_string();
                let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
            }
        });
        Self { url, asked }
    }

    /// Has `s` ask this Claude.
    pub fn serve(&self, s: &mut State) {
        s.slot::<crate::Finder>().claude = self.url.clone();
    }

    /// What it was asked: each request's body, with the API key as `key`.
    pub fn asked(&self) -> Vec<Json> {
        self.asked.lock().clone()
    }
}

/// A message's content that calls one tool.
pub fn calls(tool: &str, input: Json) -> Json {
    json!([{ "type": "tool_use", "id": format!("call-{tool}"), "name": tool, "input": input }])
}
