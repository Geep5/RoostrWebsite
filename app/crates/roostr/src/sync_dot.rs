//! How sync stands, as one small dot: green when all is synced, orange while it works (a ring
//! shows how far, once that is known), red when it failed, gray when it is off.

use std::f32::consts::{FRAC_PI_2, TAU};

use nsh_base::{button, theme};
use nsh_core::canvas::LineCap;
use nsh_core::prelude::*;
use roostr_core::sync_status::{sync_progress, sync_tip};
use roostr_core::types::{SyncPhase, SyncStatus};

use crate::live::{act, computed, read};

const GREEN: u32 = 0x34c759;
const ORANGE: u32 = 0xff9500;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    Synced,
    /// Working; the part done, when known.
    Busy(Option<f32>),
    Failed,
    Off,
}

fn look(status: &SyncStatus) -> Look {
    let far = sync_progress(status).map(|p| p.pct.map(|pct| pct as f32 / 100.0));
    match (status.phase, far) {
        (SyncPhase::Error, _) => Look::Failed,
        (_, Some(far)) => Look::Busy(far),
        _ if status.pending.unwrap_or(0) > 0 => Look::Busy(None),
        (SyncPhase::Live, _) => Look::Synced,
        _ => Look::Off,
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
            busy: matches!(shown.get(), Look::Busy(_)),
            ..Default::default()
        })
        .on_press(sync_now)
        .child(dynamic(move || {
            let look = shown.get();
            let dot = view().size(px(9.0)).rounded(px(5.0)).bg(move || match look {
                Look::Synced => AdaptiveColor::from(rgb(GREEN)),
                Look::Busy(_) => AdaptiveColor::from(rgb(ORANGE)),
                Look::Failed => theme().destructive,
                Look::Off => theme().muted_foreground,
            });
            Some(match look {
                Look::Busy(Some(far)) => {
                    view().size(px(18.0)).items_center().justify_center().child(ring(far)).child(dot).into_element()
                }
                Look::Busy(None) => dot.animate_pulse().into_element(),
                _ => dot.into_element(),
            })
        }))
}

/// How far, around the dot.
fn ring(far: f32) -> impl IntoElement {
    canvas(move || {
        Painter::new()
            .line_width(2.0)
            .line_cap(LineCap::Round)
            .stroke_color(rgb(ORANGE))
            .begin_path()
            .arc(9.0, 9.0, 8.0, -FRAC_PI_2, -FRAC_PI_2 + far * TAU)
            .stroke()
    })
    .absolute()
    .inset(px(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_as_sync_stands() {
        let of = |phase, pending, received, expected| {
            look(&SyncStatus { phase, pending, received, expected, ..SyncStatus::default() })
        };
        assert_eq!(of(SyncPhase::Live, None, None, None), Look::Synced);
        assert_eq!(of(SyncPhase::Live, Some(2), None, None), Look::Busy(None));
        assert_eq!(of(SyncPhase::Backfill, None, Some(5), None), Look::Busy(None));
        assert_eq!(of(SyncPhase::Backfill, None, Some(50), Some(200)), Look::Busy(Some(0.25)));
        // What failed is said even with changes waiting.
        assert_eq!(of(SyncPhase::Error, Some(2), None, None), Look::Failed);
        assert_eq!(of(SyncPhase::Idle, None, None, None), Look::Off);
    }
}
