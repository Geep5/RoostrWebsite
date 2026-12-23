use std::collections::{HashMap, HashSet};

use nsh_base::rich_editor::model::{Fragment, Node};
use roostr_core::types::{
    Block, BlockContent, Empty, LayoutContent, Mark, TableRowContent, TextContent, layout, style,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::schema::MARKS;

/// A block the document made (a split, a paste) was given `id`, which the editor writes back
/// into `attr` of the node at `pos`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fresh {
    pub pos: usize,
    pub attr: &'static str,
    pub id: String,
}

/// What a document says: its blocks, parents before children.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub blocks: Vec<Block>,
    pub roots: Vec<String>,
    pub fresh: Vec<Fresh>,
}

/// Reads `doc`. A block keeps its id when `known` has it and nothing earlier in the document
/// took it; otherwise (new, or a copy) it and the blocks sealed in it get ids from `new_id`.
pub fn read(doc: &Node, known: &HashSet<String>, new_id: &mut dyn FnMut() -> String) -> Page {
    let mut reader = Reader {
        known,
        new_id,
        used: HashSet::new(),
        page: Page::default(),
    };
    if !untouched_empty(doc, known) {
        let mut pos = 0;
        for node in doc.content().iter() {
            let id = reader.block(node, pos);
            reader.page.roots.push(id);
            pos += node.node_size();
        }
    }
    reader.page
}

/// The one empty line an empty page shows, still not written in.
fn untouched_empty(doc: &Node, known: &HashSet<String>) -> bool {
    let block = doc.child(0);
    if block.ty().name() != "block" {
        return false;
    }
    let body = block.child(0);
    doc.child_count() == 1
        && block.child_count() == 1
        && !known.contains(str_attr(block, "id"))
        && body.ty().name() == "line"
        && body.child_count() == 0
        && style_of(body) == style::PARAGRAPH
}

struct Reader<'a> {
    known: &'a HashSet<String>,
    new_id: &'a mut dyn FnMut() -> String,
    used: HashSet<String>,
    page: Page,
}

impl Reader<'_> {
    fn take(&mut self, id: &str) -> bool {
        self.known.contains(id) && self.used.insert(id.to_owned())
    }

    /// The id `node` at `pos` keeps in `name`, or a new one; and whether it was kept.
    fn id_of(&mut self, node: &Node, pos: usize, name: &'static str) -> (String, bool) {
        let held = str_attr(node, name);
        if self.take(held) {
            return (held.to_owned(), true);
        }
        let id = (self.new_id)();
        self.used.insert(id.clone());
        self.page.fresh.push(Fresh { pos, attr: name, id: id.clone() });
        (id, false)
    }

    fn block(&mut self, node: &Node, pos: usize) -> String {
        let (id, kept) = self.id_of(node, pos, "id");
        let at = self.page.blocks.len();
        let inside = match node.ty().name() {
            "row" => self.layout(layout::ROW),
            "column" => self.layout(layout::COLUMN),
            _ => match node.child(0) {
                body if body.ty().name() == "sealed" => {
                    self.sealed(body, &id, kept);
                    node.child_count()
                }
                body if body.ty().name() == "table" => {
                    self.table(body, pos + 1);
                    node.child_count()
                }
                body => {
                    let text = Some(text_of(body));
                    self.page.blocks.push(made(BlockContent { text, ..Default::default() }));
                    1
                }
            },
        };
        let mut child_pos = pos + 1;
        for (i, child) in node.content().iter().enumerate() {
            if i >= inside {
                let child_id = self.block(child, child_pos);
                self.page.blocks[at].children_ids.push(child_id);
            }
            child_pos += child.node_size();
        }
        self.name(at, &id, node);
        id
    }

    /// A block that only lays out what is in it; its children start with its node's first.
    fn layout(&mut self, style: u32) -> usize {
        let layout = Some(LayoutContent { style });
        self.page.blocks.push(made(BlockContent { layout, ..Default::default() }));
        0
    }

    /// Gives the block at `at` its id and the looks `node` keeps.
    fn name(&mut self, at: usize, id: &str, node: &Node) {
        let block = &mut self.page.blocks[at];
        block.id = id.to_owned();
        block.align = attr(node, "align");
        block.background_color = attr(node, "background");
        block.fields = attr(node, "fields");
    }

    /// The blocks of the table at `pos`: itself, its columns, its rows with their cells.
    fn table(&mut self, table: &Node, pos: usize) {
        let list = |id: &str, style: u32, children_ids: Vec<String>| Block {
            id: id.to_owned(),
            children_ids,
            ..made(BlockContent { layout: Some(LayoutContent { style }), ..Default::default() })
        };
        let (columns, _) = self.id_of(table, pos, "columns");
        let (rows, _) = self.id_of(table, pos, "rows");
        let mut root = made(BlockContent { table: Some(Empty {}), ..Default::default() });
        root.children_ids = vec![columns.clone(), rows.clone()];
        self.page.blocks.push(root);
        // A column is named by its topmost cell, and names those under it.
        let width = table.content().iter().map(Node::child_count).max().unwrap_or(0);
        let mut names: Vec<String> = Vec::new();
        for column in 0..width {
            let first = cells(table, pos).find(|(_, at, _)| *at == column);
            let (cell, _, at) = first.expect("some row is this wide");
            let (id, _) = self.id_of(cell, at, "column");
            for (cell, _, pos) in cells(table, pos).filter(|(_, at, _)| *at == column).skip(1) {
                if str_attr(cell, "column") != id {
                    self.page.fresh.push(Fresh { pos, attr: "column", id: id.clone() });
                }
            }
            names.push(id);
        }
        self.page.blocks.push(list(&columns, layout::TABLE_COLUMNS, names.clone()));
        for id in &names {
            let column = made(BlockContent { table_column: Some(Empty {}), ..Default::default() });
            self.page.blocks.push(Block { id: id.clone(), ..column });
        }
        let list_at = self.page.blocks.len();
        self.page.blocks.push(list(&rows, layout::TABLE_ROWS, Vec::new()));
        let mut row_pos = pos + 1;
        for row in table.content().iter() {
            let (id, _) = self.id_of(row, row_pos, "id");
            row_pos += row.node_size();
            self.page.blocks[list_at].children_ids.push(id.clone());
            let of = |column: &String| format!("{id}-{column}");
            let header = TableRowContent { is_header: attr(row, "header") };
            self.page.blocks.push(Block {
                id: id.clone(),
                children_ids: names.iter().take(row.child_count()).map(of).collect(),
                ..made(BlockContent { table_row: Some(header), ..Default::default() })
            });
            for (cell, column) in row.content().iter().zip(&names) {
                let text = Some(text_of(cell.child(0)));
                self.page.blocks.push(made(BlockContent { text, ..Default::default() }));
                self.used.insert(of(column));
                self.name(self.page.blocks.len() - 1, &of(column), cell);
            }
        }
    }

    /// The blocks a sealed node holds, the first being the block itself. A copy's all get new
    /// ids; a table cell's id is its row's and its column's joined, which its copy's is too.
    fn sealed(&mut self, body: &Node, id: &str, kept: bool) {
        let mut held: Vec<Block> = attr(body, "blocks").unwrap_or_default();
        if held.is_empty() {
            held.push(Block::default());
        }
        if kept {
            for block in &held[1..] {
                self.used.insert(block.id.clone());
            }
        } else {
            let mut renamed = HashMap::from([(held[0].id.clone(), id.to_owned())]);
            for block in &held[1..] {
                if cell_of(&held, &block.id).is_none() {
                    let fresh = (self.new_id)();
                    renamed.insert(block.id.clone(), fresh);
                }
            }
            for block in &held[1..] {
                if !renamed.contains_key(&block.id)
                    && let Some((row, column)) = cell_of(&held, &block.id)
                {
                    let id = format!("{}-{}", renamed[row], renamed[column]);
                    renamed.insert(block.id.clone(), id);
                }
            }
            for block in &mut held {
                block.id = renamed[&block.id].clone();
                for child in &mut block.children_ids {
                    *child = renamed[child.as_str()].clone();
                }
            }
        }
        self.page.blocks.extend(held);
    }
}

fn made(content: BlockContent) -> Block {
    Block { content, ..Default::default() }
}

/// The cells of the table at `pos`: each with its column's place and its own position.
fn cells(table: &Node, pos: usize) -> impl Iterator<Item = (&Node, usize, usize)> {
    let mut row_pos = pos + 1;
    table.content().iter().flat_map(move |row| {
        let mut at = row_pos + 1;
        row_pos += row.node_size();
        row.content().iter().enumerate().map(move |(column, cell)| {
            let pos = at;
            at += cell.node_size();
            (cell, column, pos)
        })
    })
}

/// The row and column ids a table cell's id joins.
fn cell_of<'a>(held: &'a [Block], id: &str) -> Option<(&'a str, &'a str)> {
    let row = held.iter().find(|b| {
        b.content.table_row.is_some()
            && id.strip_prefix(b.id.as_str()).is_some_and(|rest| rest.starts_with('-'))
    })?;
    let column = &id[row.id.len() + 1..];
    let column = held
        .iter()
        .find(|b| b.content.table_column.is_some() && b.id == column)?;
    Some((&row.id, &column.id))
}

fn str_attr<'a>(node: &'a Node, name: &str) -> &'a str {
    node.attrs().get(name).and_then(Value::as_str).unwrap_or("")
}

fn attr<T: DeserializeOwned>(node: &Node, name: &str) -> Option<T> {
    let value = node.attrs().get(name).filter(|v| !v.is_null())?;
    T::deserialize(value).ok()
}

fn style_of(body: &Node) -> u32 {
    if body.ty().name() == "code" {
        style::CODE
    } else {
        attr(body, "style").unwrap_or(style::PARAGRAPH)
    }
}

/// A line's or a code block's text, equal marks that touch joined.
fn text_of(body: &Node) -> TextContent {
    let mut text = String::new();
    let mut marks: Vec<Mark> = Vec::new();
    let mut at = 0u32;
    for run in body.content().iter() {
        let from = at;
        at += run.node_size() as u32;
        text.push_str(run.text().unwrap_or(""));
        for m in run.marks() {
            let name = m.ty().name();
            let kind = match MARKS.iter().find(|(n, _)| *n == name) {
                Some((_, kind)) => *kind,
                None => m.attrs().get("kind").and_then(Value::as_u64).unwrap_or(0) as u32,
            };
            let param = m.attrs().get("param").and_then(Value::as_str).map(str::to_owned);
            match marks
                .iter_mut()
                .find(|p| p.to == from && p.kind == kind && p.param == param)
            {
                Some(open) => open.to = at,
                None => marks.push(Mark { from, to: at, kind, param }),
            }
        }
    }
    marks.sort_by_key(|m| (m.from, m.kind));
    TextContent {
        text,
        style: style_of(body),
        marks: (!marks.is_empty()).then_some(marks),
        checked: attr(body, "checked"),
        color: attr(body, "color"),
    }
}

/// Where the place `pos` of `old` is in `new`, which has other text or blocks somewhere in it.
pub fn moved(old: &Fragment, new: &Fragment, pos: usize) -> usize {
    let Some(start) = old.find_diff_start(new, 0) else { return pos };
    let end = same_end(old, new).min(old.size().min(new.size()) - start.min(old.size()).min(new.size()));
    match pos {
        pos if pos <= start => pos,
        pos if pos >= old.size() - end => pos + new.size() - old.size(),
        _ => start,
    }
}

/// How much of the ends of `a` and `b` is the same.
fn same_end(a: &Fragment, b: &Fragment) -> usize {
    let mut same = 0;
    for (a, b) in a.iter().rev().zip(b.iter().rev()) {
        if a == b {
            same += a.node_size();
            continue;
        }
        if a.same_markup(b) {
            same += match (a.text(), b.text()) {
                (Some(a), Some(b)) => {
                    let ends = a.chars().rev().zip(b.chars().rev());
                    ends.take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf16()).sum()
                }
                _ if a.content().size() + b.content().size() > 0 => 1 + same_end(a.content(), b.content()),
                _ => 0,
            };
        }
        break;
    }
    same
}
