//! Event kinds the Roostr hosts publish and read.

/// NIP-01 profile metadata.
pub const METADATA: u32 = 0;
/// NIP-09 deletion; on a space stream, the owner's h-deletion of the space.
pub const DELETION: u32 = 5;
/// NIP-59 seal.
pub const SEAL: u32 = 13;
/// NIP-59 gift wrap.
pub const GIFT_WRAP: u32 = 1059;
/// BUD-11 Blossom authorization.
pub const BLOSSOM_AUTH: u32 = 24242;
/// Gift-wrapped rumor carrying a space key to a member.
pub const SPACE_INVITE_RUMOR: u32 = 24891;
/// Gift-wrapped rumor asking a space owner to join.
pub const JOIN_REQUEST_RUMOR: u32 = 24892;
/// An agent's live progress on a reply (ephemeral: relays forward it, never store it),
/// sealed and `h`-tagged like the object's record patches.
pub const LIVE: u32 = 25078;
/// A direct-line signal (ephemeral): one step introducing a device to the computer
/// running an agent, for its live progress over WebRTC. Sealed with the account's
/// own key (no tags) or a shared space's (`h` = the space tag).
pub const SIGNAL: u32 = 25079;
/// The relay write-allowlist an owner publishes (`d` = [`ALLOWLIST_D`]).
pub const ALLOWLIST: u32 = 30100;
/// An identity's space-key backup: addressable, NIP-44 encrypted to itself
/// (`d` = [`KEYRING_D`]); the daemon publishes it so every device of the account holds its spaces' keys.
pub const KEYRING: u32 = 30078;

/// The allowlist event's `d` tag.
pub const ALLOWLIST_D: &str = "roostr-allowlist";
/// The keyring backup's `d` tag.
pub const KEYRING_D: &str = "roostr-keyring";
