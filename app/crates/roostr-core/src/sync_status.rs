//! The sync dot's words.

use crate::types::{SyncPhase, SyncStatus};

/// `n.toLocaleString("en-US")`: thousands separated by commas.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What sync is doing while it loads.
fn doing(s: &SyncStatus) -> &str {
    s.detail.as_deref().unwrap_or("Syncing…")
}

/// The sync dot's tooltip. Unsent changes come with what sync says right now.
pub fn sync_tip(s: &SyncStatus) -> String {
    let state = match s.phase {
        SyncPhase::Error => format!("Error: {}", s.detail.as_deref().unwrap_or("sync stopped")),
        SyncPhase::Backfill => doing(s).to_owned(),
        SyncPhase::Live if s.pending > 0 => String::new(),
        SyncPhase::Live => "Synced".into(),
        SyncPhase::Idle => "Not syncing".into(),
    };
    let pending = (s.pending > 0).then(|| format!("{} change(s) not yet published", count(s.pending)));
    let said = pending.into_iter().chain((!state.is_empty()).then_some(state));
    said.collect::<Vec<_>>().join(" · ")
}

/// The boot screen's line under "Opening your vault…": what sync says it is doing.
pub fn boot_progress(s: &SyncStatus) -> Option<String> {
    s.detail.clone().filter(|_| s.phase == SyncPhase::Backfill)
}

/// The first load of the account on this device, while it runs: what it is doing.
pub fn first_load(s: &SyncStatus) -> Option<String> {
    (!s.bootstrapped && s.phase != SyncPhase::Idle).then(|| doing(s).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(phase: SyncPhase, detail: Option<&str>, pending: u64, bootstrapped: bool) -> SyncStatus {
        SyncStatus { phase, detail: detail.map(Into::into), pending, bootstrapped }
    }

    #[test]
    fn the_tip_says_what_waits_and_what_sync_is_doing() {
        assert_eq!(count(1234567), "1,234,567");
        let tip = |phase, detail, pending| sync_tip(&status(phase, detail, pending, true));
        assert_eq!(tip(SyncPhase::Live, None, 0), "Synced");
        assert_eq!(tip(SyncPhase::Live, None, 1200), "1,200 change(s) not yet published");
        assert_eq!(tip(SyncPhase::Backfill, Some("unpacking 9 objects"), 0), "unpacking 9 objects");
        assert_eq!(tip(SyncPhase::Backfill, None, 3), "3 change(s) not yet published · Syncing…");
        assert_eq!(tip(SyncPhase::Error, Some("boom"), 0), "Error: boom");
        assert_eq!(tip(SyncPhase::Idle, None, 0), "Not syncing");
    }

    #[test]
    fn the_first_load_shows_until_all_is_here() {
        let loading = status(SyncPhase::Backfill, Some("unpacking 9 objects"), 0, false);
        assert_eq!(first_load(&loading).as_deref(), Some("unpacking 9 objects"));
        assert_eq!(boot_progress(&loading).as_deref(), Some("unpacking 9 objects"));
        let failed = status(SyncPhase::Error, Some("no relay"), 0, false);
        assert_eq!(first_load(&failed).as_deref(), Some("no relay"));
        assert_eq!(boot_progress(&failed), None);
        assert_eq!(first_load(&status(SyncPhase::Live, None, 0, true)), None);
        assert_eq!(first_load(&status(SyncPhase::Idle, None, 0, false)), None);
    }
}
