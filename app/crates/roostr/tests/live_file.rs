//! A file's page (`cargo test -- --ignored`). The file's bytes come from a server the test
//! runs, encrypted as the real one keeps them; nothing is uploaded.

mod store;

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nsh_core::file_dialog::FileRequest;
use roostr_core::blossom::{encrypt_blob, sha256_hex};
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);
const KEY: [u8; 32] = [7; 32];

/// Serves `blobs` by their hash, once `on`.
fn serve(blobs: Vec<Vec<u8>>, on: Arc<AtomicBool>) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut asked = [0; 4096];
            let n = stream.read(&mut asked).unwrap();
            let asked = String::from_utf8_lossy(&asked[..n]).into_owned();
            let found = blobs.iter().find(|b| asked.contains(&sha256_hex(b))).filter(|_| on.load(Ordering::SeqCst));
            let (line, body): (_, &[u8]) = match found {
                Some(b) => ("200 OK", b),
                None => ("503 Service Unavailable", b""),
            };
            let _ = write!(stream, "HTTP/1.1 {line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(body);
        }
    });
    at
}

fn facts(at: &str, name: &str, mime: &str, bytes: &[u8], blob: &[u8]) -> Value {
    let say = |s: &str| json!({ "stringValue": s });
    let _ = name;
    json!({
        "file_mime": say(mime), "file_hash": say(&sha256_hex(bytes)), "file_size": { "intValue": bytes.len() },
        "blob_sha256": say(&sha256_hex(blob)), "blob_key": say(&KEY.iter().map(|b| format!("{b:02x}")).collect::<String>()),
        "blob_url": say(&format!("{at}/{}", sha256_hex(blob))),
    })
}

#[test]
#[ignore = "needs a running store"]
fn a_file_is_shown_opened_saved_and_tried_again() {
    let (store, space) = Store::open();
    let words = b"The first line\nand the second".to_vec();
    let film = b"not really a film".to_vec();
    let (sealed_words, sealed_film) = (encrypt_blob(&words, &KEY).unwrap(), encrypt_blob(&film, &KEY).unwrap());
    let on = Arc::new(AtomicBool::new(false));
    let at = serve(vec![sealed_words.clone(), sealed_film.clone()], on.clone());
    let text = store.make(&space, "File test (throwaway).txt", "file", facts(&at, "a.txt", "text/plain", &words, &sealed_words));
    let video = store.make(&space, "Film test (throwaway).mp4", "file", facts(&at, "a.mp4", "video/mp4", &film, &sealed_film));
    let copy = std::env::temp_dir().join(format!("roostr-copy-{}.txt", std::process::id()));
    store.with(&[&text, &video], AssertUnwindSafe(|| {
        let mut app = store::app(&text);
        app.wait_for_within("Try again", Duration::from_secs(60)).unwrap();
        assert!(app.shows("29 B") && app.shows("text/plain") && app.shows("No computer yet: it is on the file server."));
        on.store(true, Ordering::SeqCst);
        app.press("Try again").unwrap();
        app.wait_for_within("The first line\nand the second", SOON).unwrap();
        app.wait_for_gone("Try again", SOON).unwrap();

        app.on_pick_save_path(Some(copy.clone())).unwrap();
        app.press("Save a copy").unwrap();
        for _ in 0..50 {
            app.wait(Duration::from_millis(100)).unwrap();
            if std::fs::read(&copy).is_ok_and(|b| b == words) {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(std::fs::read(&copy).unwrap(), words);
        let asked = app.screen().file_requests().iter().any(|r| {
            matches!(r, FileRequest::SaveDialog(d) if d.file_name.as_deref() == Some("File test (throwaway).txt"))
        });
        assert!(asked, "the file's own name is offered");
        drop(app);

        let mut app = store::app(&video);
        app.wait_for_within("Play", SOON).unwrap();
        assert!(app.shows("video/mp4"));
    }));
    let _ = std::fs::remove_file(copy);
}
