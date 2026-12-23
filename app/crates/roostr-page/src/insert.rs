//! What the `/` menu puts in a page, and what a block's menu changes.

use std::ops::Range;

use nsh_base::rich_editor::model::{Attrs, Fragment, Node, Slice};
use nsh_base::rich_editor::state::{Selection, TextSelection, Transaction};
use roostr_core::types::{
    Block, BlockContent, CustomContent, Empty, LayoutContent, TableRowContent, TextContent, layout,
    style,
};
use roostr_doc::embed;
use serde_json::{Value, json};

use crate::columns::{Side, beside};
use crate::keys::{Caret, TEXT, blank, children, line, put, ticked, with};
use crate::picks::Picked;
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

/// What a block's menu does to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Line(u32),
    Align(u32),
    /// The text's color, "" for its own.
    Ink(&'static str),
    Background(&'static str),
    /// Takes away the colors, the side it stands at, and bold and the like.
    Clear,
    /// Strikes the whole text through; what is struck already is no longer.
    Strike,
    /// How a link to an object looks: `text` or `card`.
    Look(&'static str),
    Duplicate,
    Delete,
}

/// Changes the blocks starting at `at`, as one step.
pub fn change(tr: &mut Transaction, at: &[usize], what: Change) -> bool {
    if what == Change::Delete {
        return remove(tr, at);
    }
    let block = |tr: &Transaction, at: usize| tr.doc().node_at(at).filter(|n| n.ty().name() == "block");
    // All of them struck: the strike goes. Some of them: the rest is struck too.
    let struck = all_struck(at.iter().filter_map(|at| block(tr, *at)));
    let whole = at.len() > 1 || Picked::of(&tr.selection()).is_some();
    let mut any = false;
    // From the last, so the places above stay true.
    for pos in at.iter().rev() {
        let Some(block) = block(tr, *pos) else { continue };
        any |= change_one(tr, *pos, &block, what, struck);
    }
    if any && whole && matches!(what, Change::Line(_)) {
        // Their sizes are as they were.
        if let Some(picked) = Picked::new(tr.doc(), at) {
            tr.set_selection(picked);
        }
    }
    any
}

/// Whether all the text of `blocks` is struck through.
pub fn all_struck(mut blocks: impl Iterator<Item = Node>) -> bool {
    blocks.all(|b| is_struck(b.child(0)))
}

/// Writes `word` over `from..to`, with the marks of what was there.
pub fn reword(tr: &mut Transaction, from: usize, to: usize, word: &str) -> bool {
    let marks = tr.doc().node_at(from).map(|n| n.marks().to_vec()).unwrap_or_default();
    if tr.replace(from, to, Slice::new(schema().text(word, marks).into(), 0, 0)).is_err() {
        return false;
    }
    let caret = TextSelection::create(tr.doc(), from + length(word), None);
    tr.set_selection(caret);
    true
}

fn is_struck(body: &Node) -> bool {
    body.content().iter().all(|run| run.marks().iter().any(|m| m.ty().name() == "strike"))
}

fn change_one(tr: &mut Transaction, pos: usize, block: &Node, what: Change, struck: bool) -> bool {
    let (body, end) = (block.child(0), pos + block.node_size());
    let text = body.is_textblock();
    let set = |tr: &mut Transaction, at: usize, name: &str, value: Value| tr.set_node_attribute(at, name, value).is_ok();
    match what {
        Change::Line(kind) => text && put(tr, pos, end, vec![styled(block, kind)], TEXT),
        Change::Align(to) => set(tr, pos, "align", json!((to != 0).then_some(to))),
        Change::Background(to) => set(tr, pos, "background", json!((!to.is_empty()).then_some(to))),
        Change::Ink(to) => text && set(tr, pos + 1, "color", json!((!to.is_empty()).then_some(to))),
        Change::Clear => {
            let looks = set(tr, pos, "align", Value::Null) && set(tr, pos, "background", Value::Null);
            let marks = ["bold", "italic", "strike", "underline", "color", "background"];
            let end = pos + TEXT + body.content().size();
            let plain = |tr: &mut Transaction, name: &str| {
                let mark = schema().mark_type(name).expect("a page mark");
                tr.remove_mark(pos + TEXT, end, mark.into()).is_ok()
            };
            // Links stay: they are more than looks.
            looks && (!text || (set(tr, pos + 1, "color", Value::Null) && marks.iter().all(|name| plain(tr, name))))
        }
        Change::Strike => {
            let strike = schema().mark_type("strike").expect("a page mark");
            let (from, to) = (pos + TEXT, pos + TEXT + body.content().size());
            text && match struck {
                true => tr.remove_mark(from, to, strike.into()).is_ok(),
                false => tr.add_mark(from, to, strike.create(None).expect("a strike")).is_ok(),
            }
        }
        Change::Look(to) => {
            let mut held = body.attrs().get("blocks").cloned().unwrap_or_default();
            let Some(custom) = held.pointer_mut("/0/content/custom").filter(|c| c["contentType"] == "link") else {
                return false;
            };
            custom["meta"]["style"] = json!(to);
            set(tr, pos + 1, "blocks", held)
        }
        // Read back, the copy is given its own ids.
        Change::Duplicate => tr.insert(end, block.clone().into()).is_ok(),
        Change::Delete => unreachable!("removed together"),
    }
}

/// Takes the blocks starting at `at` away. A page keeps a line to write on.
pub fn remove(tr: &mut Transaction, at: &[usize]) -> bool {
    let mut any = false;
    for pos in at.iter().rev() {
        let Some(node) = tr.doc().node_at(*pos) else { continue };
        let end = pos + node.node_size();
        let only = tr.doc().resolve(*pos).is_ok_and(|at| at.depth == 0 && at.parent().child_count() == 1);
        any |= match only {
            true => put(tr, *pos, end, vec![blank()], TEXT),
            false => tr.delete(*pos, end).is_ok(),
        };
    }
    any
}

/// A link that was pasted by itself, and where: what it is can still be chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Pasted {
    /// The start of its text, or of its block when it became one.
    pub at: usize,
    pub url: String,
    pub block: bool,
}

/// What pasting a link alone did.
#[derive(Clone, Debug, PartialEq)]
pub enum Paste {
    /// Nothing: it is pasted as any text.
    No,
    /// The selected words link to it.
    Linked,
    Put(Pasted),
}

fn link(url: &str) -> nsh_base::rich_editor::model::Mark {
    schema().mark("link", Some(Attrs::from([("param".to_owned(), json!(url))]))).expect("a link")
}

fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A link pasted alone: over a selection it links it, on an empty line it becomes the page's
/// card or player, within a line it is written as a link.
pub fn paste_link(tr: &mut Transaction, url: &str) -> Paste {
    let (from, to) = (tr.selection().from(), tr.selection().to());
    let body = tr.selection().resolved_from().parent().clone();
    if !body.is_textblock() || body.ty().name() == "code" {
        return Paste::No;
    }
    if from < to {
        return if tr.add_mark(from, to, link(url)).is_ok() { Paste::Linked } else { Paste::No };
    }
    // A table's cell holds text only.
    let caret = Caret::of(tr);
    if let Some(caret) = caret.filter(|c| c.body().content().size() == 0) {
        let at = if caret.block().child_count() == 1 { caret.start() } else { caret.end() };
        return match place(tr, from..from, &web(url)) {
            true => Paste::Put(Pasted { at, url: url.to_owned(), block: true }),
            false => Paste::No,
        };
    }
    if tr.insert(from, schema().text(url, vec![link(url)]).into()).is_err() {
        return Paste::No;
    }
    let caret = TextSelection::create(tr.doc(), from + length(url), None);
    tr.set_selection(caret);
    Paste::Put(Pasted { at: from, url: url.to_owned(), block: false })
}

/// What a pasted link can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum As {
    Player,
    Card,
    Link,
    Text,
}

/// Makes the pasted link something else.
pub fn paste_as(tr: &mut Transaction, was: &Pasted, to: As) -> bool {
    let words = |marked: bool| {
        let marks = if marked { vec![link(&was.url)] } else { Vec::new() };
        Fragment::from(vec![schema().text(&was.url, marks)])
    };
    let held = match to {
        As::Player => Some(web(&was.url)),
        As::Card => Some(custom("bookmark", &[("url", &was.url)])),
        As::Link | As::Text => None,
    };
    let size = length(&was.url);
    match (was.block, held) {
        (true, Some(held)) => set_content(tr, was.at, &held[0].content),
        (true, None) => {
            let Some(block) = tr.doc().node_at(was.at) else { return false };
            let line = line(style::PARAGRAPH, words(to == As::Link), false, None);
            let made = with(&block, line, Vec::new());
            put(tr, was.at, was.at + block.node_size(), vec![made], TEXT + size)
        }
        (false, Some(held)) => {
            let caret = TextSelection::create(tr.doc(), was.at, None);
            tr.set_selection(caret);
            place(tr, was.at..was.at + size, &held)
        }
        (false, None) => {
            let end = was.at + size;
            tr.replace(was.at, end, Slice::new(words(to == As::Link), 0, 0)).is_ok()
        }
    }
}

/// A line under the one starting at `line`, the first of what is under its block; the caret goes
/// into it.
pub fn first_under(tr: &mut Transaction, line: usize) -> bool {
    let Some(node) = tr.doc().node_at(line) else { return false };
    let at = line + node.node_size();
    if tr.insert(at, blank().into()).is_err() {
        return false;
    }
    let caret = TextSelection::create(tr.doc(), at + TEXT, None);
    tr.set_selection(caret);
    true
}

/// What the sealed block starting at `at` is.
pub fn content_of(doc: &Node, at: usize) -> Option<BlockContent> {
    let sealed = doc.node_at(at + 1).filter(|n| n.ty().name() == "sealed")?;
    serde_json::from_value(sealed.attrs().get("blocks")?.get(0)?.get("content")?.clone()).ok()
}

/// Gives the sealed block starting at `at` other content; it stays the block it is.
pub fn set_content(tr: &mut Transaction, at: usize, content: &BlockContent) -> bool {
    let body = tr.doc().node_at(at + 1).filter(|n| n.ty().name() == "sealed");
    let Some(mut held) = body.and_then(|b| b.attrs().get("blocks").cloned()) else { return false };
    held[0]["content"] = json!(content);
    tr.set_node_attribute(at + 1, "blocks", held).is_ok()
}

/// The sealed block with the id `id`: where it starts.
pub fn find(doc: &Node, id: &str) -> Option<usize> {
    let mut found = None;
    doc.descendants(&mut |node, pos, _, _| {
        if node.ty().name() == "block" && node.attrs().get("id").and_then(Value::as_str) == Some(id) {
            found = Some(pos);
        }
        found.is_none() && !node.is_textblock()
    });
    found
}

/// The node of `held`: a block and everything under it.
pub fn node_of(held: &[Block]) -> Node {
    crate::to_doc(held).child(0).clone()
}

/// Puts `held` (a block and everything under it) where the caret is: in place of an empty line,
/// else under it. The caret goes into a table, else to the line below, a new one where there is
/// none.
pub fn place(tr: &mut Transaction, typed: Range<usize>, held: &[Block]) -> bool {
    if tr.delete(typed.start, typed.end).is_err() {
        return false;
    }
    let Some(caret) = Caret::of(tr) else { return false };
    let made = node_of(held);
    let empty = caret.body().content().size() == 0 && caret.block().child_count() == 1;
    let (from, to) = (if empty { caret.start() } else { caret.end() }, caret.end());
    let below = made.node_size() + TEXT;
    // Block, table, row, cell, line.
    let at = if held[0].content.table.is_some() { 5 } else { below };
    let up = caret.at.node(caret.depth - 1);
    let next = up.maybe_child(caret.at.index(caret.depth - 1) + 1);
    let mut nodes = vec![made];
    if !next.is_some_and(|b| b.child(0).is_textblock()) {
        nodes.push(blank());
    }
    put(tr, from, to, nodes, at)
}

/// The block that what is put in goes under, when the selection has no line of its own for it: it
/// is in a table's cell, or whole blocks are picked.
pub fn under(selection: &Selection, doc: &Node) -> Option<usize> {
    if let Some(picked) = Picked::of(selection) {
        return picked.starts().last().copied();
    }
    let at = doc.resolve(selection.to()).ok()?;
    let block = (1..=at.depth).rev().find(|d| at.node(*d).ty().name() == "block");
    match block {
        Some(depth) if depth + 1 == at.depth && at.parent().is_textblock() => None,
        Some(depth) => Some(at.before(depth)),
        None => doc.content().children().last().map(|last| doc.content().size() - last.node_size()),
    }
}

/// Puts the blocks of `held`, each by itself, at the `side` of the block starting at `to`.
pub fn place_beside(tr: &mut Transaction, to: usize, side: Side, held: &[Block]) -> bool {
    let nodes = held.iter().map(|b| node_of(std::slice::from_ref(b))).collect();
    beside(tr, nodes, to, side).is_some()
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

/// The place a file will be, while it is on its way: there is no File object yet.
pub fn arriving(name: &str, mime: &str) -> Vec<Block> {
    custom("file", &[("mime", mime), ("name", name), ("uploading", "1")])
}

/// An empty table; its ids are stand-ins until it is saved.
pub fn table(columns: usize, rows: usize) -> Vec<Block> {
    let made = |id: &str, content: BlockContent, children_ids: Vec<String>| Block {
        id: id.into(),
        content,
        children_ids,
        ..Default::default()
    };
    let list = |id: &str, style: u32, ids: &[String]| {
        made(id, BlockContent { layout: Some(LayoutContent { style }), ..Default::default() }, ids.to_vec())
    };
    let names = |of: &str, n: usize| -> Vec<String> { (0..n).map(|i| format!("{of}{i}")).collect() };
    let (columns, rows) = (names("c", columns), names("r", rows));
    let root = BlockContent { table: Some(Empty {}), ..Default::default() };
    let mut held = vec![
        made("table", root, vec!["columns".into(), "rows".into()]),
        list("columns", layout::TABLE_COLUMNS, &columns),
        list("rows", layout::TABLE_ROWS, &rows),
    ];
    for id in &columns {
        held.push(made(id, BlockContent { table_column: Some(Empty {}), ..Default::default() }, Vec::new()));
    }
    for row in &rows {
        let cells: Vec<String> = columns.iter().map(|c| format!("{row}-{c}")).collect();
        let content = BlockContent { table_row: Some(TableRowContent::default()), ..Default::default() };
        held.push(made(row, content, cells.clone()));
        let text = || BlockContent { text: Some(TextContent::default()), ..Default::default() };
        held.extend(cells.iter().map(|id| made(id, text(), Vec::new())));
    }
    held
}
