//! What relays pass on and never keep: agents' live progress on a reply
//! (kind [`kinds::LIVE`]) and direct-line signals (kind [`kinds::SIGNAL`],
//! `roostr_direct`), introductions between this device and the computers
//! running agents.
//!
//! Sealed like the account's records: its own scope under the identity's
//! self conversation key, a shared space's under the space key with `h` = the
//! space tag. Progress also carries `h` = its object; a signal in the
//! account's own scope has no tags. Trust is by signer: this account
//! anywhere, another signer only in a space it may write in.

use std::sync::{Arc, Weak};

use anyhow::anyhow;
use futures::StreamExt as _;
use futures::future::{AbortHandle, Abortable};
use roostr_core::live::LiveEvent;
use roostr_nostr::relay::{LiveItem, live, publish_any};
use roostr_nostr::{Event, EventTemplate, Filter, kinds, nip44, now_s};
use serde_json::Value as Json;

use super::{Inner, PUBLISH_TIMEOUT};
use crate::records::blind;

/// Remembered event ids.
const HEARD_KEPT: usize = 4096;
const KINDS: [u32; 2] = [kinds::LIVE, kinds::SIGNAL];

impl Inner {
    /// From now on: this account's events and every shared space's.
    fn filters(&self) -> Vec<Filter> {
        let filter = || Filter::new().kinds(KINDS).since(now_s());
        let tags: Vec<String> = self.state.lock().shared.values().map(|s| s.tag.clone()).collect();
        let mut filters = vec![filter().authors([self.pk.clone()])];
        if !tags.is_empty() {
            filters.push(filter().tag('h', tags));
        }
        filters
    }

    /// (Re)subscribes on every relay with the current spaces; nothing before
    /// the start or after the stop.
    pub(super) fn listen(self: &Arc<Self>) {
        let mut handles = Vec::with_capacity(self.relays.len());
        let mut tasks = Vec::with_capacity(self.relays.len());
        for relay in &self.relays {
            let (handle, registration) = AbortHandle::new_pair();
            handles.push(handle);
            let this: Weak<Inner> = Arc::downgrade(self);
            let filters = {
                let this = this.clone();
                move || this.upgrade().map(|this| this.filters()).unwrap_or_default()
            };
            let events = live(relay.clone(), filters);
            let listening = async move {
                let mut events = std::pin::pin!(events);
                while let Some(item) = events.next().await {
                    let Some(this) = this.upgrade() else { return };
                    if let LiveItem::Event(event) = item {
                        this.hear(&event);
                    }
                }
            };
            tasks.push(Abortable::new(listening, registration));
        }
        let previous = {
            let mut st = self.state.lock();
            if !st.started || st.stopped {
                return;
            }
            std::mem::replace(&mut st.listening, handles)
        };
        for task in previous {
            task.abort();
        }
        for task in tasks {
            crate::rt::spawn(async move {
                let _ = task.await;
            });
        }
    }

    fn hear(&self, event: &Event) {
        {
            let mut st = self.state.lock();
            if st.stopped || st.heard.contains(&event.id) {
                return;
            }
            if st.heard.len() >= HEARD_KEPT {
                st.heard.clear();
            }
            st.heard.insert(event.id.clone());
        }
        let Some((payload, space)) = self.open(event) else {
            return;
        };
        match event.kind {
            kinds::LIVE => {
                if let Some(progress) = LiveEvent::parse(&payload) {
                    self.host.on_live(progress);
                }
            }
            _ => self.host.on_signal(payload, space),
        }
    }

    /// The payload and the shared space it counts in, when it is from
    /// someone listened to.
    fn open(&self, event: &Event) -> Option<(Json, Option<String>)> {
        let own = event.pubkey == self.pk;
        let tags: Vec<&str> = event.tag_values("h").collect();
        let (key, prefix, space) = {
            let st = self.state.lock();
            match st.shared.values().find(|space| tags.contains(&space.tag.as_str())) {
                Some(space) if own || space.writes(&event.pubkey, &self.pk) => {
                    let id = (!own).then(|| space.info.space_id.clone());
                    (space.key, space.info.key_hex.as_bytes().to_vec(), id)
                }
                None if own && (event.kind == kinds::LIVE || tags.is_empty()) => {
                    (self.conversation, self.keys.secret_bytes().to_vec(), None)
                }
                _ => return None,
            }
        };
        let text = nip44::decrypt(&event.content, &key).ok()?;
        let payload: Json = serde_json::from_str(&text).ok().filter(Json::is_object)?;
        // Progress says which object it is about in the clear too.
        if event.kind == kinds::LIVE && !tags.contains(&blind(&prefix, payload["object"].as_str()?).as_str()) {
            return None;
        }
        Some((payload, space))
    }

    /// Seal and send one signal payload: in `space` (`None` = this
    /// account's own scope), or - a hello - in every scope.
    pub(super) async fn publish_signal(&self, payload: Json, space: Option<String>) -> anyhow::Result<()> {
        let hello = payload.get("type").and_then(Json::as_str) == Some("hello");
        let content = payload.to_string();
        let mut seals: Vec<([u8; 32], Vec<Vec<String>>)> = Vec::new();
        if hello || space.is_none() {
            seals.push((self.conversation, Vec::new()));
        }
        for shared in self.state.lock().shared.values() {
            if hello || space.as_deref() == Some(shared.info.space_id.as_str()) {
                seals.push((shared.key, vec![vec!["h".to_string(), shared.tag.clone()]]));
            }
        }
        if seals.is_empty() {
            return Err(anyhow!("no key for space {}", space.unwrap_or_default()));
        }
        let mut sent = 0;
        let mut failure = None;
        for (key, tags) in seals {
            let event = self.keys.sign(EventTemplate {
                kind: kinds::SIGNAL,
                created_at: now_s(),
                tags,
                content: nip44::encrypt(&content, &key).map_err(|e| anyhow!("nip44: {e}"))?,
            });
            match publish_any(&self.relays, &event, PUBLISH_TIMEOUT).await {
                Ok(()) => sent += 1,
                Err(error) => failure = Some(error),
            }
        }
        match failure {
            Some(error) if sent == 0 => Err(anyhow!("no relay took the signal: {error}")),
            _ => Ok(()),
        }
    }
}
