//! The signs on the buttons over a view and in its menus, drawn as lines so they look alike on
//! every device.

use nsh_core::SvgPaint;
use nsh_core::canvas::{LineCap, LineJoin};
use nsh_core::prelude::*;
use roostr_views::view::Layout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sign {
    Search,
    Filter,
    Sort,
    /// The least first.
    Ascending,
    Descending,
    Settings,
    Plus,
    Cross,
    Check,
    Down,
    Right,
    Left,
    More,
    Grip,
    Copy,
    Bin,
    Pencil,
    Existing,
    /// A column to the left of this one, and to the right.
    Before,
    After,
    Hidden,
    Sum,
    /// A new page.
    Compose,
    People,
    Lines,
    AtLeft,
    AtCenter,
    AtRight,
    Layout(Layout),
}

impl Sign {
    /// Its lines, and what in it is filled, in a square of 20.
    fn paths(self) -> (&'static str, &'static str) {
        const NONE: &str = "";
        match self {
            Self::Search => ("M13.5 9 a4.5 4.5 0 1 1 -9 0 a4.5 4.5 0 1 1 9 0 M12.4 12.4 L16 16", NONE),
            Self::Filter => ("M4 6 H16 M6.5 10 H13.5 M8.7 14 H11.3", NONE),
            Self::Sort => ("M6.5 15 V5 M3.8 7.7 L6.5 5 L9.2 7.7 M13.5 5 V15 M10.8 12.3 L13.5 15 L16.2 12.3", NONE),
            Self::Ascending => ("M10 15.5 V4.5 M6 8.5 L10 4.5 L14 8.5", NONE),
            Self::Descending => ("M10 4.5 V15.5 M6 11.5 L10 15.5 L14 11.5", NONE),
            Self::Settings => (
                "M4 7 H10 M14 7 H16 M14 7 a2 2 0 1 1 -4 0 a2 2 0 1 1 4 0 M4 13 H6 M10 13 H16 M10 13 a2 2 0 1 1 -4 0 a2 2 0 1 1 4 0",
                NONE,
            ),
            Self::Plus => ("M10 4.5 V15.5 M4.5 10 H15.5", NONE),
            Self::Cross => ("M6 6 L14 14 M14 6 L6 14", NONE),
            Self::Check => ("M5 10.5 L8.5 14 L15 6.5", NONE),
            Self::Down => ("M6.5 8.3 L10 11.8 L13.5 8.3", NONE),
            Self::Right => ("M8.3 6.5 L11.8 10 L8.3 13.5", NONE),
            Self::Left => ("M11.7 6.5 L8.2 10 L11.7 13.5", NONE),
            Self::More => (NONE, "M4 9 h2 v2 h-2 Z M9 9 h2 v2 h-2 Z M14 9 h2 v2 h-2 Z"),
            Self::Grip => (
                NONE,
                "M7 5 h2 v2 h-2 Z M11 5 h2 v2 h-2 Z M7 9 h2 v2 h-2 Z M11 9 h2 v2 h-2 Z M7 13 h2 v2 h-2 Z M11 13 h2 v2 h-2 Z",
            ),
            Self::Copy => ("M8 8 H16 V16 H8 Z M12 8 V4 H4 V12 H8", NONE),
            Self::Bin => ("M4 6 H16 M8 6 V4 H12 V6 M5.5 6 L6.3 16 H13.7 L14.5 6 M8.6 9 V13 M11.4 9 V13", NONE),
            Self::Pencil => ("M4.5 15.5 L5.2 12.3 L12.8 4.7 L15.3 7.2 L7.7 14.8 Z", NONE),
            Self::Existing => ("M15.5 9 V15.5 H4.5 V4.5 H11 M8.5 11.5 L15.5 4.5 M12 4.5 H15.5 V8", NONE),
            Self::Before => ("M15.5 4.5 V15.5 M12 10 H4.5 M7.5 7 L4.5 10 L7.5 13", NONE),
            Self::After => ("M4.5 4.5 V15.5 M8 10 H15.5 M12.5 7 L15.5 10 L12.5 13", NONE),
            Self::Hidden => ("M3.5 10 C6 5.5 14 5.5 16.5 10 C14 14.5 6 14.5 3.5 10 M12 10 a2 2 0 1 1 -4 0 a2 2 0 1 1 4 0 M4.5 15.5 L15.5 4.5", NONE),
            Self::Sum => ("M14.5 6.5 V4.5 H5.5 L10.5 10 L5.5 15.5 H14.5 V13.5", NONE),
            Self::Compose => ("M10.5 4.5 H4.5 V15.5 H15.5 V9.5 M9 11 L9.5 8.7 L15 3.2 L16.8 5 L11.3 10.5 Z", NONE),
            Self::People => ("M12.8 6.8 a2.8 2.8 0 1 1 -5.6 0 a2.8 2.8 0 1 1 5.6 0 M4.5 16.2 C4.5 10.6 15.5 10.6 15.5 16.2 Z", NONE),
            Self::Lines => ("M3.5 5.5 H16.5 M3.5 10 H16.5 M3.5 14.5 H16.5", NONE),
            Self::AtLeft => ("M4 5.5 H16 M4 10 H11 M4 14.5 H14", NONE),
            Self::AtCenter => ("M4 5.5 H16 M6.5 10 H13.5 M5 14.5 H15", NONE),
            Self::AtRight => ("M4 5.5 H16 M9 10 H16 M6 14.5 H16", NONE),
            Self::Layout(layout) => match layout {
                Layout::Table => ("M3.5 4.5 H16.5 V15.5 H3.5 Z M3.5 8.2 H16.5 M3.5 11.8 H16.5 M8.5 4.5 V15.5", NONE),
                Layout::List => ("M7.5 5.5 H16.5 M7.5 10 H16.5 M7.5 14.5 H16.5", "M3.5 4.5 h2 v2 h-2 Z M3.5 9 h2 v2 h-2 Z M3.5 13.5 h2 v2 h-2 Z"),
                Layout::Gallery => ("M3.5 4 H9 V9.2 H3.5 Z M11 4 H16.5 V9.2 H11 Z M3.5 11 H9 V16 H3.5 Z M11 11 H16.5 V16 H11 Z", NONE),
                Layout::Kanban => ("M3.5 4 H7 V16 H3.5 Z M8.3 4 H11.8 V11 H8.3 Z M13 4 H16.5 V13.5 H13 Z", NONE),
                Layout::Calendar => ("M3.5 5.5 H16.5 V16 H3.5 Z M3.5 8.8 H16.5 M7 3.5 V6.5 M13 3.5 V6.5", "M6 11 h2 v2 h-2 Z M11.5 11 h2 v2 h-2 Z"),
                Layout::Timeline => ("M3.5 5.5 H10 M6.5 10 H14 M10.5 14.5 H16.5", NONE),
                Layout::Graph => (
                    "M7.5 6 a2 2 0 1 1 -4 0 a2 2 0 1 1 4 0 M16.5 8 a2 2 0 1 1 -4 0 a2 2 0 1 1 4 0 M10.5 14.5 a2 2 0 1 1 -4 0 a2 2 0 1 1 4 0 M7.4 6.5 L12.6 7.6 M6.1 7.9 L7.9 12.6 M13.3 9.6 L9.8 13.1",
                    NONE,
                ),
            },
        }
    }
}

/// `sign`, `size` points wide and tall, in `color`.
pub(crate) fn sign(sign: Sign, size: f32, color: impl Fn() -> AdaptiveColor + 'static) -> impl IntoElement {
    let (lines, dots) = sign.paths();
    let painter = Painter::new()
        .scale(size / 20.0, size / 20.0)
        // A big one keeps thin lines.
        .line_width(1.4 * (20.0 / size).min(1.0))
        .line_cap(LineCap::Round)
        .line_join(LineJoin::Round)
        .stroke_style_from_view(SvgPaint::CurrentColor)
        .fill_style_from_view(SvgPaint::CurrentColor)
        .stroke_svg(lines)
        .fill_svg(dots);
    canvas(painter).size(px(size)).flex_shrink(0.0).text_color(color)
}
