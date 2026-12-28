//! A table's edges and grips: rows and columns added, taken away and made headers.

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::view::RichEditorTableMenu;
use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_page::table::{Grid, around, grid, is_header, size};

use crate::motion::button;
use crate::chat::panel;
use crate::editor::Paper;
use crate::handle::revisions;
use crate::live::computed;
use crate::props::{menu_row, plain};
use crate::shell::margin;

/// What can be done to a row and a column of the table starting at `at`.
pub(crate) fn changes(doc: &Node, at: usize, row: Option<usize>, column: Option<usize>) -> Vec<(&'static str, Grid)> {
    let Some((rows, columns)) = size(doc, at) else { return Vec::new() };
    let mut all = Vec::new();
    if let Some(row) = row {
        all.push((if is_header(doc, at, row) { "Plain row" } else { "Header row" }, Grid::Header(row)));
        all.push(("Add row above", Grid::Row(row)));
        all.push(("Add row below", Grid::Row(row + 1)));
        if rows > 1 {
            all.push(("Delete row", Grid::DeleteRow(row)));
        }
    }
    if let Some(column) = column {
        all.push(("Add column left", Grid::Column(column)));
        all.push(("Add column right", Grid::Column(column + 1)));
        if columns > 1 {
            all.push(("Delete column", Grid::DeleteColumn(column)));
        }
    }
    all
}

/// The menu of a pressed grip.
pub(crate) fn menu(paper: Paper, grip: Signal<Option<RichEditorTableMenu>>) -> impl IntoElement {
    dynamic(move || {
        let now = grip.get()?;
        let at = now.table as usize;
        let of = |n: Option<u32>| n.map(|n| n as usize);
        let rows = changes(paper.session.state().doc(), at, of(now.row), of(now.column));
        let close = move || grip.set(None);
        let paper = paper.clone();
        let rows = rows.into_iter().map(move |(name, what)| {
            let paper = paper.clone();
            menu_row(move || {
                close();
                paper.change(|tr| grid(tr, at, what));
                paper.session.focus();
            })
            .child(plain(name))
            .into_element()
        });
        Some(
            overlay()
                .anchor_bounds(move || now.bounds)
                .placement(Placement::Bottom)
                .align(Align::Start)
                .offset(px(4.0))
                .on_press_outside(move |_: &Point<Points>| close())
                .on_cancel(close)
                .child(panel().w(px(180.0)).children(rows)),
        )
    })
}

/// The `+` at the right and at the bottom of the table that is written in.
pub(crate) fn edges(paper: Paper) -> impl IntoElement {
    let revision = revisions(&paper.session, || {});
    let of = paper.session.clone();
    let table = computed(move || {
        revision.get();
        let state = of.state();
        let (at, ..) = around(state.doc(), state.selection().head())?;
        let (rows, columns) = size(state.doc(), at)?;
        let seen = of.table_viewport(at).or_else(|| of.node_rect(at))?;
        Some((at, rows, columns, seen))
    });
    let bounds = move || table.with(|t| t.map(|t| t.3)).unwrap_or_default();
    let plus = move |name: &'static str, last: fn((usize, usize)) -> Grid| {
        let paper = paper.clone();
        button()
            .absolute()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .bg(|| theme().muted)
            .hover(|s| s.bg(|| theme().accent))
            .accessibility_label(name)
            .on_press(move || {
                if let Some((at, rows, columns, _)) = table.get_untracked() {
                    paper.change(|tr| grid(tr, at, last((rows, columns))));
                    paper.session.focus();
                }
            })
            .child(text("+").text_size(px(12.0)).text_color(|| theme().muted_foreground))
    };
    when(move || table.with(Option::is_some), move || {
        view()
            .absolute()
            .inset(px(0.0))
            .pointer_events(PointerEvents::BoxNone)
            .child(
                plus("Add row", |(rows, _)| Grid::Row(rows))
                    .left(move || px(bounds().origin.x.0))
                    .top(move || px(bounds().bottom().0 + 3.0))
                    .w(move || px(bounds().size.width.0))
                    .h(px(16.0)),
            )
            .child(
                plus("Add column", |(_, columns)| Grid::Column(columns))
                    .left(move || px(bounds().right().0 + 3.0))
                    .top(move || px(bounds().origin.y.0))
                    // All of it in the page's margin.
                    .w(|| px(16.0_f32.min(margin().0 - 3.0)))
                    .h(move || px(bounds().size.height.0)),
            )
    })
}
