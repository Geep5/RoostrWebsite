//! A table's rows and columns, and moving between its cells.

use nsh_base::rich_editor::commands::BoxCommand;
use nsh_base::rich_editor::model::{Attrs, Fragment, Node};
use nsh_base::rich_editor::state::{TextSelection, Transaction};
use nsh_base::rich_editor::tables::{cell_around, commands};
use serde_json::json;

use crate::keys::{TEXT, blank, line, rule};
use crate::write::make;

/// What a table's menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grid {
    /// A new row above the row of this place; the number of rows adds one at the end.
    Row(usize),
    Column(usize),
    Header(usize),
    DeleteRow(usize),
    DeleteColumn(usize),
}

/// The table starting at `at`.
fn table_at(tr: &Transaction, at: usize) -> Option<Node> {
    tr.doc().node_at(at).filter(|n| n.ty().name() == "table")
}

/// How many rows and columns the table starting at `at` has.
pub fn size(doc: &Node, at: usize) -> Option<(usize, usize)> {
    let table = doc.node_at(at).filter(|n| n.ty().name() == "table")?;
    Some((table.child_count(), table.child(0).child_count()))
}

/// Whether the row at `row` of the table starting at `at` is a header.
pub fn is_header(doc: &Node, at: usize, row: usize) -> bool {
    let table = doc.node_at(at);
    table.and_then(|t| Some(header(t.maybe_child(row)?))).unwrap_or(false)
}

fn header(row: &Node) -> bool {
    row.attrs().get("header").and_then(|v| v.as_bool()) == Some(true)
}

fn cell(name: &str) -> Node {
    make(name, Attrs::new(), vec![line(0, Fragment::empty(), false, None)])
}

/// Where the children of the node starting at `at` start, with where the last one ends.
fn edges(node: &Node, at: usize) -> Vec<usize> {
    let mut edges = vec![at + 1];
    for child in node.content().iter() {
        edges.push(edges[edges.len() - 1] + child.node_size());
    }
    edges
}

/// Changes the table starting at `at`. Its last row and its last column stay.
pub fn grid(tr: &mut Transaction, at: usize, what: Grid) -> bool {
    let Some(table) = table_at(tr, at) else { return false };
    let (rows, width) = (edges(&table, at), table.child(0).child_count());
    match what {
        Grid::Row(row) => {
            let cells = (0..width).map(|_| cell("cell")).collect();
            let done = row < rows.len() && tr.insert(rows[row], make("tr", Attrs::new(), cells).into()).is_ok();
            done && caret_in(tr, at, row, 0)
        }
        Grid::Column(column) => {
            for (row, start) in table.content().iter().zip(&rows).rev() {
                let edges = edges(row, *start);
                let made = cell(if header(row) { "head" } else { "cell" });
                if tr.insert(edges[column.min(edges.len() - 1)], made.into()).is_err() {
                    return false;
                }
            }
            caret_in(tr, at, 0, column)
        }
        Grid::Header(row) => {
            let Some(node) = table.maybe_child(row) else { return false };
            let on = !header(node);
            let kind = crate::schema().node_type(if on { "head" } else { "cell" });
            for (cell, start) in node.content().iter().zip(edges(node, rows[row])) {
                if tr.set_node_markup(start, kind.clone(), Some(cell.attrs().clone()), None).is_err() {
                    return false;
                }
            }
            tr.set_node_attribute(rows[row], "header", json!(on.then_some(true))).is_ok()
        }
        Grid::DeleteRow(row) => table.child_count() > 1 && row < table.child_count() && tr.delete(rows[row], rows[row + 1]).is_ok(),
        Grid::DeleteColumn(column) => {
            if width < 2 {
                return false;
            }
            for (row, start) in table.content().iter().zip(&rows).rev() {
                let edges = edges(row, *start);
                if column + 1 < edges.len() && tr.delete(edges[column], edges[column + 1]).is_err() {
                    return false;
                }
            }
            true
        }
    }
}

fn caret_in(tr: &mut Transaction, at: usize, row: usize, column: usize) -> bool {
    let Some(table) = table_at(tr, at) else { return false };
    let start = edges(&table, at)[row];
    let cell = edges(table.child(row), start)[column];
    let caret = TextSelection::create(tr.doc(), cell + TEXT, None);
    tr.set_selection(caret);
    true
}

/// Tab and Shift-Tab: the next cell, and the one before. The last cell's Tab adds a row.
pub(crate) fn next(back: bool) -> BoxCommand {
    if back { commands::go_to_next_cell(-1) } else { commands::go_to_next_cell_or_add_row() }
}

/// Return in a cell: the cell under it, and from the last row the line under the table.
pub(crate) fn down() -> BoxCommand {
    rule(|tr| {
        let Some(cell) = cell_around(tr.selection().resolved_head()) else { return false };
        let (row_depth, table_depth) = (cell.depth, cell.depth - 1);
        let (column, row) = (cell.index(row_depth), cell.index(table_depth));
        let (table, at) = (cell.node(table_depth).clone(), cell.before(table_depth));
        if row + 1 < table.child_count() {
            return caret_in(tr, at, row + 1, column);
        }
        // Out of the table and of its block.
        let after = at + table.node_size() + 1;
        let next = tr.doc().node_at(after);
        if !next.is_some_and(|b| b.ty().name() == "block" && b.child(0).is_textblock())
            && tr.insert(after, blank().into()).is_err()
        {
            return false;
        }
        let caret = TextSelection::create(tr.doc(), after + TEXT, None);
        tr.set_selection(caret);
        true
    })
}

/// The table around `pos`: where it starts, and the row and the column `pos` is in.
pub fn around(doc: &Node, pos: usize) -> Option<(usize, usize, usize)> {
    let cell = cell_around(&doc.resolve(pos).ok()?)?;
    Some((cell.before(cell.depth - 1), cell.index(cell.depth - 1), cell.index(cell.depth)))
}
