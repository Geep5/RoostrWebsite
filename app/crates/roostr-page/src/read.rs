use std::collections::{HashMap, HashSet};

use nsh_base::rich_editor::model::Node;
use roostr_core::types::{Block, BlockContent, Mark, TextContent, style};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::schema::MARKS;

/// A block the document made (a split, a paste): the `block` node at `pos` was given `id`,
/// which the editor writes back into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fresh {
    pub pos: usize,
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

    fn block(&mut self, node: &Node, pos: usize) -> String {
        let held = str_attr(node, "id");
        let kept = self.take(held);
        let id = if kept {
            held.to_owned()
        } else {
            let id = (self.new_id)();
            self.used.insert(id.clone());
            self.page.fresh.push(Fresh { pos, id: id.clone() });
            id
        };
        let body = node.child(0);
        let at = self.page.blocks.len();
        if body.ty().name() == "sealed" {
            self.sealed(body, &id, kept);
        } else {
            self.page.blocks.push(Block {
                content: BlockContent {
                    text: Some(text_of(body)),
                    ..Default::default()
                },
                ..Default::default()
            });
            let mut child_pos = pos + 1 + body.node_size();
            for i in 1..node.child_count() {
                let child = node.child(i);
                let child_id = self.block(child, child_pos);
                self.page.blocks[at].children_ids.push(child_id);
                child_pos += child.node_size();
            }
        }
        let block = &mut self.page.blocks[at];
        block.id = id.clone();
        block.align = attr(node, "align");
        block.background_color = attr(node, "background");
        block.fields = attr(node, "fields");
        id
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
