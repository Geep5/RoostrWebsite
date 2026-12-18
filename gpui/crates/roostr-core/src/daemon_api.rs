//! The daemon's API (`glonOdin/README.md`) as the app's [`Backend`], over a
//! [`Transport`] that carries one request and the commit stream: the
//! desktop's blocking HTTP with the service token ([`crate::daemon`]), a
//! browser tab's paired `fetch` (`web.rs`), or Roostr Ext's pipe to the
//! serving computer ([`crate::bridge`]). The paths, the bodies and the
//! decoding of the answers live here once.

use anyhow::{Context as _, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value as Json;

use crate::backend::{Backend, BackendEvent, JsonMap, encode_path_segment, mutate_result};
use crate::types::{Object, ObjectSummary, QueryResult, RelationDef, Settings, Space};
use roostr_rt::{BoxFuture, BoxStream, MaybeSend, MaybeSync, boxed};

/// The daemon's answer to one request, whatever its status.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub body: String,
}

/// How requests reach the daemon.
pub trait Transport: MaybeSend + MaybeSync + 'static {
    /// Where they go, for status UI ("glon-odin at http://127.0.0.1:7333").
    fn describe(&self) -> String;
    /// `method` `path` with `body` (JSON text). Any answer resolves; an
    /// error is the transport's own sentence: nothing answered, or the
    /// daemon refused its credential.
    fn send(
        &self,
        method: &'static str,
        path: &str,
        body: Option<String>,
    ) -> BoxFuture<Result<Answer>>;
    /// One connection to the commit stream, as [`Backend::events`].
    fn events(&self) -> BoxStream<Result<BackendEvent>>;
    /// Whether this transport carries WebRTC direct-line signals. Relay bridge/remote transports
    /// refuse them: their chat and object changes must not queue behind direct-line traffic.
    fn direct_lines(&self) -> bool {
        true
    }
}

/// [`Backend`] over the daemon's API.
pub struct DaemonApi<T> {
    transport: T,
}

impl<T: Transport> DaemonApi<T> {
    pub fn over(transport: T) -> Self {
        Self { transport }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    fn request<R: DeserializeOwned + MaybeSend + 'static>(
        &self,
        method: &'static str,
        path: String,
        body: Option<Json>,
    ) -> BoxFuture<Result<R>> {
        let sent = self
            .transport
            .send(method, &path, body.map(|body| body.to_string()));
        boxed(async move { decode(&path, sent.await?) })
    }

    fn get<R: DeserializeOwned + MaybeSend + 'static>(
        &self,
        path: impl Into<String>,
    ) -> BoxFuture<Result<R>> {
        self.request("GET", path.into(), None)
    }

    fn post<R: DeserializeOwned + MaybeSend + 'static>(
        &self,
        path: impl Into<String>,
        body: Json,
    ) -> BoxFuture<Result<R>> {
        self.request("POST", path.into(), Some(body))
    }
}

/// Why a request mustn't go to a serving computer over a remote connection (Roostr Ext's bridge, a
/// roostr.space tab over the relay): it changes the account's key or relays, which there would be
/// that computer's own identity, not this browser's.
pub fn account_change(method: &str, path: &str, body: Option<&str>) -> Option<String> {
    if method != "POST" || path.split(['?', '#']).next() != Some("/api/mutate") {
        return None;
    }
    let body = serde_json::from_str::<Json>(body?).ok()?;
    matches!(
        body.get("action").and_then(Json::as_str)?,
        "nostr_key_import" | "nostr_relays_set" | "logout"
    )
    .then(|| "That changes the serving computer's own account; change it on that computer.".into())
}

/// A 2xx answer's JSON; otherwise `<path>: <status> <the daemon's error sentence>`.
fn decode<R: DeserializeOwned>(path: &str, answer: Answer) -> Result<R> {
    let Answer { status, body } = answer;
    if !(200..300).contains(&status) {
        let detail = serde_json::from_str::<Json>(&body)
            .ok()
            .and_then(|j| j.get("error").and_then(Json::as_str).map(str::to_string))
            .unwrap_or(body);
        bail!("{path}: {status} {detail}");
    }
    serde_json::from_str(&body).with_context(|| format!("{path}: unexpected response"))
}

impl<T: Transport> Backend for DaemonApi<T> {
    fn describe(&self) -> String {
        self.transport.describe()
    }

    fn settings(&self) -> BoxFuture<Result<Settings>> {
        self.get("/api/settings")
    }

    fn objects(&self) -> BoxFuture<Result<Vec<ObjectSummary>>> {
        self.get("/api/objects")
    }

    fn object(&self, id: &str) -> BoxFuture<Result<Object>> {
        self.get(format!("/api/objects/{}", encode_path_segment(id)))
    }

    fn channels(&self) -> BoxFuture<Result<Vec<Space>>> {
        self.get("/api/channels")
    }

    fn relations(&self) -> BoxFuture<Result<Vec<RelationDef>>> {
        self.get("/api/relations")
    }

    fn query(&self, body: &Json) -> BoxFuture<Result<QueryResult>> {
        self.post("/api/query", body.clone())
    }

    fn mutate(&self, action: &str, mut params: JsonMap) -> BoxFuture<Result<JsonMap>> {
        let action = action.to_string();
        params.insert("action".into(), Json::String(action.clone()));
        let request = self.post::<JsonMap>("/api/mutate", Json::Object(params));
        boxed(async move { mutate_result(&action, request.await?) })
    }

    fn serving(&self, object_ids: &[String]) -> BoxFuture<Result<JsonMap>> {
        self.post(
            "/api/serving",
            serde_json::json!({ "objectIds": object_ids }),
        )
    }

    fn sync_digest(&self) -> BoxFuture<Result<JsonMap>> {
        self.get("/api/sync/digest")
    }

    fn engine_status(&self) -> Option<BoxFuture<Result<JsonMap>>> {
        Some(self.get("/api/records/status"))
    }

    fn direct_lines(&self) -> bool {
        self.transport.direct_lines()
    }

    /// `signal_publish`: the store seals it for `space` and sends it out.
    fn publish_signal(&self, signal: Json, space: Option<String>) -> BoxFuture<Result<()>> {
        let request = self.mutate(
            "signal_publish",
            crate::direct::publish_params(signal, space),
        );
        boxed(async move { request.await.map(drop) })
    }

    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        self.transport.events()
    }
}
