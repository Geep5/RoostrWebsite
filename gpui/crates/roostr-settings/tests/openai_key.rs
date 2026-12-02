//! Settings › OpenAI in a headless Rune window: a pasted key OpenAI accepts
//! lands on the OpenAI credential of every space this identity owns (made
//! where a space has none), never on a shared space's; a key OpenAI refuses
//! writes nothing; Remove clears the saved keys. The status line shows only
//! the key's last four characters.
#![cfg(not(target_family = "wasm"))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use roostr_core::types::{
    Fields, Object, ObjectSummary, QueryResult, QueryRow, RelationDef, Settings, Space, Value,
};
use roostr_core::{Backend, BackendEvent, JsonMap, State};
use roostr_rt::{BoxFuture, BoxStream};
use rune::{Cx, El, Env, Runtime, Tx, col};
use serde_json::Value as Json;

const FRAME: f64 = 1.0 / 60.0;
const GOOD_KEY: &str = "sk-good-key-1234";
const REFUSED_KEY: &str = "sk-refused-9876";

/// Three spaces (two owned, one shared) and their credentials; mutations
/// are recorded and applied to the credential rows.
struct Vault {
    creds: Mutex<Vec<QueryRow>>,
    mutations: Mutex<Vec<(String, JsonMap)>>,
}

fn ready<T: Send + 'static>(value: T) -> BoxFuture<T> {
    Box::pin(std::future::ready(value))
}

fn cred(id: &str, space: &str, service: &str, extra: &[(&str, &str)]) -> QueryRow {
    let mut fields = Fields::new();
    fields.insert("channel".into(), Value::string(space));
    fields.insert("service".into(), Value::string(service));
    for (k, v) in extra {
        fields.insert((*k).into(), Value::string(*v));
    }
    QueryRow {
        id: id.into(),
        type_key: "credential".into(),
        fields,
        ..QueryRow::default()
    }
}

impl Vault {
    fn new() -> Self {
        Self {
            creds: Mutex::new(vec![
                cred("openai-sp-1", "sp-1", "openai", &[]),
                cred(
                    "anthropic-sp-2",
                    "sp-2",
                    "anthropic",
                    &[("served_by", "mac-1")],
                ),
                cred("openai-sp-3", "sp-3", "openai", &[]),
            ]),
            mutations: Mutex::new(Vec::new()),
        }
    }

    fn apply(&self, action: &str, params: &JsonMap) {
        let mut creds = self.creds.lock();
        match action {
            "set_field" => {
                let id = params["object_id"].as_str().unwrap();
                let key = params["key"].as_str().unwrap();
                let value: Value = serde_json::from_value(params["value"].clone()).unwrap();
                if let Some(row) = creds.iter_mut().find(|c| c.id == id) {
                    row.fields.insert(key.into(), value);
                }
            }
            "create" => creds.push(QueryRow {
                id: params["id"].as_str().unwrap().into(),
                type_key: params["type_key"].as_str().unwrap().into(),
                fields: serde_json::from_value(params["fields"].clone()).unwrap(),
                ..QueryRow::default()
            }),
            _ => {}
        }
    }
}

impl Backend for Vault {
    fn describe(&self) -> String {
        "openai".into()
    }
    fn settings(&self) -> BoxFuture<anyhow::Result<Settings>> {
        ready(Ok(Settings {
            has_key: true,
            ..Settings::default()
        }))
    }
    fn objects(&self) -> BoxFuture<anyhow::Result<Vec<ObjectSummary>>> {
        ready(Ok(Vec::new()))
    }
    fn object(&self, id: &str) -> BoxFuture<anyhow::Result<Object>> {
        ready(Err(anyhow::anyhow!("unknown object {id}")))
    }
    fn channels(&self) -> BoxFuture<anyhow::Result<Vec<Space>>> {
        let space = |id: &str, owner: &str| Space {
            id: id.into(),
            name: id.into(),
            created_at: 1,
            owner: owner.into(),
            ..Space::default()
        };
        ready(Ok(vec![
            space("sp-1", ""),
            space("sp-2", ""),
            space("sp-3", "ab12"),
        ]))
    }
    fn relations(&self) -> BoxFuture<anyhow::Result<Vec<RelationDef>>> {
        ready(Ok(Vec::new()))
    }
    fn query(&self, body: &Json) -> BoxFuture<anyhow::Result<QueryResult>> {
        let credentials = body.to_string().contains("\"credential\"");
        let records = if credentials {
            self.creds.lock().clone()
        } else {
            Vec::new()
        };
        ready(Ok(QueryResult {
            total: records.len() as u64,
            records,
        }))
    }
    fn mutate(&self, action: &str, params: JsonMap) -> BoxFuture<anyhow::Result<JsonMap>> {
        self.apply(action, &params);
        self.mutations.lock().push((action.into(), params));
        ready(Ok(JsonMap::new()))
    }
    fn serving(&self, _: &[String]) -> BoxFuture<anyhow::Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn sync_digest(&self) -> BoxFuture<anyhow::Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn events(&self) -> BoxStream<anyhow::Result<BackendEvent>> {
        Box::pin(futures::stream::pending())
    }
}

/// OpenAI's model list: 401 for [`REFUSED_KEY`], 200 for any other key.
fn fake_openai() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let request = String::from_utf8_lossy(&request).to_lowercase();
            assert!(request.starts_with("get /v1/models "), "{request}");
            let status = if request.contains(&format!("authorization: bearer {REFUSED_KEY}")) {
                "401 Unauthorized"
            } else {
                "200 OK"
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
        }
    });
    url
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = roostr_ui::theme(roostr_settings::theme_pref(s), cx);
    let mut layer = Vec::new();
    roostr_settings::settings_modal(s, cx, t, &mut layer);
    roostr_ui::root(col().w_full().h_full().fill(t.bg), layer)
}

fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    s.poll().updated
}

/// Frames until `done` holds (work runs on worker threads and the fake
/// server's; each frame's poll picks up what finished).
fn until(rt: &mut Runtime<State>, what: &str, done: impl Fn(&Runtime<State>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(rt) {
        assert!(Instant::now() < deadline, "gave up waiting for {what}");
        rt.frame(0.0);
        std::thread::yield_now();
    }
    rt.frame(FRAME);
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..60 {
        rt.state.rt.advance(Duration::from_secs_f64(FRAME));
        rt.frame(FRAME);
    }
}

fn bounds(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .map(|e| e.rect)
        .unwrap_or_else(|| panic!("{key} is not on screen"))
}

fn shown(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let [x, y, w, h] = bounds(rt, key);
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(FRAME);
}

fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

fn says(rt: &Runtime<State>, want: &str) -> bool {
    texts(rt).iter().any(|t| t == want)
}

fn save(rt: &mut Runtime<State>, key: &str) {
    tap(rt, "settings-openai-key");
    rt.paste(key);
    rt.frame(FRAME);
    tap(rt, "openai-save");
}

/// The mutations since the last call, as (action, object id).
fn taken(vault: &Vault) -> Vec<(String, String, String)> {
    vault
        .mutations
        .lock()
        .drain(..)
        .map(|(action, p)| {
            let id = p
                .get("object_id")
                .or_else(|| p.get("id"))
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string();
            let key = match action.as_str() {
                "set_field" => p["value"]["stringValue"].as_str(),
                _ => p["fields"]["key_api_key"]["stringValue"].as_str(),
            }
            .unwrap_or_default()
            .to_string();
            (action, id, key)
        })
        .collect()
}

#[test]
fn the_openai_key_goes_on_every_owned_space_and_only_there() {
    let ui_state = std::env::temp_dir().join(format!(
        "roostr-settings-openai-{}.json",
        std::process::id()
    ));
    // SAFETY: this test binary's only test, before the state loads.
    unsafe {
        std::env::set_var("ROOSTR_UI_STATE", &ui_state);
        std::env::set_var("OPENAI_BASE_URL", fake_openai());
    }
    let vault = Arc::new(Vault::new());
    let mut s = State::new(vault.clone(), None);
    roostr_settings::register(&mut s);
    // The spaces load before Settings opens (it reads them once).
    let mut rt = Runtime::new(
        s,
        view,
        (1280.0, 800.0),
        Env {
            system_dark: true,
            scale: 2.0,
        },
    );
    rt.poll = Some(poll);
    until(&mut rt, "the spaces", |rt| {
        rt.state.store.channels.len() == 3
    });
    roostr_settings::open_settings(&mut rt.state);
    until(&mut rt, "the key status", |rt| says(rt, "No key yet"));
    tap(&mut rt, "settings-nav-openai");
    settle(&mut rt);
    assert!(!shown(&rt, "openai-remove"), "nothing to remove yet");

    // A key OpenAI accepts: on sp-1's credential, a new one for sp-2 (served
    // by the computer serving its other credential), nothing on shared sp-3.
    save(&mut rt, GOOD_KEY);
    let line = "Saved in 2 spaces · key ending 1234";
    until(&mut rt, "the saved status", |rt| says(rt, line));
    assert_eq!(
        taken(&vault),
        vec![
            ("set_field".into(), "openai-sp-1".into(), GOOD_KEY.into()),
            ("create".into(), "openai-sp-2".into(), GOOD_KEY.into()),
        ]
    );
    let made = vault
        .creds
        .lock()
        .iter()
        .find(|c| c.id == "openai-sp-2")
        .cloned()
        .expect("sp-2's credential");
    assert_eq!(
        ["channel", "service", "served_by"].map(|k| made.fields[k].as_str().unwrap().to_string()),
        ["sp-2", "openai", "mac-1"]
    );
    assert!(
        !texts(&rt).iter().any(|t| t.contains("good-key")),
        "the key is never shown"
    );

    // A key OpenAI refuses writes nothing.
    save(&mut rt, REFUSED_KEY);
    until(&mut rt, "the refusal", |rt| {
        says(rt, "OpenAI refused this key")
    });
    assert_eq!(taken(&vault), vec![]);
    assert!(says(&rt, line), "the saved key stays");

    // Remove clears both owned credentials.
    tap(&mut rt, "openai-remove");
    until(&mut rt, "the removal", |rt| says(rt, "No key yet"));
    assert_eq!(
        taken(&vault),
        vec![
            ("set_field".into(), "openai-sp-1".into(), String::new()),
            ("set_field".into(), "openai-sp-2".into(), String::new()),
        ]
    );
    let _ = std::fs::remove_file(ui_state);
}
