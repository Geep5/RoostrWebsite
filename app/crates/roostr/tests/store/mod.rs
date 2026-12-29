//! The private store the live tests write to: `ROOSTR_TEST_STORE` is its address (say
//! `http://127.0.0.1:7467`) and `ROOSTR_TEST_TOKEN` its token. Start one over an empty folder,
//! `GLON_DATA=<folder> GLON_RECORDS=1 glon-odin serve <port>`, and make a space in it. A person's
//! own store is never used.

use nsh_core::geometry::{Points, Size, px, size};
use nsh_core::platform::Os;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use serde_json::{Value, json};

fn given(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("live tests need a private store: set {name} (see tests/store/mod.rs)"))
}

pub struct Store {
    at: String,
    token: String,
}

impl Store {
    pub fn call(&self, path: &str, body: Option<Value>) -> Value {
        let url = format!("{}{path}", self.at);
        let auth = format!("Bearer {}", self.token);
        let reply = match body {
            Some(body) => ureq::post(url).header("Authorization", auth).send_json(body),
            None => ureq::get(url).header("Authorization", auth).call(),
        };
        reply.unwrap().body_mut().read_json().unwrap()
    }

    pub fn mutate(&self, body: Value) -> Value {
        self.call("/api/mutate", Some(body))
    }

    /// The private store, and the first space in it.
    pub fn open() -> (Self, Value) {
        let store = Store { at: given("ROOSTR_TEST_STORE"), token: given("ROOSTR_TEST_TOKEN") };
        assert!(!store.at.ends_with(":7333"), "that is a person's own store");
        let spaces = store.call("/api/channels", None);
        let space = spaces.as_array().or(spaces["channels"].as_array()).unwrap()[0]["id"].clone();
        (store, space)
    }

    /// Makes a throwaway object and says its id.
    pub fn make(&self, space: &Value, name: &str, type_key: &str, mut fields: Value) -> String {
        fields["channel"] = json!({ "stringValue": space });
        let made = self.mutate(json!({ "action": "create", "name": name, "type_key": type_key, "fields": fields }));
        made["id"].as_str().or(made["result"]["id"].as_str()).unwrap().to_owned()
    }

    /// Runs `test`, and removes `ids` whatever came of it.
    pub fn with(&self, ids: &[&str], test: impl FnOnce() + std::panic::UnwindSafe) {
        let result = std::panic::catch_unwind(test);
        self.mutate(json!({ "action": "vanish", "object_ids": ids }));
        if let Err(failed) = result {
            std::panic::resume_unwind(failed);
        }
    }
}

/// The sounds played so far, by the names of their files.
#[allow(dead_code)]
pub fn heard(app: &Headless) -> Vec<&'static str> {
    /// As `sound.rs` loads them.
    const NAMES: [&str; 8] = ["done", "tick", "sent", "reply", "open", "close", "go", "failed"];
    let calls = app.audio_calls();
    let loaded: Vec<&str> = calls.iter().filter(|c| c.command == "load").map(|c| c.src.as_str()).collect();
    assert_eq!(loaded.len(), NAMES.len(), "{calls:?}");
    let name = |src: &str| NAMES[loaded.iter().position(|l| *l == src).unwrap()];
    calls.iter().filter(|c| c.command == "play").map(|c| name(&c.src)).collect()
}

/// The app on an object's page, its tabs and settings its own.
#[allow(dead_code)]
pub fn app(id: &str) -> Headless {
    open(&format!("/app/object/{id}"), id)
}

/// The app at `path`, a page of the object `id`.
#[allow(dead_code)]
pub fn open(path: &str, id: &str) -> Headless {
    open_on(Os::MacOs, size(px(1400.0), px(900.0)), path, id)
}

/// The app on an iPhone.
#[allow(dead_code)]
pub fn phone(path: &str, id: &str) -> Headless {
    open_on(Os::Ios, size(px(390.0), px(844.0)), path, id)
}

fn open_on(os: Os, viewport: Size<Points>, path: &str, id: &str) -> Headless {
    let home = std::env::temp_dir().join(format!("roostr-test-{id}"));
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: a test binary here runs one test, before any other thread reads the environment.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("ROOSTR_API", given("ROOSTR_TEST_STORE"));
        std::env::set_var("ROOSTR_API_TOKEN", given("ROOSTR_TEST_TOKEN"));
        // No agents, unless a test brings a harness of its own.
        if std::env::var_os("ROOSTR_HARNESS").is_none() {
            std::env::set_var("ROOSTR_HARNESS", "http://127.0.0.1:1");
        }
        std::env::set_var("ROOSTR_OPEN", path);
        std::env::set_var("ROOSTR_ALONE", "1");
        std::env::set_var("ROOSTR_UI_STATE", home.join("ui-state.json"));
    }
    let mut config = EngineConfig { viewport, ..EngineConfig::new(Root::of::<roostr::App>()) };
    config.environment.os = os;
    Headless::start(config).unwrap()
}
