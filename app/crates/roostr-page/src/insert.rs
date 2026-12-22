//! What the `/` menu puts in a page, and changes to a table's rows, columns and cells.

use std::collections::HashMap;
use std::ops::Range;

use nsh_base::rich_editor::model::{Attrs, Fragment, Node};
use nsh_base::rich_editor::state::{TextSelection, Transaction};
use roostr_core::types::{
    Block, BlockContent, CustomContent, Empty, LayoutContent, TableRowContent, TextContent, layout,
    style,
};
use roostr_doc::embed;
use serde_json::json;

use crate::keys::{Caret, TEXT, children, fresh, line, put, ticked, with};
use crate::schema;

/// The caret's line turned into a line of `kind`; what was typed at `typed` goes.
pub fn become_kind(tr: &mut Transaction, typed: Range<usize>, kind: u32) -> bool {
    if tr.delete(typed.start, typed.end).is_err() {
        return false;
    }
    let Some(caret) = Caret::of(tr) else { return false };
    let nodes = vec![styled(caret.block(), kind)];
    put(tr, caret.start(), caret.end(), nodes, TEXT + caret.offset)
}

/// `block` as a line of `kind`, with what is under it.
fn styled(block: &Node, kind: u32) -> Node {
    let body = block.child(0);
    let text = match kind {
        // Code is plain text.
        style::CODE => {
            let plain = body.text_content();
            if plain.is_empty() { Fragment::empty() } else { Fragment::from(vec![schema().text(&plain, vec![])]) }
        }
        _ => body.content().clone(),
    };
    let made = line(kind, text, ticked(body) && kind == style::CHECKBOX, body.attrs().get("color"));
    with(block, made, children(block))
}

/// What the menu at a block's side does to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Line(u32),
    Align(u32),
    /// The text's color, "" for its own.
    Ink(&'static str),
    Background(&'static str),
    Duplicate,
    Delete,
}

/// Changes the block starting at `pos`.
pub fn change(tr: &mut Transaction, pos: usize, what: Change) -> bool {
    let Some(block) = tr.doc().node_at(pos).filter(|n| n.ty().name() == "block") else {
        return false;
    };
    let (body, end) = (block.child(0), pos + block.node_size());
    match what {
        Change::Line(kind) => body.is_textblock() && put(tr, pos, end, vec![styled(&block, kind)], TEXT),
        Change::Align(to) => tr.set_node_attribute(pos, "align", json!((to != 0).then_some(to))).is_ok(),
        Change::Background(to) => tr.set_node_attribute(pos, "background", json!((!to.is_empty()).then_some(to))).is_ok(),
        Change::Ink(to) => body.is_textblock() && tr.set_node_attribute(pos + 1, "color", json!((!to.is_empty()).then_some(to))).is_ok(),
        // Read back, the copy is given its own ids.
        Change::Duplicate => tr.insert(end, block.into()).is_ok(),
        Change::Delete => {
            let only = tr.doc().resolve(pos).is_ok_and(|at| at.depth == 0 && at.parent().child_count() == 1);
            match only {
                true => put(tr, pos, end, vec![fresh(line(style::PARAGRAPH, Fragment::empty(), false, None))], TEXT),
                false => tr.delete(pos, end).is_ok(),
            }
        }
    }
}

/// A link pasted alone: over a selection it links it, on an empty line it becomes the page's
/// card or player, within a line it is written as a link.
pub fn paste_link(tr: &mut Transaction, url: &str) -> bool {
    let link = || schema().mark("link", Some(Attrs::from([("param".to_owned(), json!(url))]))).expect("a link");
    let (from, to) = (tr.selection().from(), tr.selection().to());
    if from < to {
        return tr.add_mark(from, to, link()).is_ok();
    }
    let Some(caret) = Caret::of(tr) else { return false };
    if caret.body().ty().name() == "code" {
        return false;
    }
    if caret.body().content().size() == 0 {
        return place(tr, from..from, &web(url));
    }
    let end = from + url.encode_utf16().count();
    if tr.insert(from, schema().text(url, vec![link()]).into()).is_err() {
        return false;
    }
    let selection = TextSelection::create(tr.doc(), end, None);
    tr.set_selection(selection);
    true
}

/// Puts `held` (a block and everything under it) where the caret is: in place of an empty line,
/// else under it. The caret goes to the line below, a new one where there is none.
pub fn place(tr: &mut Transaction, typed: Range<usize>, held: &[Block]) -> bool {
    if tr.delete(typed.start, typed.end).is_err() {
        return false;
    }
    let Some(caret) = Caret::of(tr) else { return false };
    let body = Attrs::from([("blocks".to_owned(), json!(held))]);
    let body = schema().node("sealed", Some(body), Fragment::empty(), Vec::new()).expect("a sealed node");
    let blank = || fresh(line(style::PARAGRAPH, Fragment::empty(), false, None));
    let sealed = fresh(body);
    let empty = caret.body().content().size() == 0 && caret.block().child_count() == 1;
    let (from, to) = (if empty { caret.start() } else { caret.end() }, caret.end());
    let at = sealed.node_size() + TEXT;
    let up = caret.at.node(caret.depth - 1);
    let next = up.maybe_child(caret.at.index(caret.depth - 1) + 1);
    let mut nodes = vec![sealed];
    if !next.is_some_and(|b| b.child(0).is_textblock()) {
        nodes.push(blank());
    }
    put(tr, from, to, nodes, at)
}

fn custom(kind: &str, meta: &[(&str, &str)]) -> Vec<Block> {
    let meta = meta.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let custom = CustomContent { content_type: kind.into(), meta: Some(meta), data: None };
    vec![Block { content: BlockContent { custom: Some(custom), ..Default::default() }, ..Default::default() }]
}

/// A line across the page: `line` or `dots`.
pub fn divider(look: &str) -> Vec<Block> {
    custom("divider", &[("style", look)])
}

pub fn object_link(id: &str) -> Vec<Block> {
    custom("link", &[("target", id)])
}

/// A player for a link that has one, else a card for the page.
pub fn web(url: &str) -> Vec<Block> {
    match embed::processor_for_url(url) {
        Some(p) => custom("embed", &[("processor", p.key()), ("url", url), ("src", &embed::embed_url(p, url))]),
        None => custom("bookmark", &[("url", url)]),
    }
}

pub fn property(key: &str) -> Vec<Block> {
    custom("relation", &[("key", key)])
}

pub fn file(id: &str, name: &str, mime: &str) -> Vec<Block> {
    custom("file", &[("fileId", id), ("name", name), ("mime", mime)])
}

/// An empty table; its ids are stand-ins until it is saved.
pub fn table(columns: usize, rows: usize) -> Vec<Block> {
    let list = |id: &str, kind: u32| Block {
        id: id.into(),
        content: BlockContent { layout: Some(LayoutContent { style: kind }), ..Default::default() },
        ..Default::default()
    };
    let mut root = Block { id: "table".into(), ..Default::default() };
    root.content.table = Some(Empty {});
    root.children_ids = vec!["columns".into(), "rows".into()];
    let mut held = vec![root, list("columns", layout::TABLE_COLUMNS), list("rows", layout::TABLE_ROWS)];
    for c in 0..columns {
        add_column(&mut held, format!("c{c}"));
    }
    for r in 0..rows {
        add_row(&mut held, format!("r{r}"));
    }
    held
}

/// Puts the blocks in reading order, as a loaded page has them.
fn in_order(held: &mut Vec<Block>) {
    let Some(root) = held.first().map(|b| b.id.clone()) else { return };
    let mut rest: HashMap<String, Block> = held.drain(..).map(|b| (b.id.clone(), b)).collect();
    let mut next = vec![root];
    while let Some(id) = next.pop() {
        if let Some(block) = rest.remove(&id) {
            next.extend(block.children_ids.iter().rev().cloned());
            held.push(block);
        }
    }
}

fn list_of(held: &[Block], kind: u32) -> Option<usize> {
    held.iter().position(|b| b.content.layout.as_ref().is_some_and(|l| l.style == kind))
}

fn ids(held: &[Block], kind: u32) -> Vec<String> {
    list_of(held, kind).map(|at| held[at].children_ids.clone()).unwrap_or_default()
}

pub fn columns(held: &[Block]) -> Vec<String> {
    ids(held, layout::TABLE_COLUMNS)
}

pub fn rows(held: &[Block]) -> Vec<String> {
    ids(held, layout::TABLE_ROWS)
}

fn cell(row: &str, column: &str) -> Block {
    let content = BlockContent { text: Some(TextContent::default()), ..Default::default() };
    Block { id: format!("{row}-{column}"), content, ..Default::default() }
}

/// Adds a row at the end, `id` naming it.
pub fn add_row(held: &mut Vec<Block>, id: String) {
    let Some(list) = list_of(held, layout::TABLE_ROWS) else { return };
    held[list].children_ids.push(id.clone());
    let cells: Vec<Block> = columns(held).iter().map(|c| cell(&id, c)).collect();
    let mut row = Block { id, ..Default::default() };
    row.content.table_row = Some(TableRowContent::default());
    row.children_ids = cells.iter().map(|c| c.id.clone()).collect();
    held.push(row);
    held.extend(cells);
    in_order(held);
}

/// Adds a column at the end, `id` naming it.
pub fn add_column(held: &mut Vec<Block>, id: String) {
    let Some(list) = list_of(held, layout::TABLE_COLUMNS) else { return };
    held[list].children_ids.push(id.clone());
    for row in rows(held) {
        let made = cell(&row, &id);
        if let Some(row) = held.iter_mut().find(|b| b.id == row) {
            row.children_ids.push(made.id.clone());
            held.push(made);
        }
    }
    let mut column = Block { id, ..Default::default() };
    column.content.table_column = Some(Empty {});
    held.push(column);
    in_order(held);
}

pub fn remove_row(held: &mut Vec<Block>, id: &str) {
    if rows(held).len() < 2 {
        return;
    }
    let cells = held.iter().find(|b| b.id == id).map(|b| b.children_ids.clone()).unwrap_or_default();
    drop_blocks(held, |b| b == id || cells.iter().any(|c| c == b));
}

pub fn remove_column(held: &mut Vec<Block>, id: &str) {
    if columns(held).len() < 2 {
        return;
    }
    let cells: Vec<String> = rows(held).iter().map(|r| format!("{r}-{id}")).collect();
    drop_blocks(held, |b| b == id || cells.iter().any(|c| c == b));
}

fn drop_blocks(held: &mut Vec<Block>, gone: impl Fn(&str) -> bool) {
    held.retain(|b| !gone(&b.id));
    for block in held {
        block.children_ids.retain(|c| !gone(c));
    }
}

/// Makes a row a header, or a plain one again.
pub fn flip_header(held: &mut [Block], id: &str) {
    if let Some(row) = held.iter_mut().find(|b| b.id == id).and_then(|b| b.content.table_row.as_mut()) {
        row.is_header = (row.is_header != Some(true)).then_some(true);
    }
}

pub fn cell_text<'a>(held: &'a [Block], row: &str, column: &str) -> &'a str {
    let is = |b: &&Block| b.id.strip_prefix(row).and_then(|r| r.strip_prefix('-')) == Some(column);
    held.iter().find(is).and_then(|b| b.content.text.as_ref()).map_or("", |t| &t.text)
}

/// Writes a cell; one a table never had is made. Bold and the like stay on what comes before
/// the first change.
pub fn set_cell(held: &mut Vec<Block>, row: &str, column: &str, text: &str) {
    let made = cell(row, column);
    if !held.iter().any(|b| b.id == made.id) {
        let Some(row) = held.iter_mut().find(|b| b.id == row) else { return };
        row.children_ids.push(made.id.clone());
        held.push(made.clone());
        in_order(held);
    }
    let cell = held.iter_mut().find(|b| b.id == made.id).expect("just made");
    let content = cell.content.text.get_or_insert_default();
    let same: usize = content
        .text
        .chars()
        .zip(text.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf16())
        .sum();
    if let Some(marks) = &mut content.marks {
        marks.retain(|m| m.to as usize <= same);
    }
    content.text = text.to_owned();
}

/// Whether `node` is a table's.
pub fn is_table(node: &Node) -> bool {
    let first = node.attrs().get("blocks").and_then(|v| v.get(0));
    first.is_some_and(|b| b["content"].get("table").is_some())
}
