//! How sync stands, as the backend and the status dot hear it.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Backfill,
    Live,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncStatus {
    pub phase: Phase,
    pub detail: Option<String>,
    /// Edits no relay took yet.
    pub pending: u64,
    /// This device has loaded the vault once.
    pub bootstrapped: bool,
}
