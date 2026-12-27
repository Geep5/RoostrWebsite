//! The edits a page saves: every structural change the editor makes - split,
//! merge, indent, style flip, divider, insert, remove, move - is an [`Op`].
//!
//! Tree rules mirror the engine: a block's children are its `children_ids`
//! in order; roots are blocks no one lists, in `blocks` order.

pub mod embed;

use std::collections::{HashMap, HashSet};

use roostr_core::types::{Block, BlockContent, style};

/// Where a block sits, as an insert target: the engine's own position words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// Block the position is relative to; "" = append at the root.
    pub target: String,
    pub position: u32,
}

impl Place {
    pub fn new(target: impl Into<String>, position: u32) -> Self {
        Self {
            target: target.into(),
            position,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Content { id: String, content: BlockContent },
    /// A block's alignment and background; `None` is its default.
    Attrs { id: String, align: Option<u32>, background: Option<String> },
    Insert { block: Block, at: Place },
    Remove { id: String },
    Move { id: String, to: Place },
}

/// Root ids in order: blocks nobody lists as a child.
pub fn root_order(blocks: &[Block]) -> Vec<String> {
    let listed: HashSet<&str> = blocks
        .iter()
        .flat_map(|b| b.children_ids.iter().map(String::as_str))
        .collect();
    blocks
        .iter()
        .filter(|b| !listed.contains(b.id.as_str()))
        .map(|b| b.id.clone())
        .collect()
}

/// The slice's roots: blocks no other block in it lists.
fn slice_roots(slice: &[Block]) -> Vec<&Block> {
    let listed: HashSet<&str> = slice
        .iter()
        .flat_map(|b| b.children_ids.iter().map(String::as_str))
        .collect();
    slice
        .iter()
        .filter(|b| !listed.contains(b.id.as_str()))
        .collect()
}

fn text_prefix(s: u32) -> &'static str {
    match s {
        style::HEADER1 => "# ",
        style::HEADER2 => "## ",
        style::HEADER3 => "### ",
        style::QUOTE | style::TOGGLE => "> ",
        style::BULLET => "- ",
        _ => "",
    }
}

/// The slice as plain text for other apps: one line per block, children
/// indented, checkboxes as `- [ ]` / `- [x]`, numbered lists counted.
pub fn slice_text(slice: &[Block]) -> String {
    let by_id: HashMap<&str, &Block> = slice.iter().map(|b| (b.id.as_str(), b)).collect();
    let mut lines = Vec::new();
    fn walk(by_id: &HashMap<&str, &Block>, ids: &[String], depth: usize, lines: &mut Vec<String>) {
        let mut n = 0;
        for id in ids {
            let Some(b) = by_id.get(id.as_str()) else {
                continue;
            };
            let t = b.content.text.as_ref();
            let s = t.map_or(0, |t| t.style);
            n = if s == style::NUMBERED { n + 1 } else { 0 };
            let prefix = if s == style::CHECKBOX {
                if t.and_then(|t| t.checked).unwrap_or(false) {
                    "- [x] ".to_string()
                } else {
                    "- [ ] ".to_string()
                }
            } else if s == style::NUMBERED {
                format!("{n}. ")
            } else {
                text_prefix(s).to_string()
            };
            let body = match t {
                Some(t) => t.text.clone(),
                None => b
                    .content
                    .custom
                    .as_ref()
                    .and_then(|c| c.meta.as_ref())
                    .and_then(|m| m.get("url").or_else(|| m.get("name")).cloned())
                    .unwrap_or_default(),
            };
            if b.content.table.is_some() {
                // A row is a line, its cells apart by tabs.
                let kids = |b: &Block| b.children_ids.iter().filter_map(|c| by_id.get(c.as_str()).copied()).collect();
                let lists: Vec<&Block> = kids(b);
                for row in lists.into_iter().flat_map(kids).filter(|r| r.content.table_row.is_some()) {
                    let cell = |c: &Block| c.content.text.as_ref().map_or(String::new(), |t| t.text.replace('\n', " "));
                    let cells: Vec<String> = kids(row).into_iter().map(cell).collect();
                    lines.push(format!("{}{}", "  ".repeat(depth), cells.join("\t")));
                }
                continue;
            }
            // Columns one after the other, each block as if it stood by itself.
            let beside = b.content.layout.is_some();
            if t.is_some() || !body.is_empty() {
                lines.push(format!("{}{prefix}{body}", "  ".repeat(depth)));
            }
            walk(by_id, &b.children_ids, depth + usize::from(!beside), lines);
        }
    }
    let roots: Vec<String> = slice_roots(slice).iter().map(|b| b.id.clone()).collect();
    walk(&by_id, &roots, 0, &mut lines);
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::types::TextContent;

    fn text_block(id: &str, text: &str, style: u32, checked: Option<bool>, kids: &[&str]) -> Block {
        Block {
            id: id.into(),
            children_ids: kids.iter().map(|s| s.to_string()).collect(),
            content: BlockContent {
                text: Some(TextContent {
                    text: text.into(),
                    style,
                    checked,
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn check(id: &str, text: &str, checked: bool, kids: &[&str]) -> Block {
        text_block(id, text, style::CHECKBOX, Some(checked), kids)
    }

    #[test]
    fn copied_blocks_as_plain_text_tick_count_and_indent() {
        let slice = [
            check("x", "Buy milk", true, &["y"]),
            check("y", "2%", false, &[]),
            text_block("h", "Steps", style::HEADER2, None, &[]),
            text_block("n1", "First", style::NUMBERED, None, &[]),
            text_block("n2", "Second", style::NUMBERED, None, &[]),
        ];
        assert_eq!(
            slice_text(&slice),
            "- [x] Buy milk\n  - [ ] 2%\n## Steps\n1. First\n2. Second"
        );
    }
}
