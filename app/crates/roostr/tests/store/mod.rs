//! The running store the live tests write to.

use nsh_core::geometry::{Points, Size, px, size};
use nsh_core::platform::Os;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use serde_json::{Value, json};

pub struct Store {
    token: String,
}

impl Store {
    pub fn call(&self, path: &str, body: Option<Value>) -> Value {
        let url = format!("http://127.0.0.1:7333{path}");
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

    /// A store with the token of this computer's, and the first space in it.
    pub fn open() -> (Self, Value) {
        let home = std::env::var("HOME").unwrap();
        let token = std::fs::read_to_string(format!("{home}/.glon/api-token")).unwrap();
        let store = Store { token: token.trim().to_owned() };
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

/// The app on an object's page, its tabs and settings its own.
pub fn app(id: &str) -> Headless {
    open(&format!("/app/object/{id}"), id)
}

/// The app at `path`, a page of the object `id`.
pub fn open(path: &str, id: &str) -> Headless {
    open_on(Os::MacOs, size(px(1400.0), px(900.0)), path, id)
}

/// The app on an iPhone.
#[allow(dead_code)]
pub fn phone(path: &str, id: &str) -> Headless {
    open_on(Os::Ios, size(px(390.0), px(844.0)), path, id)
}

fn open_on(os: Os, viewport: Size<Points>, path: &str, id: &str) -> Headless {
    // SAFETY: a test binary here runs one test, before any other thread reads the environment.
    unsafe {
        std::env::set_var("ROOSTR_OPEN", path);
        std::env::set_var("ROOSTR_ALONE", "1");
        std::env::set_var("ROOSTR_UI_STATE", std::env::temp_dir().join(format!("roostr-test-{id}.json")));
    }
    let mut config = EngineConfig {
        viewport,
        ..EngineConfig::new(Root::of::<roostr::App>())
    };
    config.environment.os = os;
    Headless::start(config).unwrap()
}
