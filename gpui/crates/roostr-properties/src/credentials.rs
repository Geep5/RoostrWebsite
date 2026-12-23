//! The login rules of `roostr_props::credentials`, with this app's icons for their badges.

pub use roostr_props::credentials::*;
pub(crate) use roostr_props::rows::*;

use roostr_core::{QueryRow, State};
use roostr_ui::Glyph;

pub(crate) fn glyph(badge: Badge) -> Glyph {
    match badge {
        Badge::Good => Glyph::BadgeCheck,
        Badge::Waiting => Glyph::BadgeClock,
        Badge::Bad => Glyph::BadgeX,
        Badge::Off => Glyph::BadgeDashed,
    }
}

/// The status badge: glyph and options palette color name ("" = neutral).
pub fn credential_status_badge(status: &str) -> (Glyph, &'static str) {
    let (badge, color) = roostr_props::credentials::credential_status_badge(status);
    (glyph(badge), color)
}

/// A credential's Status cell: (text, badge glyph, color name).
pub fn credential_cell_badge(row: &QueryRow, s: &State) -> (String, Glyph, &'static str) {
    let (text, badge, color) = roostr_props::credentials::credential_cell_badge(&row.id, &row.fields, s);
    (text, glyph(badge), color)
}
