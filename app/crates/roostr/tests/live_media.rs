//! What a page shows besides text, in the app over a running store: files on their way, code,
//! and what a pasted link is.

mod store;

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nsh_core::geometry::{Point, px};
use nsh_core::{PasteEvent, PastedFile};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::Store;

const PAGE: &str = "label:Page";
const SOON: Duration = Duration::from_secs(20);

fn blocks(store: &Store, id: &str) -> Vec<Value> {
    store.call(&format!("/api/objects/{id}"), None)["blocks"].as_array().unwrap().clone()
}

/// Waits until a block of the page passes `is`, and gives it.
fn until(app: &mut Headless, store: &Store, id: &str, what: &str, is: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..100 {
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        if let Some(found) = blocks(store, id).into_iter().find(&is) {
            return found;
        }
    }
    panic!("{what}: {:?} {:#?}", app.screen().texts(), blocks(store, id));
}

fn custom<'a>(b: &'a Value, kind: &str) -> &'a Value {
    let custom = &b["content"]["custom"];
    if custom["contentType"] == kind { &custom["meta"] } else { &Value::Null }
}

#[test]
#[ignore = "needs a running store"]
fn a_page_shows_files_code_and_links() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Media test (throwaway)", "tool", json!({}));
    for (block, text, style) in [("code", "const x = 1;\nfoo(", 5), ("t", "Words", 0)] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": block, "content": { "text": { "text": text, "style": style } } } }));
    }
    // The test plays this computer's Roostr, which takes files in: once `on`, it says that `dot`
    // is what was sent.
    let dot = store.make(&space, "dot.png", "file", json!({ "file_mime": { "stringValue": "image/png" }, "file_hash": { "stringValue": "d07" } }));
    let on = Arc::new(AtomicBool::new(false));
    // SAFETY: the one test here, before the app reads the environment.
    unsafe { std::env::set_var("ROOSTR_HARNESS", serve(on.clone(), &dot)) };
    store.with(&[&id, &dot], AssertUnwindSafe(|| run(&store, &id, &on)));
}

fn serve(on: Arc<AtomicBool>, file: &str) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = server.local_addr().unwrap();
    let made = json!({ "id": file, "hash": "d07" }).to_string();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let (mut stream, on, made) = (stream.unwrap(), on.clone(), made.clone());
            std::thread::spawn(move || {
                // All of it: what is sent is not looked at.
                stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
                let mut asked = Vec::new();
                let _ = stream.read_to_end(&mut asked);
                let head = String::from_utf8_lossy(&asked).into_owned();
                let (line, kind, body) = match on.load(Ordering::SeqCst) {
                    true if head.starts_with("POST /files") => ("200 OK", "application/json", made.as_bytes()),
                    true if head.starts_with("GET /files") => ("200 OK", "image/png", DOT),
                    _ => ("503 Service Unavailable", "text/plain", &b""[..]),
                };
                let head = format!("HTTP/1.1 {line}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(body));
            });
        }
    });
    format!("http://{at}")
}

fn run(store: &Store, id: &str, on: &AtomicBool) {
    let mut app = store::app(id);
    app.wait_for_within("Words", SOON).unwrap();

    // A Tool's code says what is wrong with it; its button copies all of it.
    app.wait_for_within("Line 2:4", SOON).unwrap();
    app.press("label:Copy code").unwrap();
    assert_eq!(app.screen().clipboard(), Some("const x = 1;\nfoo("));
    app.wait_for("Copied").unwrap();

    // A picture pasted while this computer's Roostr can't take it: it says so, and can be tried again.
    app.type_text(PAGE, "").unwrap();
    app.press_keys(&["mod+down", "enter"]).unwrap();
    let mut paste = PasteEvent::default();
    paste.files = vec![PastedFile::new("dot.png", "image/png", DOT.to_vec())];
    app.paste(PAGE, &paste).unwrap();
    app.wait_for_within("Retry", SOON).unwrap();
    assert!(app.shows("Remove"));
    on.store(true, Ordering::SeqCst);
    app.press("Retry").unwrap();
    let made = until(&mut app, store, id, "a file", |b| !custom(b, "file")["fileId"].as_str().unwrap_or("").is_empty());
    assert!(custom(&made, "file")["uploading"].is_null());
    app.wait_for_within("label:Resize picture", SOON).unwrap();
    app.drag("label:Resize picture", Point::new(px(-1.0), px(0.0)), DragOptions::default()).unwrap();
    until(&mut app, store, id, "its width", |b| !custom(b, "file")["width"].is_null());

    // Its menu: the picture on the clipboard, and the file where the person says.
    let copy = std::env::temp_dir().join(format!("roostr-saved-{id}.png"));
    let choose = |app: &mut Headless, what: &str| {
        app.right_click("label:dot.png").unwrap();
        app.wait_for("label:Find an action").unwrap();
        app.press(what).unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
    };
    choose(&mut app, "Copy image");
    app.on_pick_save_path(Some(copy.clone())).unwrap();
    choose(&mut app, "Download");
    for _ in 0..40 {
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(std::fs::read(&copy).unwrap(), DOT);
    std::fs::remove_file(&copy).unwrap();

    // A file dropped on a line goes beside or under it, and the words stay.
    let note = std::env::temp_dir().join(format!("roostr-dropped-{id}.txt"));
    std::fs::write(&note, "Dropped").unwrap();
    app.drop_files("Words", vec![format!("file://{}", note.display())]).unwrap();
    until(&mut app, store, id, "a dropped file", |b| {
        custom(b, "file")["name"].as_str().is_some_and(|n| n.starts_with("roostr-dropped")) && custom(b, "file")["uploading"].is_null()
    });
    std::fs::remove_file(&note).unwrap();
    assert!(blocks(store, id).iter().any(|b| b["content"]["text"]["text"] == "Words"));

    // A file another device is sending says so, and can be taken away.
    store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0, "block": { "id": "far",
        "content": { "custom": { "contentType": "file", "meta": { "name": "far.pdf", "uploading": "1", "upload": "x" } } } } }));
    app.wait_for_within("far.pdf is uploading from another device. If it never arrives, remove it.", SOON).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    app.press("Remove").unwrap();
    for _ in 0..60 {
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!blocks(store, id).iter().any(|b| b["id"] == "far"));

    // A pasted link is a bookmark at once, and can be something else.
    app.type_text(PAGE, "").unwrap();
    app.press_keys(&["mod+down", "enter"]).unwrap();
    let mut link = PasteEvent::default();
    link.text = "https://roostr.space/guide".to_owned();
    app.paste(PAGE, &link).unwrap();
    app.wait_for("Paste as").unwrap();
    app.press("text:Text").unwrap();
    until(&mut app, store, id, "an address", |b| b["content"]["text"]["text"] == "https://roostr.space/guide");
}

/// A picture of one dot.
const DOT: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0,
    0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 13, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0, 5, 0, 1, 0xFF,
    0x89, 0x99, 0x3D, 0x1D, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];
