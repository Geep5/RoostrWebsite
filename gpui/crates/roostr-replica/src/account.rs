//! What the account's devices tell each other beside its records
//! ([`crate::records`]): space keys (the keyring backup, gift-wrapped invites
//! and join requests, [`keys`]), the owner's duties for shared spaces, and
//! the events relays only pass on (agents' live progress and direct-line
//! signals, [`ephemeral`]).

mod ephemeral;
pub mod invite;
mod keys;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::future::AbortHandle;
use parking_lot::Mutex;
use roostr_nostr::spacekeys::SpaceKeyring;
use roostr_nostr::{Keys, Relay, nip44};

use crate::local::LocalKv;
use crate::records::blind;
use crate::{MaybeSend, MaybeSync};

/// Deadline of one query (EOSE).
const QUERY_TIMEOUT: Duration = Duration::from_secs(15);
/// Deadline of one publish (OK) per relay.
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(10);

/// A keyring that can be shared across tasks.
pub trait Keyring: SpaceKeyring + MaybeSend + MaybeSync {}
impl<T: SpaceKeyring + MaybeSend + MaybeSync + ?Sized> Keyring for T {}

/// A shared space as the backend derives it from the keyring and the
/// space object's members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedSpaceInfo {
    pub space_id: String,
    pub key_hex: String,
    pub key_id: i64,
    /// Hex pubkeys allowed to author events.
    pub writers: Vec<String>,
    /// The administrator; `None` = this identity's own space.
    pub owner: Option<String>,
}

#[derive(Debug, Clone)]
struct SharedSpace {
    info: SharedSpaceInfo,
    key: [u8; 32],
    /// `blind(key, "space:"+id)`: the space stream's `#h` value.
    tag: String,
}

impl SharedSpace {
    fn new(info: SharedSpaceInfo) -> Option<Self> {
        let key = hex::decode(&info.key_hex).ok()?.try_into().ok()?;
        let tag = blind(info.key_hex.as_bytes(), &format!("space:{}", info.space_id));
        Some(Self { info, key, tag })
    }

    /// Who administers the space, `me` being this identity.
    fn owner<'a>(&'a self, me: &'a str) -> &'a str {
        self.info.owner.as_deref().unwrap_or(me)
    }

    fn writes(&self, pubkey: &str, me: &str) -> bool {
        self.owner(me) == pubkey || self.info.writers.iter().any(|w| w == pubkey)
    }
}

/// What the backend hears. Calls are synchronous and must not block: queue
/// async work (`crate::rt::spawn`).
pub trait AccountHost: MaybeSend + MaybeSync + 'static {
    /// A space key arrived and was imported.
    fn on_space_key(&self);
    /// The space is vanished or left here: its invite keys are ignored.
    fn space_gone(&self, space_id: &str) -> bool;
    /// An agent's live progress on a reply arrived (kind 25078, from a writer).
    fn on_live(&self, event: roostr_core::live::LiveEvent);
    /// A direct-line signal arrived (kind 25079): its payload and the shared
    /// space it counts in (`None` = this account's own).
    fn on_signal(&self, signal: serde_json::Value, space: Option<String>);
}

#[derive(Default)]
struct State {
    shared: BTreeMap<String, SharedSpace>,
    started: bool,
    stopped: bool,
    /// The ephemeral subscriptions, one per relay.
    listening: Vec<AbortHandle>,
    /// Event ids heard: every relay delivers the same event.
    heard: HashSet<String>,
}

struct Inner {
    keys: Keys,
    pk: String,
    /// NIP-44 key of this identity with itself.
    conversation: [u8; 32],
    relays: Vec<Relay>,
    keyring: Arc<dyn Keyring>,
    local: Arc<dyn LocalKv>,
    host: Arc<dyn AccountHost>,
    state: Mutex<State>,
}

/// One identity's account sync; cheap to clone.
#[derive(Clone)]
pub struct AccountSync {
    inner: Arc<Inner>,
}

impl AccountSync {
    #[allow(clippy::arc_with_non_send_sync)]
    pub fn new(
        keys: Keys,
        relays: Vec<String>,
        keyring: Arc<dyn Keyring>,
        local: Arc<dyn LocalKv>,
        host: Arc<dyn AccountHost>,
    ) -> Self {
        let pk = keys.pubkey().to_string();
        let conversation = nip44::conversation_key(&keys, &pk).expect("own pubkey is on the curve");
        Self {
            inner: Arc::new(Inner {
                keys,
                pk,
                conversation,
                relays: relays.into_iter().map(Relay::new).collect(),
                keyring,
                local,
                host,
                state: Mutex::default(),
            }),
        }
    }

    /// Fetches space keys now and periodically, and listens for live
    /// progress and signals.
    pub fn start(&self) {
        self.inner.state.lock().started = true;
        self.inner.clone().spawn_keys();
        self.inner.listen();
    }

    pub fn stop(&self) {
        let listening = {
            let mut st = self.inner.state.lock();
            st.stopped = true;
            std::mem::take(&mut st.listening)
        };
        for task in listening {
            task.abort();
        }
        for relay in &self.inner.relays {
            relay.disconnect();
        }
    }

    /// Sockets may be dead (sleep, network change): drop them and listen again.
    pub fn resume(&self) {
        for relay in &self.inner.relays {
            relay.disconnect();
        }
        self.inner.listen();
    }

    /// Replaces the shared-space view.
    pub fn set_shared_spaces(&self, infos: Vec<SharedSpaceInfo>) {
        let next: BTreeMap<String, SharedSpace> = infos
            .into_iter()
            .filter_map(SharedSpace::new)
            .map(|space| (space.info.space_id.clone(), space))
            .collect();
        let changed = {
            let mut st = self.inner.state.lock();
            let changed = !st.shared.values().map(|s| &s.tag).eq(next.values().map(|s| &s.tag));
            st.shared = next;
            changed
        };
        if changed {
            self.inner.listen();
        }
    }

    /// Send a direct-line signal payload in `space` (`None` = this account's
    /// own scope; a hello goes out in every scope).
    pub async fn publish_signal(
        &self,
        payload: serde_json::Value,
        space: Option<String>,
    ) -> anyhow::Result<()> {
        self.inner.publish_signal(payload, space).await
    }

    /// Owner duty: publish the relay write-allowlist.
    pub async fn publish_allowlist(&self, writers: Vec<String>) {
        self.inner.publish_allowlist(writers).await;
    }

    /// The h-deletion of a vanished space, sent until a relay accepts it.
    pub async fn publish_space_deletion(&self, space_id: String, key_hex: String) {
        self.inner.publish_space_deletion(space_id, key_hex).await;
    }

    /// Owner duty: gift-wrap the current key to every member that has not
    /// received this keyId yet.
    pub async fn send_invite_wraps(
        &self,
        space_id: String,
        key_hex: String,
        key_id: i64,
        name: String,
        member_hexes: Vec<String>,
    ) {
        self.inner
            .send_invite_wraps(space_id, key_hex, key_id, name, member_hexes)
            .await;
    }
}

impl Inner {
    fn stopped(&self) -> bool {
        self.state.lock().stopped
    }
}
