//! Bridge mode: Roostr Ext's side panel frames the app
//! (`https://roostr.space/app#roostr-bridge=1`, [`crate::launch`]) on a
//! computer without Roostr, and every request the app would send its daemon
//! goes to the extension instead, which carries it over the relays to the
//! person's serving computer, whose own store answers. The daemon API
//! ([`crate::daemon_api::DaemonApi`]) runs over a [`Bridge`] as its
//! transport, so paths, bodies and answers are the daemon's.
//!
//! The messages (`window.postMessage`, as JSON objects):
//! - app → extension: `{roostr: "bridge-hello"}` once the app loads (to any
//!   origin: it says nothing); `{roostr: "bridge-req", id, method, path, body}`
//!   for each request and `{roostr: "bridge-events-open"}` for the commit
//!   stream, both only to the origin the extension answered from;
//! - extension → app: `{roostr: "bridge-ready", host}`, then
//!   `{roostr: "bridge-res", id, status, body}` (or `status: 0` and `error`)
//!   and `{roostr: "bridge-event", data}`, `data` being one commit-stream
//!   payload exactly as the daemon's SSE `data:` line.
//!
//! Only messages from an extension page are read ([`accepts_origin`]), and
//! once it is ready only from that same origin. Requests wait for
//! `bridge-ready`, then for their answer, [`REQUEST_TIMEOUT`] in all. There is
//! no pairing and no key here: the extension holds the account's key, and the
//! app is connected once the extension says it is ready. Files and blobs do
//! not travel this way yet ([`refusal`]).
//!
//! The extension doesn't say when it lost the relay or the computer for a
//! while, and what was written meanwhile is announced to nobody: while the
//! commit stream is held the store is asked every [`BEAT`] whether it wrote
//! something the stream didn't bring ([`Beat`]).

use std::collections::HashMap;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use futures::channel::{mpsc, oneshot};
use futures::future::{Either, select};
use parking_lot::Mutex;
use serde_json::{Value as Json, json};

use crate::backend::{BackendEvent, parse_event};
use crate::daemon_api::{Answer, Transport, account_change};
use roostr_rt::{BoxFuture, BoxStream, MaybeSend, MaybeSync, boxed, boxed_stream};

/// How long a request may wait for the extension to connect and the serving
/// computer to answer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the store is asked for commits the stream missed.
const BEAT: Duration = Duration::from_secs(60);

/// Whether a message from `origin` may be read: only an extension's page
/// (Roostr Ext's side panel) frames the app in bridge mode.
pub fn accepts_origin(origin: &str) -> bool {
    origin
        .strip_prefix("chrome-extension://")
        .is_some_and(|id| !id.is_empty())
}

/// The window the app is framed in.
pub trait Parent: MaybeSend + MaybeSync + 'static {
    /// Post `message` to it, delivered only while it shows `target_origin`
    /// (`*`: whatever it shows).
    fn post(&self, message: &Json, target_origin: &str);
}

/// The app's end of the bridge; clones share it.
pub struct Bridge<P> {
    shared: Arc<Shared<P>>,
}

impl<P> Clone for Bridge<P> {
    fn clone(&self) -> Self {
        Self {
            shared: self.shared.clone(),
        }
    }
}

struct Shared<P> {
    parent: P,
    timeout: Duration,
    beat: Duration,
    link: Mutex<Link>,
}

#[derive(Default)]
struct Link {
    /// The extension's origin and the serving computer's name, once it said `bridge-ready`.
    ready: Option<Ready>,
    next_id: u64,
    /// Requests waiting for their answer, by id.
    pending: HashMap<String, oneshot::Sender<Result<Answer>>>,
    /// Requests made before `bridge-ready`, posted when it comes.
    unsent: Vec<(String, Json)>,
    /// The open commit streams.
    streams: Vec<mpsc::UnboundedSender<Result<BackendEvent>>>,
    /// How many commit-stream payloads came.
    heard: u64,
}

struct Ready {
    origin: String,
    host: String,
}

impl<P: Parent> Bridge<P> {
    pub fn new(parent: P) -> Self {
        Self::with_times(parent, REQUEST_TIMEOUT, BEAT)
    }

    /// A bridge whose requests give up after `timeout`, and that asks for missed commits every
    /// `beat`.
    fn with_times(parent: P, timeout: Duration, beat: Duration) -> Self {
        Self {
            shared: Arc::new(Shared {
                parent,
                timeout,
                beat,
                link: Mutex::new(Link::default()),
            }),
        }
    }

    /// Tell the parent the app runs in bridge mode; the extension answers `bridge-ready`.
    pub fn hello(&self) {
        self.shared
            .parent
            .post(&json!({ "roostr": "bridge-hello" }), "*");
    }

    /// The serving computer's name, once the extension is ready.
    pub fn host(&self) -> Option<String> {
        self.shared
            .link
            .lock()
            .ready
            .as_ref()
            .map(|r| r.host.clone())
    }

    /// A message the parent window posted from `origin`.
    pub fn receive(&self, origin: &str, message: &Json) {
        if !accepts_origin(origin) {
            return;
        }
        let kind = message.get("roostr").and_then(Json::as_str);
        if kind == Some("bridge-ready") {
            self.ready(origin, message);
            return;
        }
        let mut link = self.shared.link.lock();
        if link.ready.as_ref().is_none_or(|r| r.origin != origin) {
            return;
        }
        match kind {
            Some("bridge-res") => {
                let Some(tx) = message
                    .get("id")
                    .and_then(Json::as_str)
                    .and_then(|id| link.pending.remove(id))
                else {
                    return;
                };
                drop(link);
                let _ = tx.send(answer(message));
            }
            Some("bridge-event") => {
                let Some(event) = message
                    .get("data")
                    .and_then(Json::as_str)
                    .and_then(parse_event)
                else {
                    return;
                };
                link.heard += 1;
                link.streams
                    .retain(|tx| tx.unbounded_send(Ok(event.clone())).is_ok());
            }
            _ => {}
        }
    }

    /// The extension reached the serving computer: send what waited, and
    /// (re)open the commit streams, each starting from a hello as a fresh
    /// daemon connection does.
    fn ready(&self, origin: &str, message: &Json) {
        let host = message
            .get("host")
            .and_then(Json::as_str)
            .unwrap_or_default();
        let (unsent, streams) = {
            let mut link = self.shared.link.lock();
            link.ready = Some(Ready {
                origin: origin.to_string(),
                host: host.to_string(),
            });
            link.streams.retain(|tx| !tx.is_closed());
            (std::mem::take(&mut link.unsent), link.streams.clone())
        };
        let parent = &self.shared.parent;
        for (_, request) in unsent {
            parent.post(&request, origin);
        }
        if !streams.is_empty() {
            parent.post(&json!({ "roostr": "bridge-events-open" }), origin);
            for tx in streams {
                let _ = tx.unbounded_send(Ok(BackendEvent::Hello));
            }
        }
    }

    /// One request, answered by the serving computer's store.
    async fn request(&self, method: &str, path: &str, body: Option<String>) -> Result<Answer> {
        if let Some(refusal) =
            refusal(path).or_else(|| account_change(method, path, body.as_deref()))
        {
            return Err(anyhow!(refusal));
        }
        let (tx, rx) = oneshot::channel();
        let (id, post) = {
            let mut link = self.shared.link.lock();
            link.next_id += 1;
            let id = format!("r{}", link.next_id);
            link.pending.insert(id.clone(), tx);
            let request = json!({
                "roostr": "bridge-req", "id": id, "method": method, "path": path, "body": body,
            });
            match &link.ready {
                Some(ready) => (id, Some((request, ready.origin.clone()))),
                None => {
                    link.unsent.push((id.clone(), request));
                    (id, None)
                }
            }
        };
        if let Some((request, origin)) = post {
            self.shared.parent.post(&request, &origin);
        }
        let timeout = self.shared.timeout;
        match select(rx, pin!(sleep(timeout))).await {
            Either::Left((Ok(answer), _)) => answer,
            Either::Left((Err(_), _)) => Err(anyhow!("The bridge to Roostr Ext closed.")),
            Either::Right(((), _)) => {
                let mut link = self.shared.link.lock();
                link.pending.remove(&id);
                link.unsent.retain(|(waiting, _)| *waiting != id);
                Err(match &link.ready {
                    Some(ready) => anyhow!(
                        "{} didn't answer {method} {path} within {timeout:?}: Roostr Ext got no reply from it over the relays.",
                        serving_name(&ready.host)
                    ),
                    None => anyhow!(
                        "Roostr Ext didn't connect to your serving computer within {timeout:?}. Check that the extension is signed in and that computer is on."
                    ),
                })
            }
        }
    }
}

/// Watches for commits the stream didn't bring.
struct Beat<P> {
    bridge: Bridge<P>,
    /// The store's clock when it last answered, and how many payloads had come by then.
    last: Option<(String, u64)>,
    /// It didn't answer since.
    away: bool,
}

impl<P: Parent> Beat<P> {
    /// Resolves once there is something to catch up with.
    async fn missed(&mut self) {
        loop {
            sleep(self.bridge.shared.beat).await;
            let asked = self.bridge.request("GET", "/api/records/status", None);
            let clock = match asked.await {
                Ok(answer) => clock_of(&answer),
                Err(_) => {
                    self.away = true;
                    continue;
                }
            };
            let heard = self.bridge.shared.link.lock().heard;
            // What the stream did bring moved the clock too.
            let silent = self
                .last
                .as_ref()
                .is_some_and(|(was, then)| *was != clock && *then == heard);
            self.last = Some((clock, heard));
            if std::mem::take(&mut self.away) || silent {
                return;
            }
        }
    }
}

/// The store's clock, which moves with every commit; empty for a store that has none to tell.
fn clock_of(answer: &Answer) -> String {
    serde_json::from_str::<Json>(&answer.body)
        .ok()
        .and_then(|status| Some(status.get("hlc")?.as_str()?.to_string()))
        .unwrap_or_default()
}

/// A `bridge-res` as the daemon's answer, or the extension's own sentence when
/// nothing answered (`status: 0`).
fn answer(message: &Json) -> Result<Answer> {
    let status = message.get("status").and_then(Json::as_u64).unwrap_or(0);
    let error = message.get("error").and_then(Json::as_str);
    match (u16::try_from(status), error) {
        (Ok(status), None) if status != 0 => Ok(Answer {
            status,
            body: message
                .get("body")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string(),
        }),
        (_, Some(error)) if !error.is_empty() => Err(anyhow!("{error}")),
        _ => Err(anyhow!("Roostr Ext couldn't reach your serving computer.")),
    }
}

fn serving_name(host: &str) -> String {
    if host.is_empty() {
        "Your serving computer".into()
    } else {
        host.to_string()
    }
}

/// Why `path` can't go over the bridge: files and blobs (the harness's
/// `/files`, any blob route) are not carried yet, and only the store's own
/// `/api/` answers on the other side.
pub fn refusal(path: &str) -> Option<String> {
    let bare = path.split(['?', '#']).next().unwrap_or(path);
    if bare.starts_with("/files") || bare.split('/').any(|segment| segment.starts_with("blob")) {
        return Some(format!(
            "Files can't be opened over Roostr Ext's remote connection yet ({bare})."
        ));
    }
    (!bare.starts_with("/api/"))
        .then(|| format!("{bare} isn't available over Roostr Ext's remote connection."))
}

/// Resolves after `duration`, under any executor.
async fn sleep(duration: Duration) {
    #[cfg(not(target_family = "wasm"))]
    {
        async_io::Timer::after(duration).await;
    }
    #[cfg(target_family = "wasm")]
    {
        roostr_nostr::sleep(duration).await;
    }
}

impl<P: Parent> Transport for Bridge<P> {
    fn direct_lines(&self) -> bool {
        false
    }

    fn describe(&self) -> String {
        match self.host() {
            Some(host) => format!("{} through Roostr Ext", serving_name(&host)),
            None => "Roostr Ext (connecting)".into(),
        }
    }

    fn send(
        &self,
        method: &'static str,
        path: &str,
        body: Option<String>,
    ) -> BoxFuture<Result<Answer>> {
        let bridge = self.clone();
        let path = path.to_string();
        boxed(async move { bridge.request(method, &path, body).await })
    }

    /// Every bridge-event while the stream is held, and a hello when some were
    /// missed; it never fails on its own (the extension renews the relay
    /// subscription).
    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        let (tx, rx) = mpsc::unbounded();
        let origin = {
            let mut link = self.shared.link.lock();
            link.streams.retain(|tx| !tx.is_closed());
            link.streams.push(tx.clone());
            link.ready.as_ref().map(|r| r.origin.clone())
        };
        if let Some(origin) = origin {
            self.shared
                .parent
                .post(&json!({ "roostr": "bridge-events-open" }), &origin);
            let _ = tx.unbounded_send(Ok(BackendEvent::Hello));
        }
        let beat = Beat {
            bridge: self.clone(),
            last: None,
            away: false,
        };
        let caught_up = futures::stream::unfold(beat, |mut beat| async move {
            beat.missed().await;
            Some((Ok(BackendEvent::Hello), beat))
        });
        boxed_stream(futures::stream::select(rx, caught_up))
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt as _;

    use super::*;
    use crate::backend::Backend as _;
    use crate::daemon_api::DaemonApi;

    const EXT: &str = "chrome-extension://abcdefghijklmnop";

    /// A parent that keeps what the app posted.
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<(Json, String)>>>);

    impl Parent for Recorder {
        fn post(&self, message: &Json, target_origin: &str) {
            self.0
                .lock()
                .push((message.clone(), target_origin.to_string()));
        }
    }

    impl Recorder {
        fn kinds(&self) -> Vec<String> {
            self.0
                .lock()
                .iter()
                .map(|(m, _)| m["roostr"].as_str().unwrap_or_default().to_string())
                .collect()
        }
    }

    fn ready(bridge: &Bridge<Recorder>) {
        bridge.receive(
            EXT,
            &json!({ "roostr": "bridge-ready", "host": "Mac Studio" }),
        );
    }

    #[test]
    fn only_extension_pages_may_speak_to_the_app() {
        assert!(accepts_origin(EXT));
        assert!(!accepts_origin("chrome-extension://"));
        assert!(!accepts_origin("https://roostr.space"));
        assert!(!accepts_origin("https://evil.example"));
        assert!(!accepts_origin("null"));

        let parent = Recorder::default();
        let bridge = Bridge::new(parent.clone());
        bridge.receive(
            "https://evil.example",
            &json!({ "roostr": "bridge-ready", "host": "x" }),
        );
        assert_eq!(
            bridge.host(),
            None,
            "a web page can't make the bridge ready"
        );
        ready(&bridge);
        assert_eq!(bridge.host().as_deref(), Some("Mac Studio"));
    }

    #[test]
    fn requests_wait_for_ready_then_go_to_the_extensions_origin_and_take_its_answer() {
        let parent = Recorder::default();
        let bridge = Bridge::new(parent.clone());
        bridge.hello();
        let api = DaemonApi::over(bridge.clone());
        assert!(!api.direct_lines(), "relay chat must not open WebRTC lines");
        let settings = std::thread::spawn(move || futures::executor::block_on(api.settings()));
        while parent.0.lock().len() < 1 || bridge.shared.link.lock().unsent.is_empty() {
            std::thread::yield_now();
        }
        assert_eq!(parent.kinds(), ["bridge-hello"], "nothing before ready");
        assert_eq!(parent.0.lock()[0].1, "*");

        ready(&bridge);
        let (request, origin) = parent.0.lock()[1].clone();
        assert_eq!(origin, EXT);
        assert_eq!(request["roostr"], "bridge-req");
        assert_eq!(request["method"], "GET");
        assert_eq!(request["path"], "/api/settings");
        assert_eq!(request["body"], Json::Null);
        let id = request["id"].as_str().expect("an id").to_string();
        // Another extension can't answer for this one.
        bridge.receive(
            "chrome-extension://other",
            &json!({ "roostr": "bridge-res", "id": id, "status": 200, "body": "{}" }),
        );
        bridge.receive(
            EXT,
            &json!({ "roostr": "bridge-res", "id": id, "status": 200,
                "body": r#"{"hasKey":true,"authorId":"me"}"# }),
        );
        let settings = settings.join().unwrap().expect("settings");
        assert!(settings.has_key);
        assert_eq!(settings.author_id, "me");
    }

    #[test]
    fn the_extensions_errors_and_the_stores_refusals_are_the_requests_errors() {
        let parent = Recorder::default();
        let bridge = Bridge::new(parent.clone());
        ready(&bridge);
        let api = DaemonApi::over(bridge.clone());
        let answer_last = |reply: Json| {
            let (request, _) = parent.0.lock().last().cloned().expect("a request");
            let mut reply = reply;
            reply["roostr"] = json!("bridge-res");
            reply["id"] = request["id"].clone();
            bridge.receive(EXT, &reply);
        };

        let query = api.query(&json!({ "type": "task" }));
        let thread = std::thread::spawn(move || futures::executor::block_on(query));
        while parent.0.lock().is_empty() {
            std::thread::yield_now();
        }
        let (request, _) = parent.0.lock()[0].clone();
        assert_eq!(request["method"], "POST");
        assert_eq!(
            serde_json::from_str::<Json>(request["body"].as_str().unwrap()).unwrap(),
            json!({ "type": "task" })
        );
        answer_last(json!({ "status": 0, "error": "Studio unreachable: no relay" }));
        let error = thread.join().unwrap().expect_err("unreachable");
        assert_eq!(error.to_string(), "Studio unreachable: no relay");

        let relations = api.relations();
        let thread = std::thread::spawn(move || futures::executor::block_on(relations));
        while parent.0.lock().len() < 2 {
            std::thread::yield_now();
        }
        answer_last(json!({ "status": 500, "body": r#"{"error":"store busy"}"# }));
        let error = thread.join().unwrap().expect_err("a 500");
        assert_eq!(error.to_string(), "/api/relations: 500 store busy");
    }

    #[test]
    fn an_unanswered_request_times_out_with_a_clear_error() {
        let parent = Recorder::default();
        let bridge = Bridge::with_times(parent.clone(), Duration::from_millis(50), BEAT);
        let api = DaemonApi::over(bridge.clone());
        let error = futures::executor::block_on(api.channels()).expect_err("no extension");
        assert!(
            error.to_string().starts_with("Roostr Ext didn't connect"),
            "{error}"
        );
        assert!(bridge.shared.link.lock().unsent.is_empty());
        ready(&bridge);
        assert_eq!(
            parent.kinds(),
            Vec::<String>::new(),
            "the dropped request is not sent late"
        );

        let error = futures::executor::block_on(api.channels()).expect_err("no answer");
        assert_eq!(
            error.to_string(),
            "Mac Studio didn't answer GET /api/channels within 50ms: Roostr Ext got no reply from it over the relays."
        );
        assert!(bridge.shared.link.lock().pending.is_empty());
        // A late answer finds nothing waiting.
        let (request, _) = parent.0.lock()[0].clone();
        bridge.receive(
            EXT,
            &json!({ "roostr": "bridge-res", "id": request["id"], "status": 200, "body": "[]" }),
        );
    }

    #[test]
    fn file_and_blob_paths_fail_at_once_without_a_message() {
        let parent = Recorder::default();
        let bridge = Bridge::new(parent.clone());
        ready(&bridge);
        for path in [
            "/files/abc",
            "/files?name=x",
            "/api/blobs/abc",
            "/pair/challenge",
        ] {
            let error =
                futures::executor::block_on(bridge.send("GET", path, None)).expect_err(path);
            assert!(
                error.to_string().contains("Roostr Ext's remote connection"),
                "{error}"
            );
        }
        assert!(
            futures::executor::block_on(bridge.send("GET", "/files/abc", None))
                .unwrap_err()
                .to_string()
                .starts_with("Files can't be opened")
        );
        assert!(parent.0.lock().is_empty());
    }

    #[test]
    fn event_payloads_become_the_streams_events_after_a_hello() {
        let parent = Recorder::default();
        let bridge = Bridge::new(parent.clone());
        let api = DaemonApi::over(bridge.clone());
        let mut events = futures::executor::block_on_stream(api.events());
        assert!(parent.0.lock().is_empty(), "opened only once ready");
        ready(&bridge);
        assert_eq!(parent.kinds(), ["bridge-events-open"]);
        assert_eq!(parent.0.lock()[0].1, EXT);
        for data in [
            r#"{"objectId":"doc-1"}"#,
            "not json",
            r#"{"type":"signal","signal":{"type":"hello"},"space":"sp"}"#,
        ] {
            bridge.receive(EXT, &json!({ "roostr": "bridge-event", "data": data }));
        }
        bridge.receive(
            "https://evil.example",
            &json!({ "roostr": "bridge-event", "data": r#"{"objectId":"forged"}"# }),
        );
        assert_eq!(events.next().unwrap().unwrap(), BackendEvent::Hello);
        assert_eq!(
            events.next().unwrap().unwrap(),
            BackendEvent::Committed("doc-1".into())
        );
        assert_eq!(
            events.next().unwrap().unwrap(),
            BackendEvent::Signal {
                signal: json!({ "type": "hello" }),
                space: Some("sp".into()),
            }
        );
        // A second ready (the extension reconnected) reopens the stream.
        ready(&bridge);
        assert_eq!(events.next().unwrap().unwrap(), BackendEvent::Hello);
        assert_eq!(parent.kinds(), ["bridge-events-open", "bridge-events-open"]);
        let mut rest = api.events();
        drop(events);
        bridge.receive(
            EXT,
            &json!({ "roostr": "bridge-event", "data": r#"{"objectId":"d2"}"# }),
        );
        assert_eq!(
            futures::executor::block_on(rest.next()).unwrap().unwrap(),
            BackendEvent::Hello
        );
        assert_eq!(
            futures::executor::block_on(rest.next()).unwrap().unwrap(),
            BackendEvent::Committed("d2".into())
        );
    }

    /// The store as the panel relays it: its clock, or none while it can't be reached.
    #[derive(Clone)]
    struct Host(Arc<Mutex<Option<u64>>>, Arc<Mutex<Option<Bridge<Host>>>>);

    impl Parent for Host {
        fn post(&self, message: &Json, _: &str) {
            let (Some(clock), Some(bridge)) = (*self.0.lock(), self.1.lock().clone()) else {
                return;
            };
            if message["path"] == "/api/records/status" {
                let id = message["id"].clone();
                // The answer never comes before the request returns.
                std::thread::spawn(move || {
                    bridge.receive(
                        EXT,
                        &json!({ "roostr": "bridge-res", "id": id, "status": 200,
                            "body": json!({ "hlc": clock.to_string() }).to_string() }),
                    );
                });
            }
        }
    }

    #[test]
    fn a_commit_the_stream_missed_is_caught_up_with() {
        const BEAT: Duration = Duration::from_millis(20);
        let host = Host(Arc::new(Mutex::new(Some(1))), Arc::default());
        let bridge = Bridge::with_times(host.clone(), Duration::from_millis(200), BEAT);
        *host.1.lock() = Some(bridge.clone());
        bridge.receive(EXT, &json!({ "roostr": "bridge-ready", "host": "Mac Studio" }));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut events = bridge.events();
        std::thread::spawn(move || {
            while let Some(event) = futures::executor::block_on(events.next()) {
                if tx.send(event.unwrap()).is_err() {
                    return;
                }
            }
        });
        let next = || rx.recv_timeout(Duration::from_secs(5)).expect("an event");
        let quiet = || rx.recv_timeout(BEAT * 8).is_err();
        assert_eq!(next(), BackendEvent::Hello);
        assert!(quiet(), "nothing was written");

        // Written while the relay was away, so no event came.
        *host.0.lock() = Some(2);
        assert_eq!(next(), BackendEvent::Hello);
        assert!(quiet(), "caught up with once");

        // The computer was away, and is back.
        *host.0.lock() = None;
        std::thread::sleep(Duration::from_millis(400));
        *host.0.lock() = Some(2);
        assert_eq!(next(), BackendEvent::Hello);
        assert!(quiet());
    }

    #[test]
    fn a_commit_the_stream_brought_is_no_reason_to_catch_up() {
        let parent = Recorder::default();
        let bridge = Bridge::with_times(parent.clone(), REQUEST_TIMEOUT, Duration::from_millis(5));
        ready(&bridge);
        let mut beat = Beat {
            bridge: bridge.clone(),
            last: Some(("1".into(), 0)),
            away: false,
        };
        let watching = std::thread::spawn(move || {
            futures::executor::block_on(async {
                let missed = pin!(beat.missed());
                matches!(
                    select(missed, pin!(sleep(Duration::from_secs(1)))).await,
                    Either::Left(_)
                )
            })
        });
        bridge.receive(
            EXT,
            &json!({ "roostr": "bridge-event", "data": r#"{"objectId":"doc-1"}"# }),
        );
        let mut answered = 0;
        while !watching.is_finished() {
            let posted: Vec<Json> = parent.0.lock()[answered..]
                .iter()
                .map(|(m, _)| m.clone())
                .collect();
            answered += posted.len();
            for request in posted {
                bridge.receive(
                    EXT,
                    &json!({ "roostr": "bridge-res", "id": request["id"], "status": 200,
                        "body": r#"{"hlc":"2"}"# }),
                );
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(answered > 1, "the store was asked");
        assert!(!watching.join().unwrap());
    }

    #[test]
    fn changing_the_account_never_goes_to_the_serving_computer() {
        let parent = Recorder::default();
        let bridge = Bridge::new(parent.clone());
        ready(&bridge);
        for action in ["nostr_key_import", "nostr_relays_set", "logout"] {
            let body = json!({ "action": action }).to_string();
            let sent = futures::executor::block_on(bridge.send("POST", "/api/mutate", Some(body)));
            assert!(sent.is_err(), "{action}");
        }
        assert!(parent.kinds().is_empty(), "nothing went to the extension");
        let edit = json!({ "action": "set_field" }).to_string();
        assert_eq!(account_change("POST", "/api/mutate", Some(&edit)), None);
    }
}
