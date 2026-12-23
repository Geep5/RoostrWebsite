//! What values say and do in the pane (`cargo test -- --ignored`): opening an address, today's
//! date, a color, links that don't work, Jev's notes, a folder, and a prompt made from its picker.

mod store;

use std::io::{Read as _, Write as _};
use std::time::Duration;

use nsh_core::geometry::{Point, px};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

fn until(app: &mut Headless, what: &str, is: impl Fn() -> bool) {
    for _ in 0..100 {
        if is() {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} never happened");
}

/// A harness of this test's own: its computer sees one folder, and its Skill has no question.
fn harness() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // SAFETY: before any other thread of this binary, which runs one test, reads it.
    unsafe { std::env::set_var("ROOSTR_HARNESS", format!("http://{}", listener.local_addr().unwrap())) };
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let (mut asked, mut buffer) = (String::new(), [0; 4096]);
            let whole = |asked: &str| {
                let Some((head, body)) = asked.split_once("\r\n\r\n") else { return false };
                let long = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok());
                body.len() >= long.unwrap_or(0)
            };
            while !whole(&asked) {
                match stream.read(&mut buffer) {
                    Ok(n) if n > 0 => asked.push_str(&String::from_utf8_lossy(&buffer[..n])),
                    _ => break,
                }
            }
            let (status, answer) = match asked.split(' ').nth(1).unwrap_or_default() {
                "/machine" => (200, json!({ "id": "this-computer", "host": "test" })),
                "/workspace/pick" => (200, json!({ "path": "/chosen" })),
                "/workspace/check" if asked.contains("/chosen") => (200, json!({ "ok": true, "summary": "/chosen (a folder, not a git repo)" })),
                "/workspace/check" => (200, json!({ "ok": false, "error": "/nope-nowhere isn't a folder on this computer." })),
                "/jev/again" => (400, json!({ "error": "No such question" })),
                _ => (404, json!({})),
            };
            let answer = answer.to_string();
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
        }
    });
}

/// The object of this name the app makes.
struct Made<'a>(&'a Store, String);

impl Drop for Made<'_> {
    fn drop(&mut self) {
        let named = json!({ "filters": [{ "key": "name", "condition": "equal", "value": self.1 }] });
        let rows = self.0.call("/api/query", Some(named))["records"].as_array().unwrap().clone();
        let ids: Vec<Value> = rows.iter().filter(|r| r["fields"]["name"]["stringValue"] == *self.1).map(|r| r["id"].clone()).collect();
        if !ids.is_empty() {
            self.0.mutate(json!({ "action": "vanish", "object_ids": ids }));
        }
    }
}

#[test]
#[ignore = "needs a running store"]
fn values_say_what_is_wrong_and_open() {
    let (store, space) = Store::open();
    let text = |t: &str| json!({ "stringValue": t });
    let links = |ids: &[&str], key: &str| {
        let items: Vec<Value> = ids.iter().map(|id| json!({ "linkValue": { "targetId": id, "relationKey": key } })).collect();
        json!({ "valuesValue": { "items": items } })
    };
    harness();
    // No computer has this software.
    let skill = store.make(&space, "Teleport (throwaway)", "skill", json!({ "key": text("throwaway_teleport") }));
    let gone = store.make(&space, "Gone agent (throwaway)", "agent", json!({ "served_by": text("nowhere") }));
    store.mutate(json!({ "action": "vanish", "object_ids": [gone] }));
    let judged = json!({ "mapValue": { "entries": { "description": { "mapValue": { "entries": {
        "confidence": { "floatValue": 0.82 }, "skill": text(&skill) } } } } } });
    let page = store.make(&space, "Values test (throwaway)", "page", json!({
        "url": text("roostr.space"),
        "due_date": { "intValue": 1_700_000_000_000_i64 },
        "description": text("Calm"),
        "judged": judged,
        "mobile_alert": { "boolValue": true },
        "skills": links(&[&skill], "skills"),
        "agent": links(&[&gone], "agent"),
        "served_by": text("this-computer"),
        "repo_path": text("/nope-nowhere"),
    }));
    let agent = store.make(&space, "Colored agent (throwaway)", "agent", json!({ "served_by": text("nowhere") }));
    let field = |id: &str, key: &str| -> Value { store.call(&format!("/api/objects/{id}"), None)["fields"][key].clone() };
    // Made by the app, and removed whatever comes of the test.
    let prompt = Made(&store, format!("Prompt {} (throwaway)", std::process::id()));
    let helper = Made(&store, format!("Helper {} (throwaway)", std::process::id()));
    let relations = store.call("/api/relations", None);
    let relations = relations.as_array().or(relations["relations"].as_array()).unwrap();
    let named = relations.iter().find(|r| r["key"] == "prompt").unwrap()["name"].as_str().unwrap();
    let due = store.make(&space, "Due (throwaway)", "relation", json!({ "key": text("due_date"), "format": text("date") }));
    store.with(&[&page, &agent, &skill, &due], std::panic::AssertUnwindSafe(|| {
        let mut app = store::app(&page);
        app.wait_for_within("Teleport (throwaway): not working on any computer yet", SOON).unwrap();
        let line = format!("{}…: deleted: remove it", &gone[..8]);
        app.wait_for_within(&line, SOON).unwrap();
        app.wait_for("Alerts on each Repeat run; this has no Repeat").unwrap();
        app.press(&format!("label:Unlink {}", &gone[..8])).unwrap();
        until(&mut app, "the agent is unlinked", || field(&page, "agent")["valuesValue"]["items"].as_array().is_none_or(Vec::is_empty));

        // Another is made from the same row, by its name.
        app.press("label:Choose Agent").unwrap();
        app.type_text("label:Search", &helper.1).unwrap();
        app.press_keys(&["enter"]).unwrap();
        let link = || field(&page, "agent")["valuesValue"]["items"][0]["linkValue"]["targetId"].clone();
        until(&mut app, "a new agent is linked", || link().is_string());
        let made = store.call(&format!("/api/objects/{}", link().as_str().unwrap()), None);
        assert_eq!((&made["typeKey"], &made["fields"]["name"]), (&json!("agent"), &text(&helper.1)));
        assert_eq!(made["fields"]["channel"], json!({ "stringValue": space }));
        assert!(made["fields"]["model"].is_object(), "an agent runs only on its own Model");

        app.press("label:Open").unwrap();
        assert_eq!(app.screen().opened_urls(), ["https://roostr.space"]);

        app.press("text:82% sure").unwrap();
        app.wait_for("Set by Teleport (throwaway)").unwrap();
        app.wait_for("Edit question").unwrap();
        app.press("text:Ask again").unwrap();
        app.wait_for_within("No such question", SOON).unwrap();
        app.press_keys(&["escape"]).unwrap();

        // The folder is checked by the computer it must be on.
        app.wait_for_within("Choose…", SOON).unwrap();
        assert!(app.screen().texts().iter().any(|t| t.starts_with("/nope-nowhere isn't a folder")));
        app.press("text:Choose…").unwrap();
        until(&mut app, "the folder chosen in the window", || field(&page, "repo_path") == text("/chosen"));
        app.wait_for_within("/chosen (a folder, not a git repo)", SOON).unwrap();
        app.press("label:About this folder").unwrap();
        assert!(app.screen().texts().iter().any(|t| t.starts_with("Optional. When set, this object's agents work there")));

        // Long past and not done.
        app.wait_for("text:🦃 Nov 14, 2023").unwrap();
        app.press("text:🦃 Nov 14, 2023").unwrap();
        app.wait_for("Mo").unwrap();
        let names: Vec<&str> = app.screen().texts().into_iter().filter(|t| ["Su", "Mo"].contains(t)).collect();
        assert_eq!(names, ["Mo", "Su"], "weeks start on Monday");
        app.press("text:Today").unwrap();
        let near = |ms: i64| (ms - std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64).abs() < 86_400_000;
        until(&mut app, "due today", || field(&page, "due_date")["intValue"].as_i64().is_some_and(near));
        drop(app);

        let mut app = store::app(&agent);
        app.wait_for_within("Default grey", SOON).unwrap();
        app.press("text:Default grey").unwrap();
        app.press("label:#3B82F6").unwrap();
        until(&mut app, "colored", || field(&agent, "chat_color") == text("#3B82F6"));
        app.drag("label:Shade", Point::new(px(-60.0), px(20.0)), DragOptions::default()).unwrap();
        until(&mut app, "colored by a drag", || field(&agent, "chat_color") != text("#3B82F6"));
        app.clear("label:Color").unwrap();
        app.type_text("label:Color", "blue").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for("Write a color like #EDCF7F.").unwrap();
        app.press_keys(&["escape"]).unwrap();

        app.press(&format!("label:Choose {named}")).unwrap();
        app.type_text("label:Search", &prompt.1).unwrap();
        app.press_keys(&["enter"]).unwrap();
        until(&mut app, "a new prompt is linked", || !field(&agent, "prompt")["valuesValue"]["items"].is_null());
        let id = field(&agent, "prompt")["valuesValue"]["items"][0]["linkValue"]["targetId"].as_str().unwrap().to_owned();
        assert_eq!(field(&id, "name"), text(&prompt.1));
    }));
}
