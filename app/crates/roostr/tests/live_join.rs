//! Joining a space by its link (`cargo test -- --ignored`), with a harness that only this test
//! runs: the link's page, asking, a refusal, and who asks to join one's own space.

mod store;

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

/// Answers each request with what `answer` makes of its path and its body.
fn harness(answer: impl Fn(&str, Value) -> (u16, Value) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let path = first.split(' ').nth(1).unwrap_or_default();
            let (status, reply) = answer(path, serde_json::from_slice(&body).unwrap_or_default());
            let reply = reply.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} -\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    at
}

#[test]
#[ignore = "needs a private store"]
fn a_link_asks_to_join_and_who_asks_is_shown() {
    let (store, space) = Store::open();
    let page = store.make(&space, "Join test (throwaway)", "page", json!({}));
    let heard = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (asked, own) = (heard.clone(), space.clone());
    let at = harness(move |path, body| match path {
        "/join-requests/send" => {
            let mut asked = asked.lock().unwrap();
            asked.push(body);
            // The first is refused.
            if asked.len() == 1 { (400, json!({ "error": "The relay is full" })) } else { (200, json!({ "ok": true })) }
        }
        "/join-requests" => (200, json!({ "requests": [
            { "key": "k1", "space": own, "requesterNpub": "npub1someoneaskingtojointhisspace", "at": 1_798_000_000_000_i64, "name": "Hen" }
        ] })),
        _ => (404, json!({ "error": "nothing here" })),
    });
    // SAFETY: this binary runs one test, before any other thread reads the environment.
    unsafe { std::env::set_var("ROOSTR_HARNESS", at) };
    let link = json!({ "v": 2, "t": "space-join", "space": "sp-1", "name": "Barn", "owner": "npub1notarealpersonatall", "relays": ["wss://relay.example"] });
    let blob = format!("r2.{}", base64::prelude::BASE64_URL_SAFE_NO_PAD.encode(link.to_string()));
    store.with(&[&page], || {
        let mut broken = store::open("/j#r2.nonsense", &page);
        broken.wait_for_within("This link doesn't work", SOON).unwrap();
        drop(broken);

        let mut app = store::open(&format!("/j#{blob}"), &page);
        app.wait_for_within("Barn", SOON).unwrap();
        app.wait_for_within("Ask to join", SOON).unwrap();
        app.press("Ask to join").unwrap();
        app.wait_for_within("The relay is full", SOON).unwrap();
        app.press("Ask to join").unwrap();
        app.wait_for_within("Asked to join", SOON).unwrap();
        let sent = heard.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!((&sent[1]["space"], &sent[1]["owner"]), (&link["space"], &link["owner"]));

        app.press("Open Roostr").unwrap();
        app.wait_for_within("label:Space settings", SOON).unwrap();
        app.press("label:Space settings").unwrap();
        app.wait_for_within("Hen asks to join", SOON).unwrap();
        app.wait_for("npub1someoneaskingto…").unwrap();
        app.wait_for("Let in").unwrap();
    });
}
