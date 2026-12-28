//! How sync stands, as one small dot: green when all is synced, orange while it works, red when
//! it failed, gray when it is off.

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::sync_status::sync_tip;
use roostr_core::types::{SyncPhase, SyncStatus};

use crate::motion::button;
use crate::live::{act, computed, read};

const GREEN: u32 = 0x34c759;
const ORANGE: u32 = 0xff9500;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    Synced,
    Busy,
    Failed,
    Off,
}

fn look(status: &SyncStatus) -> Look {
    match status.phase {
        SyncPhase::Error => Look::Failed,
        SyncPhase::Backfill => Look::Busy,
        _ if status.pending > 0 => Look::Busy,
        SyncPhase::Live => Look::Synced,
        SyncPhase::Idle => Look::Off,
    }
}

/// Connects again and catches up where the device syncs by itself; anywhere, reads the store anew.
pub(crate) fn sync_now() {
    act(|s| {
        if let Some(sync) = s.sync_now.clone() {
            (sync.0)(s);
        }
        s.store.refresh_all();
    });
}

/// The dot. A press syncs now; its label says how sync stands.
pub(crate) fn sync_dot() -> impl IntoElement {
    let shown = computed(|| read(|s| look(&s.store.status)));
    let tip = computed(|| read(|s| sync_tip(&s.store.status)));
    button()
        .size(px(28.0))
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .hover(|s| s.bg(|| theme().accent))
        .accessibility_label(move || Some(SharedString::from(format!("Sync now. {}", tip.get()))))
        .accessibility_state(move || AccessibilityState {
            busy: shown.get() == Look::Busy,
            ..Default::default()
        })
        .on_press(sync_now)
        .child(dynamic(move || {
            let look = shown.get();
            let dot = view().size(px(9.0)).rounded(px(5.0)).bg(move || match look {
                Look::Synced => AdaptiveColor::from(rgb(GREEN)),
                Look::Busy => AdaptiveColor::from(rgb(ORANGE)),
                Look::Failed => theme().destructive,
                Look::Off => theme().muted_foreground,
            });
            Some(match look {
                Look::Busy => dot.animate_pulse().into_element(),
                _ => dot.into_element(),
            })
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_as_sync_stands() {
        let of = |phase, pending| look(&SyncStatus { phase, pending, ..SyncStatus::default() });
        assert_eq!(of(SyncPhase::Live, 0), Look::Synced);
        assert_eq!(of(SyncPhase::Live, 2), Look::Busy);
        assert_eq!(of(SyncPhase::Backfill, 0), Look::Busy);
        // What failed is said even with changes waiting.
        assert_eq!(of(SyncPhase::Error, 2), Look::Failed);
        assert_eq!(of(SyncPhase::Idle, 0), Look::Off);
    }
}
