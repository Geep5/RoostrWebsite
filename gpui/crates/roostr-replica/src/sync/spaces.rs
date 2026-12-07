//! Shared-space duties on the wire (sync.ts "Gift wraps" and owner duties):
//! space keys in by gift wrap, join requests in, invites out, the relay
//! write-allowlist and the h-deletion of a vanished space.
//!
//! Device-local bookkeeping lives in [`crate::local::LocalKv`] under the
//! Svelte app's `localStorage` names, so a browser replica and this one
//! agree on what was already sent or seen.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use roostr_nostr::nip44;
use roostr_nostr::nip59::{self, JoinRequest as JoinRumor, SpaceInvite};
use roostr_nostr::relay::{publish_any, query_many};
use roostr_nostr::spacekeys::KeyFile;
use roostr_nostr::{Event, EventTemplate, Filter, kinds, profile};

use super::invite::{JoinRequest, record_join_request};
use super::{Inner, PAGE_TIMEOUT, PUBLISH_TIMEOUT, now_ms, now_s};

const WRAPS_SEEN: &str = "roostr-wraps-seen";
const WRAPS_SEEN_KEPT: usize = 2000;
const INVITES_SENT: &str = "roostr-invites-sent";
const SPACE_DELETIONS_SENT: &str = "roostr-space-deletions-sent";
/// How long a requester's kind-0 lookup may take.
const PROFILE_TIMEOUT: Duration = Duration::from_secs(8);
/// Record mode: how often the keyring backup and gift wraps are fetched again.
const KEYS_PERIOD: Duration = Duration::from_secs(30);

impl Inner {
    /// Record mode, where this relay sync never starts: space keys still
    /// arrive through it - the account's keyring backup (a space shared or
    /// re-keyed on another device) and gift wraps addressed to it (invites,
    /// join requests) - now and every [`KEYS_PERIOD`] until the session ends.
    pub(super) fn spawn_keys(self: Arc<Self>) {
        let weak = Arc::downgrade(&self);
        drop(self);
        crate::rt::spawn(async move {
            loop {
                let Some(this) = weak.upgrade() else { return };
                if this.stopped() {
                    return;
                }
                this.fetch_wraps().await;
                this.fetch_keyring_backup().await;
                drop(this);
                roostr_nostr::sleep(KEYS_PERIOD).await;
            }
        });
    }

    fn read_json<T: serde::de::DeserializeOwned + Default>(&self, key: &str) -> T {
        self.local
            .get(key)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn write_json<T: serde::Serialize + ?Sized>(&self, key: &str, value: &T) {
        match serde_json::to_string(value) {
            Ok(raw) => self.local.set(key, Some(&raw)),
            Err(error) => log::warn!("[sync] {key}: {error}"),
        }
    }

    /// Every gift wrap addressed to us, oldest first.
    pub(super) async fn fetch_wraps(&self) {
        let filter = Filter::new()
            .kinds([kinds::GIFT_WRAP])
            .tag('p', [self.pk.clone()]);
        let Ok(mut wraps) = query_many(&self.relays, &[filter], PAGE_TIMEOUT).await else {
            return; // unreachable relays: the live subscription catches up
        };
        wraps.sort_by_key(|w| w.created_at);
        for wrap in &wraps {
            self.handle_wrap(wrap).await;
        }
    }

    /// This identity's newest keyring backup (kind 30078, `d` =
    /// roostr-keyring), merged in: a space created on another device of the
    /// account - the daemon publishes its keyring - becomes shared here.
    pub(super) async fn fetch_keyring_backup(&self) {
        let filter = Filter::new()
            .kinds([kinds::KEYRING])
            .authors([self.pk.clone()])
            .tag('d', [kinds::KEYRING_D.to_string()]);
        let Ok(events) = query_many(&self.relays, &[filter], PAGE_TIMEOUT).await else {
            return; // unreachable relays: the live subscription delivers it
        };
        if let Some(newest) = events.iter().max_by_key(|e| e.created_at) {
            self.merge_keyring_backup(newest);
        }
    }

    /// Merge one keyring backup (nostrsync.ts `mergeKeyring`): a space this
    /// device lacks is added as the backup has it, and a newer keyId (a
    /// rotation elsewhere) replaces the one held; an equal or older one
    /// leaves the local entry. A vanished or left space stays gone.
    pub(super) fn merge_keyring_backup(&self, event: &Event) {
        if event.kind != kinds::KEYRING
            || event.pubkey != self.pk
            || event.tag("d") != Some(kinds::KEYRING_D)
        {
            return;
        }
        let remote = nip44::conversation_key(&self.keys, &self.pk)
            .map_err(|e| e.to_string())
            .and_then(|ck| nip44::decrypt(&event.content, &ck).map_err(|e| e.to_string()))
            .and_then(|text| KeyFile::parse(&text).map_err(|e| e.to_string()));
        let remote = match remote {
            Ok(file) => file,
            Err(error) => {
                log::warn!("[sync] keyring backup: {error}");
                return;
            }
        };
        let mut added = 0;
        for (space_id, mut entry) in remote.channels {
            if !roostr_nostr::keys::is_hex32(&entry.key) || self.host.space_gone(&space_id) {
                continue;
            }
            // A space the account owns carries no owner in the backup; here it
            // names us, which marks the key as the account's own shared space
            // (followed even before its member list arrives), unlike a key
            // this device made for a space nobody joined.
            if entry.owner.as_deref().is_none_or(str::is_empty) {
                entry.owner = Some(self.pk.clone());
            }
            let held = match self.keyring.get(&space_id) {
                Ok(held) => held,
                Err(error) => {
                    log::warn!("[sync] keyring backup: {error}");
                    return;
                }
            };
            let upgrade = held.as_ref().is_some_and(|h| {
                h.key_id == entry.key_id && h.key == entry.key && h.owner.is_none()
            });
            if !upgrade && held.is_some_and(|h| h.key_id >= entry.key_id) {
                continue;
            }
            match self.keyring.set(&space_id, entry) {
                Ok(()) => added += 1,
                Err(error) => log::warn!("[sync] keyring backup: {error}"),
            }
        }
        roostr_core::sync_trace!("keyring backup merged: {added} space key(s) new or newer");
        if added > 0 {
            self.host.on_space_key();
        }
    }

    pub(super) async fn handle_wrap(&self, event: &Event) {
        let mut seen: Vec<String> = self.read_json(WRAPS_SEEN);
        if seen.contains(&event.id) {
            return;
        }
        seen.push(event.id.clone());
        let skip = seen.len().saturating_sub(WRAPS_SEEN_KEPT);
        self.write_json(WRAPS_SEEN, &seen[skip..]);
        let Ok(rumor) = nip59::unwrap(event, &self.keys) else {
            return; // not ours / garbled
        };
        if let Some(invite) = SpaceInvite::parse(&rumor) {
            // A vanished or left space stays gone: a late key must not
            // replace the one its h-deletion is addressed with.
            if self.host.space_gone(&invite.space) {
                return;
            }
            match self.keyring.accept_invite(
                &invite.space,
                &rumor.pubkey,
                &invite.key,
                invite.key_id,
                &self.pk,
            ) {
                Ok(true) => self.host.on_space_key(),
                Ok(false) => {}
                Err(error) => log::warn!("[sync] space key import: {error}"),
            }
        } else if let Some(request) = JoinRumor::parse(&rumor) {
            // Only the administrator of the space collects requests.
            let administers = self
                .state
                .lock()
                .shared
                .get(&request.space)
                .is_some_and(|sp| sp.info.owner.as_deref().is_none_or(|o| o == self.pk));
            if !administers {
                return;
            }
            // The requester's public profile, so the owner can put a face to the knock.
            let profile = profile::fetch(&self.relays, &rumor.pubkey, PROFILE_TIMEOUT)
                .await
                .ok()
                .flatten();
            let name = profile
                .as_ref()
                .and_then(|p| profile::display_name(p))
                .map(str::to_string);
            let picture = profile
                .as_ref()
                .and_then(|p| p.get("picture")?.as_str().map(str::to_string));
            record_join_request(
                self.local.as_ref(),
                JoinRequest {
                    key: String::new(),
                    space: request.space,
                    space_name: String::new(),
                    requester_npub: roostr_nostr::bech32::encode(
                        "npub",
                        &hex::decode(&rumor.pubkey).unwrap_or_default(),
                    ),
                    requester: rumor.pubkey,
                    name,
                    picture,
                    at: now_ms(),
                },
            );
            self.host.on_join_request();
        }
    }

    /// Owner duty: gift-wrap the current key to every member that has not
    /// received this keyId yet. Idempotent per (member, keyId).
    pub(super) async fn send_invite_wraps(
        &self,
        space_id: String,
        key_hex: String,
        key_id: i64,
        name: String,
        members: Vec<String>,
    ) {
        let invite = SpaceInvite {
            space: space_id.clone(),
            name,
            key: key_hex,
            key_id: key_id.max(1) as u64,
        };
        for member in members {
            if member == self.pk {
                continue;
            }
            let key = format!("{space_id}/{member}");
            let sent: BTreeMap<String, i64> = self.read_json(INVITES_SENT);
            if sent.get(&key) == Some(&key_id) {
                continue;
            }
            let Ok(wrap) = invite.wrap(&self.keys, &member) else {
                continue; // not a valid pubkey
            };
            if publish_any(&self.relays, &wrap, PUBLISH_TIMEOUT)
                .await
                .is_ok()
            {
                // Re-read: another invite may have been recorded meanwhile.
                let mut sent: BTreeMap<String, i64> = self.read_json(INVITES_SENT);
                sent.insert(key, key_id);
                self.write_json(INVITES_SENT, &sent);
            }
            // Refused: retried on the next refresh.
        }
    }

    /// Owner duty: the relay write-allowlist (kind 30100).
    pub(super) async fn publish_allowlist(&self, writers: Vec<String>) {
        let mut tags = vec![vec!["d".to_string(), kinds::ALLOWLIST_D.to_string()]];
        tags.extend(
            writers
                .into_iter()
                .filter(|w| *w != self.pk)
                .map(|w| vec!["p".to_string(), w]),
        );
        let event = self.keys.sign(EventTemplate {
            kind: kinds::ALLOWLIST,
            created_at: now_s() as u64,
            tags,
            content: String::new(),
        });
        // Retried on the next refresh.
        let _ = publish_any(&self.relays, &event, PUBLISH_TIMEOUT).await;
    }

    /// The h-deletion of a vanished space: asks the relays to drop every
    /// event in the space this identity authored - and, from the owner,
    /// every event naming it as owner, which is also the signal members
    /// vanish the space on. Sent until a relay accepts it, then never again.
    pub(super) async fn publish_space_deletion(&self, space_id: String, key_hex: String) {
        let sent: BTreeSet<String> = self.read_json(SPACE_DELETIONS_SENT);
        if self.stopped() || sent.contains(&space_id) {
            return;
        }
        let tag = match self
            .engine
            .blind_space(&key_hex, &format!("space:{space_id}"))
            .await
        {
            Ok(tag) => tag,
            Err(error) => {
                log::warn!("[sync] space deletion of {space_id}: {error}");
                return;
            }
        };
        let mut tags = vec![vec!["h".to_string(), tag]];
        tags.extend(
            kinds::DAG
                .iter()
                .map(|k| vec!["k".to_string(), k.to_string()]),
        );
        let event = self.keys.sign(EventTemplate {
            kind: kinds::DELETION,
            created_at: now_s() as u64,
            tags,
            content: "space deleted".into(),
        });
        if publish_any(&self.relays, &event, PUBLISH_TIMEOUT)
            .await
            .is_ok()
        {
            let mut sent: BTreeSet<String> = self.read_json(SPACE_DELETIONS_SENT);
            sent.insert(space_id);
            self.write_json(SPACE_DELETIONS_SENT, &sent);
        }
    }
}
