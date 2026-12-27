//! What Roostr keeps on an iPhone and asks of it, without drawing, for the iPhone app (`app/`).
//! It stays where every Roostr before it kept it, so an update finds the same account and data.
//!
//! - [`open`]: this device's replica, in the file and with the settings the Swift app used.
//! - [`local`]: the account key and space keys in the Keychain, the relays in `UserDefaults`.
//! - [`reminders`]: recurring objects as local notifications.
//! - [`network`]: when to reconnect because the way to the network changed.
//! - [`scene`]: the window of the app this one was installed over.
//! - [`links`]: the page a link names.

pub mod links;

#[cfg(target_os = "ios")]
pub mod local;
#[cfg(target_os = "ios")]
pub mod network;
#[cfg(target_os = "ios")]
pub mod reminders;
#[cfg(target_os = "ios")]
mod replica;
#[cfg(target_os = "ios")]
pub mod scene;

#[cfg(target_os = "ios")]
pub use replica::open;
