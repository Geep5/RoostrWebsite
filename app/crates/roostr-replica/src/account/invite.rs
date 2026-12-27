//! Join links and requests. Requests this identity received as a space
//! administrator are kept in [`LocalKv`] under `roostr-join-requests`.

use roostr_nostr::nip59::JoinRequest as JoinRumor;
use roostr_nostr::relay::publish_any;
use roostr_nostr::{DEFAULT_RELAYS, Keys, Relay};
use serde::{Deserialize, Serialize};

use super::PUBLISH_TIMEOUT;
use crate::local::LocalKv;

const JOIN_REQUESTS: &str = "roostr-join-requests";

/// A request to join a space this device administers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinRequest {
    /// "spaceId/requesterHex": the stable dedupe key.
    pub key: String,
    pub space: String,
    pub space_name: String,
    pub requester: String,
    pub requester_npub: String,
    /// The requester's kind-0 name at request time, when the relays had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// Unix ms.
    pub at: i64,
}

/// A join link's payload (`/j` page).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinLink {
    pub space: String,
    /// The owner's npub (or hex).
    pub owner: String,
    /// Relays to knock on; empty = the defaults.
    pub relays: Vec<String>,
}

pub fn list_join_requests(local: &dyn LocalKv) -> Vec<JoinRequest> {
    local
        .get(JOIN_REQUESTS)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_join_requests(local: &dyn LocalKv, requests: &[JoinRequest]) {
    match serde_json::to_string(requests) {
        Ok(raw) => local.set(JOIN_REQUESTS, Some(&raw)),
        Err(error) => log::warn!("[account] join requests: {error}"),
    }
}

pub fn clear_join_request(local: &dyn LocalKv, key: &str) {
    let rest: Vec<JoinRequest> = list_join_requests(local)
        .into_iter()
        .filter(|r| r.key != key)
        .collect();
    write_join_requests(local, &rest);
}

/// Record (or refresh) a request; its key is derived from space and requester.
pub(super) fn record_join_request(local: &dyn LocalKv, mut request: JoinRequest) {
    request.key = format!("{}/{}", request.space, request.requester);
    let mut rest: Vec<JoinRequest> = list_join_requests(local)
        .into_iter()
        .filter(|r| r.key != request.key)
        .collect();
    rest.push(request);
    write_join_requests(local, &rest);
}

/// Send a join request to a space owner (the public join page).
pub async fn send_join_request(keys: &Keys, link: &JoinLink) -> anyhow::Result<()> {
    let owner =
        roostr_nostr::keys::npub_to_hex(&link.owner).ok_or_else(|| anyhow::anyhow!("bad owner key in the link"))?;
    let urls: Vec<String> = if link.relays.is_empty() {
        DEFAULT_RELAYS.iter().map(|r| r.to_string()).collect()
    } else {
        link.relays.clone()
    };
    let relays: Vec<Relay> = urls.into_iter().map(Relay::new).collect();
    let wrap = JoinRumor {
        space: link.space.clone(),
    }
    .wrap(keys, &owner)?;
    let result = publish_any(&relays, &wrap, PUBLISH_TIMEOUT).await;
    for relay in &relays {
        relay.disconnect();
    }
    Ok(result?)
}
