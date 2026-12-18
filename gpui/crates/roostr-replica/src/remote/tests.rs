use std::time::Duration;

use roostr_core::backend::BackendEvent;
use roostr_core::daemon_api::Transport;
use roostr_nostr::Keys;
use serde_json::{Value as Json, json};

use super::*;

/// A pipe whose sends are recorded instead of put on a relay.
fn recorded() -> (Remote, Arc<Mutex<Vec<(Json, Option<String>)>>>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = sent.clone();
    let remote = Remote::new(Box::new(move |message, machine| {
        log.lock().push((message, machine))
    }));
    (remote, sent)
}

/// What the computer sends for `text` when it zips it (`Bun.gzipSync`, base64).
fn gzip_base64(text: &str) -> String {
    let mut bytes = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    bytes.extend(miniz_oxide::deflate::compress_to_vec(text.as_bytes(), 6));
    bytes.extend([0; 4]);
    bytes.extend((text.len() as u32).to_le_bytes());
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn wait() -> impl Future<Output = ()> {
    roostr_nostr::sleep(Duration::from_millis(20))
}

/// The tab found the Mac Studio.
async fn found(remote: &Remote) {
    let here = async {
        wait().await;
        remote.receive(json!({"type": "here", "machine": "m-studio", "host": "Mac Studio"}));
    };
    let (host, ()) = futures::join!(remote.find_host(None, Duration::from_secs(2)), here);
    assert_eq!(host.unwrap().host, "Mac Studio");
}

#[test]
fn only_the_accounts_own_messages_for_this_tab_are_heard() {
    let keys = Keys::generate();
    let account = Account::new(keys.clone()).unwrap();
    let message = json!({"type": "res", "id": "a-1", "status": 200, "body": "{}"});
    let event = seal(
        &keys,
        &account.conversation,
        "tab-1",
        Some("m-studio"),
        &message,
        roostr_nostr::now_s(),
    )
    .unwrap();
    assert_eq!(event.tag("m"), Some("m-studio"));
    assert_eq!(
        unseal(&keys, &account.conversation, "tab-1", &event),
        Some(message.clone())
    );
    // Another tab's answer, and anything tampered with, are not ours.
    assert_eq!(unseal(&keys, &account.conversation, "tab-2", &event), None);
    let mut forged = event.clone();
    forged.content = seal(
        &keys,
        &account.conversation,
        "tab-1",
        None,
        &json!({"type": "res", "id": "a-1", "status": 500}),
        1,
    )
    .unwrap()
    .content;
    assert_eq!(unseal(&keys, &account.conversation, "tab-1", &forged), None);
    // Another account's key can't speak for this one.
    let stranger = Keys::generate();
    let theirs = Account::new(stranger.clone()).unwrap();
    let event = seal(
        &stranger,
        &theirs.conversation,
        "tab-1",
        None,
        &message,
        roostr_nostr::now_s(),
    )
    .unwrap();
    assert_eq!(unseal(&keys, &account.conversation, "tab-1", &event), None);
}

#[test]
fn a_request_goes_to_the_found_computer_and_its_zipped_answer_in_parts_comes_back_whole() {
    async_io::block_on(async {
        let (remote, sent) = recorded();
        found(&remote).await;
        assert_eq!(sent.lock()[0], (json!({"type": "who"}), None));
        let body = format!(
            "{{\"objects\":[{}]}}",
            vec!["{\"id\":\"x\"}"; 2000].join(",")
        );
        let zipped = gzip_base64(&body);
        let (a, b) = zipped.split_at(zipped.len() / 2);
        let computer = async {
            wait().await;
            let (req, machine) = sent.lock()[1].clone();
            assert_eq!(machine.as_deref(), Some("m-studio"));
            assert_eq!(
                (
                    req["type"].as_str(),
                    req["method"].as_str(),
                    req["path"].as_str(),
                    req["zip"].as_str()
                ),
                (Some("req"), Some("GET"), Some("/api/objects"), Some("gzip"))
            );
            // Parts arrive in any order.
            remote.receive(json!({"type": "res", "id": req["id"], "status": 200, "zip": "gzip", "part": 1, "parts": 2, "body": b}));
            remote.receive(json!({"type": "res", "id": req["id"], "status": 200, "zip": "gzip", "part": 0, "parts": 2, "body": a}));
        };
        let (answer, ()) = futures::join!(remote.send("GET", "/api/objects", None), computer);
        let answer = answer.unwrap();
        assert_eq!((answer.status, answer.body), (200, body));
    });
}

#[test]
fn the_computer_failing_a_request_is_an_error_not_an_empty_answer() {
    async_io::block_on(async {
        let (remote, sent) = recorded();
        found(&remote).await;
        let computer = async {
            wait().await;
            let id = sent.lock()[1].0["id"].clone();
            remote.receive(json!({"type": "res", "id": id, "status": 0, "error": "store unreachable: refused"}));
        };
        let (answer, ()) = futures::join!(remote.send("GET", "/api/objects/x", None), computer);
        assert_eq!(
            answer.unwrap_err().to_string(),
            "store unreachable: refused"
        );
    });
}

#[test]
fn changing_the_account_itself_never_reaches_the_serving_computer() {
    async_io::block_on(async {
        let (remote, sent) = recorded();
        found(&remote).await;
        for action in ["nostr_key_import", "nostr_relays_set", "logout"] {
            let body = json!({"action": action, "key": "nsec1…"}).to_string();
            assert!(
                remote
                    .send("POST", "/api/mutate", Some(body))
                    .await
                    .is_err(),
                "{action}"
            );
        }
        assert!(remote.send("GET", "/files/abc", None).await.is_err());
        // Only the `who`: nothing else went out.
        assert_eq!(sent.lock().len(), 1);
        // An ordinary edit does go.
        assert_eq!(
            refusal(
                "POST",
                "/api/mutate",
                Some(&json!({"action": "set_field"}).to_string())
            ),
            None
        );
    });
}

#[test]
fn the_commit_stream_subscribes_with_the_computer_and_delivers_its_events() {
    async_io::block_on(async {
        let (remote, sent) = recorded();
        found(&remote).await;
        let mut events = remote.events();
        assert!(
            !remote.direct_lines(),
            "relay chat must not open WebRTC lines"
        );
        let (subscribe, machine) = sent.lock()[1].clone();
        assert_eq!(
            (
                subscribe["type"].as_str(),
                subscribe["zip"].as_str(),
                machine.as_deref()
            ),
            (Some("events"), Some("gzip"), Some("m-studio"))
        );
        assert_eq!(events.next().await.unwrap().unwrap(), BackendEvent::Hello);
        remote.receive(json!({"type": "event", "data": "{\"objectId\":\"o-1\"}"}));
        remote.receive(json!({"type": "event", "eid": "e1", "zip": "gzip", "data": gzip_base64("{\"objectId\":\"o-2\"}")}));
        assert_eq!(
            events.next().await.unwrap().unwrap(),
            BackendEvent::Committed("o-1".into())
        );
        assert_eq!(
            events.next().await.unwrap().unwrap(),
            BackendEvent::Committed("o-2".into())
        );
    });
}

#[test]
fn the_computer_used_last_is_preferred_when_several_answer() {
    async_io::block_on(async {
        let (remote, _sent) = recorded();
        let computers = async {
            wait().await;
            remote.receive(json!({"type": "here", "machine": "m-windows", "host": "geepOmenComp"}));
            wait().await;
            remote.receive(json!({"type": "here", "machine": "m-studio", "host": "Mac Studio"}));
        };
        let (host, ()) = futures::join!(
            remote.find_host(Some("m-studio"), Duration::from_secs(2)),
            computers
        );
        assert_eq!(host.unwrap().machine, "m-studio");
    });
}

#[test]
fn no_computer_answering_finds_none() {
    async_io::block_on(async {
        let (remote, _sent) = recorded();
        assert_eq!(
            remote.find_host(None, Duration::from_millis(50)).await,
            None
        );
        assert!(remote.send("GET", "/api/objects", None).await.is_err());
    });
}

#[test]
fn gzip_with_a_file_name_still_unpacks() {
    let mut bytes = vec![0x1f, 0x8b, 8, 0x08, 0, 0, 0, 0, 0, 0xff];
    bytes.extend(b"body.json\0");
    bytes.extend(miniz_oxide::deflate::compress_to_vec(b"hello", 6));
    bytes.extend([0; 8]);
    assert_eq!(
        gunzip_base64(&base64::engine::general_purpose::STANDARD.encode(bytes)).unwrap(),
        "hello"
    );
}

#[test]
fn the_main_computer_wins_even_over_the_one_used_last() {
    async_io::block_on(async {
        let (remote, _sent) = recorded();
        let computers = async {
            wait().await;
            remote.receive(json!({"type": "here", "machine": "m-mini", "host": "FIG's Mac mini"}));
            wait().await;
            remote.receive(
                json!({"type": "here", "machine": "m-studio", "host": "Mac Studio", "main": true}),
            );
        };
        let (host, ()) = futures::join!(
            remote.find_host(Some("m-mini"), Duration::from_secs(2)),
            computers
        );
        let host = host.unwrap();
        assert_eq!((host.machine.as_str(), host.main), ("m-studio", true));
    });
}
