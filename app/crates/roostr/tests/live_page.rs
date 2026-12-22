//! Typing in a page of a running store (`cargo test -- --ignored`): makes a page, edits it in
//! the app and from outside, reads it back from the store, and removes it.

use std::time::Duration;

use nsh_core::geometry::{px, size};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use serde_json::{Value, json};

struct Store {
    token: String,
}

impl Store {
    fn call(&self, path: &str, body: Option<Value>) -> Value {
        let url = format!("http://127.0.0.1:7333{path}");
        let auth = format!("Bearer {}", self.token);
        let reply = match body {
            Some(body) => ureq::post(url).header("Authorization", auth).send_json(body),
            None => ureq::get(url).header("Authorization", auth).call(),
        };
        reply.unwrap().body_mut().read_json().unwrap()
    }

    fn mutate(&self, body: Value) -> Value {
        self.call("/api/mutate", Some(body))
    }

    /// The page as lines: its kind, its text, a `*` when ticked, indented under its parent.
    fn page(&self, id: &str) -> Vec<String> {
        let object = self.call(&format!("/api/objects/{id}"), None);
        let blocks = object["blocks"].as_array().unwrap().clone();
        let kids = |b: &Value| b["childrenIds"].as_array().cloned().unwrap_or_default();
        let listed: Vec<Value> = blocks.iter().flat_map(kids).collect();
        fn draw(blocks: &[Value], b: &Value, depth: usize, out: &mut Vec<String>) {
            let text = &b["content"]["text"];
            let tick = if text["checked"] == json!(true) { "*" } else { "" };
            out.push(format!(
                "{}{}{tick} {}",
                "  ".repeat(depth),
                text["style"].as_u64().unwrap_or(0),
                text["text"].as_str().unwrap_or("?")
            ));
            for kid in b["childrenIds"].as_array().into_iter().flatten() {
                draw(blocks, blocks.iter().find(|x| x["id"] == *kid).unwrap(), depth + 1, out);
            }
        }
        let mut out = Vec::new();
        for b in blocks.iter().filter(|b| !listed.contains(&b["id"])) {
            draw(&blocks, b, 0, &mut out);
        }
        out
    }
}

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn typing_is_saved_and_another_device_s_edit_shows() {
    let home = std::env::var("HOME").unwrap();
    let token = std::fs::read_to_string(format!("{home}/.glon/api-token")).unwrap();
    let store = Store { token: token.trim().to_owned() };
    let space = store.call("/api/channels", None);
    let space = space.as_array().or(space["channels"].as_array()).unwrap()[0]["id"].clone();
    let made = store.mutate(json!({ "action": "create", "name": "Typing test (throwaway)", "type_key": "page",
        "fields": { "channel": { "stringValue": space } } }));
    let id = made["id"].as_str().or(made["result"]["id"].as_str()).unwrap().to_owned();
    for (block, text, style) in [("t1", "One", 0), ("t2", "Two", 6), ("t3", "Task", 8)] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": block, "content": { "text": { "text": text, "style": style } } } }));
    }
    let result = std::panic::catch_unwind(|| edit(&store, &id));
    store.mutate(json!({ "action": "vanish", "object_ids": [id] }));
    if let Err(failed) = result {
        std::panic::resume_unwind(failed);
    }
}

fn edit(store: &Store, id: &str) {
    // SAFETY: this test binary runs one test, before any other thread reads the environment.
    unsafe {
        std::env::set_var("ROOSTR_OPEN", format!("/app/object/{id}"));
        std::env::set_var("ROOSTR_ALONE", "1");
        std::env::set_var("ROOSTR_UI_STATE", std::env::temp_dir().join(format!("roostr-test-{id}.json")));
    }
    let mut app = Headless::start(EngineConfig {
        viewport: size(px(1400.0), px(900.0)),
        ..EngineConfig::new(Root::of::<roostr::App>())
    })
    .unwrap();
    app.wait_for("Two").unwrap();
    let saved = |app: &mut Headless, want: &[&str]| {
        let mut last = Vec::new();
        for _ in 0..80 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            last = store.page(id);
            if last == want {
                return;
            }
        }
        assert_eq!(last, want);
    };

    app.type_text("label:Page", "").unwrap();
    app.press_keys(&["mod+down"]).unwrap();
    app.type_text("label:Page", " done 🐓").unwrap();
    saved(&mut app, &["0 One", "6 Two", "8 Task done 🐓"]);

    // Two edits in one go: a new item, put under the one before.
    app.press_keys(&["enter"]).unwrap();
    app.type_text("label:Page", "Sub").unwrap();
    app.press_keys(&["tab"]).unwrap();
    saved(&mut app, &["0 One", "6 Two", "8 Task done 🐓", "  8 Sub"]);

    // Another device writes a line while this one has the page open.
    store.mutate(json!({ "action": "block_update", "object_id": id, "block_id": "t1",
        "content": { "text": { "text": "One, from the phone", "style": 0 } } }));
    app.wait_for_within("One, from the phone", SOON).unwrap();
    app.type_text("label:Page", " here").unwrap();
    saved(&mut app, &["0 One, from the phone", "6 Two", "8 Task done 🐓", "  8 Sub here"]);

    app.press_keys(&["mod+z"]).unwrap();
    saved(&mut app, &["0 One, from the phone", "6 Two", "8 Task done 🐓", "  8 Sub"]);
}
