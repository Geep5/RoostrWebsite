//! The daemon-less replica: a [`roostr_core::Backend`] that keeps the vault
//! on this device. The shared Odin engine queries and plans, an on-device
//! store holds every object's record, and Nostr relays are the only network.

pub mod account;
mod backend;
mod device;
pub mod identity;
pub mod keyring;
pub mod local;
pub mod records;
pub mod remote;
pub mod rt;
pub mod status;

pub use backend::{DEVICE_ID, Occurrence, PROFILE, RELAYS, ReplicaBackend, ReplicaParts, stored_relays};
pub use device::DeviceInfo;
pub use roostr_replica_store::{MaybeSend, MaybeSync};
